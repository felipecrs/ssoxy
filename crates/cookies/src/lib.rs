//! ssoxy, method 1: read and decrypt the browser's own cookie store, then replay those cookies.
//! OWNER: cookies worker.
//!
//! [`load_for`] reads+decrypts the store (blocking; core calls it from a blocking thread) and
//! returns exactly the cookies the browser would send to `target` (RFC 6265 selection via
//! [`ssoxy_core::cookie::select_cookies`], incl. CHIPS partitioned). [`RookieSource`] wraps it as a
//! [`CookieSource`] so core can replay the cookies and re-read them after an auth failure.
//!
//! This is the only crate that links `rookie-cookies`. It builds it without the `appbound` feature,
//! whose Windows v20 path injects code into a browser it starts, as infostealers do (ADR 0025).
//! Cookie values must never reach logs/Debug output/errors/disk.
use anyhow::{Context, Result, bail};
use clap::Args;
use rookie_cookies::report::{
    ExtractionIssue, ExtractionReport, ProfileExtraction, ProfileIdentity,
};
use ssoxy_core::{
    config::Browser,
    cookie::{Cookie, CookieSource, Found, NoCookies, select_cookies},
};
use std::{fs, io, path::Path};
use url::{Host, Url};

mod firefox;

/// Which browser and profile to read. The `cookies` subcommand parses this directly; `run` builds
/// it from its own flags.
#[derive(Args, Debug, Clone)]
pub struct SourceArgs {
    /// Target origin, e.g. https://app.example.org
    pub target: Url,
    /// Browser to read cookies from. ssoxy reads only this browser.
    #[arg(long, value_enum)]
    pub browser: Browser,
    /// Profile to read, by directory name ("Default", "Profile 2"), profile name or full path.
    /// Without it, ssoxy reads every profile and needs exactly one with cookies for the target, and
    /// stops if another could not be read (its database locked, say), since the session may be in
    /// that one. Firefox is the exception when its profiles.ini names the profile of exactly one
    /// installation (a removed one counts): then it reads that profile.
    #[arg(long)]
    pub profile: Option<String>,
}

/// The cookie-database method as a [`CookieSource`]: read and decrypt the named browser's store.
pub struct RookieSource {
    src: SourceArgs,
}

impl RookieSource {
    pub fn new(src: SourceArgs) -> Self {
        Self { src }
    }
}

impl CookieSource for RookieSource {
    fn load(&self, target: &Url) -> Result<Found> {
        load_for(target, &self.src)
    }

    /// In the browser ssoxy reads, whichever one is the system default.
    /// shortcut: opens the browser's last-used profile, not the one `--profile` names (it may be a
    /// display name, which `--profile-directory` would take for a new profile); pass the matched
    /// profile's directory if users with several profiles log in to the wrong one.
    fn open_login(&self, login_url: &Url) {
        ssoxy_core::browser::open(self.src.browser, login_url, None);
    }

    /// Firefox's cookie database is plain SQLite. A Chromium-family read decrypts with a key that,
    /// in rookie 0.6.0, comes from the macOS Keychain (`security find-generic-password`, which can
    /// ask for the login password), Linux's Secret Service or KWallet (which can ask to unlock), or
    /// on Windows, for App-Bound cookies, a browser process it starts and injects into.
    fn reads_silently(&self) -> bool {
        self.src.browser == Browser::Firefox
    }

    fn sign_in(&self) -> ssoxy_core::expiry::login::SignIn {
        let name = self.src.browser.name();
        if self.src.browser == Browser::Firefox {
            return ssoxy_core::expiry::login::SignIn {
                browser: name.to_owned(),
                // Firefox saves a session-only cookie with the rest of its session state, at most
                // every 15 seconds (browser.sessionstore.interval).
                after: Some("Firefox can take 15 seconds to save the sign-in.".to_owned()),
                settles: std::time::Duration::from_secs(20),
                renews_within: std::time::Duration::from_secs(20),
                // A Firefox read shows and asks nothing: as often as a request reads.
                polls_every: std::time::Duration::from_secs(3),
                ..Default::default()
            };
        }
        ssoxy_core::expiry::login::SignIn {
            browser: name.to_owned(),
            // The browser holds its cookie database locked while it runs (see load_for).
            then: cfg!(windows).then(|| format!("quit {name}")),
            // Chromium saves new cookies to its database about every 30 seconds: the fixes
            // session measured a sign-in reaching it 24.7 to 30.8 seconds later in 5 runs.
            after: Some(format!(
                "{name} can take half a minute to save the sign-in where ssoxy reads it."
            )),
            settles: std::time::Duration::from_secs(35),
            renews_within: std::time::Duration::from_secs(35),
            // A Chromium read can ask for the keychain's password, unlock the secret store or start
            // a browser process, with nobody there: slower, so at most 7 reads in the window.
            polls_every: std::time::Duration::from_secs(5),
            ..Default::default()
        }
    }
}

/// Reads the cookie store of the browser named in `src` and returns exactly the cookies it would
/// send to `target`, applying RFC 6265 selection via [`select_cookies`]. Fails when no profile,
/// or more than one, has cookies for the target: ssoxy never sends a request without a session,
/// and never guesses which profile you meant. It fails too when a profile with no cookies could
/// not be read, though another has some: the session may be in the one it could not read.
///
/// Blocking (SQLite + decryption); core calls it from a blocking thread.
pub fn load_for(target: &Url, src: &SourceArgs) -> Result<Found> {
    let host = match target.host() {
        Some(Host::Domain(d)) => d.to_owned(),
        Some(h) => h.to_string(), // IP literal: exact host only
        None => bail!("target URL has no host"),
    };
    if src.browser == Browser::Firefox {
        return firefox::load_for(target, &host, src.profile.as_deref());
    }
    let hints = domain_hints(&host);
    let browser = src.browser.id();
    // The report groups cookies per profile (every installation of the browser, such as Beta and
    // Dev channels) and lists what failed for each, which the errors below are built from.
    let report = rookie_cookies::browser_report(browser, None, Some(hints))
        .with_context(|| format!("reading {browser} cookies"))?;
    from_report(&report, target, src, &host)
}

/// What a Chromium browser's `report` gives for `target`: [`load_for`] after the read.
fn from_report(
    report: &ExtractionReport,
    target: &Url,
    src: &SourceArgs,
    host: &str,
) -> Result<Found> {
    let browser = src.browser.id();
    let selected = select(report, target, src.profile.as_deref());
    let blocked = blocked_by_os(report);
    // A folder the OS won't let ssoxy list may hold the profile `--profile` names: that, not the
    // name, is what to fix (below).
    if let Some(want) = &src.profile
        && selected.matched == 0
        && !blocked
    {
        let available: Vec<_> = report.profiles.iter().map(|p| path(&p.profile)).collect();
        bail!("{}", no_match(browser, want, &available));
    }
    if let Some(found) = choose(selected, browser, src.browser.name(), target)? {
        return Ok(found);
    }
    // Never carry on without a session: requests would go out anonymously, and a site that
    // answers anonymous API calls with 200 (ci.jenkins.io returns `{}`) gives no sign of it.
    let checked = diagnose(report, browser, blocked);
    if issues(report).any(share_locked) {
        // Chrome and Edge on Windows open the cookie database for exclusive use while they run.
        bail!(
            "could not read the cookies for {host}: {browser} is running and keeps its cookie \
             database locked. Quit {browser} completely (check for it in the system tray too), \
             then try again.\n{checked}"
        );
    }
    if issues(report).any(|i| i.code.as_str() == "decrypt_failed" || i.stage.as_str() == "decrypt")
    {
        bail!("{}\n{checked}", cannot_decrypt(src.browser.name(), host));
    }
    if blocked {
        bail!(
            "could not read the {browser} cookies for {host}: {}\n{checked}",
            refused(src.browser.name(), cfg!(target_os = "macos"))
        );
    }
    if issues(report).any(|i| i.severity.as_str() == "error") {
        bail!("could not read the {browser} cookies for {host}.\n{checked}");
    }
    // On Windows the browser holds its cookie database locked while it runs (see above).
    let then_quit = if cfg!(windows) {
        format!(" and quit it (ssoxy cannot read {browser}'s cookies while it runs)")
    } else {
        String::new()
    };
    Err(NoCookies(format!(
        "no {browser} profile has cookies for {host}. Log in to {target} in {browser}{then_quit}, \
         then try again.\n{checked}"
    ))
    .into())
}

/// Why the browser's cookies for `host` stay encrypted: each OS keeps the browser's key in its own
/// place, and App-Bound (v20) encryption exists only on Windows.
fn cannot_decrypt(browser: &str, host: &str) -> String {
    if cfg!(windows) {
        // Chrome 127+ App-Bound (v20): reading it means injecting code into the browser, which
        // ssoxy never does.
        return format!(
            "could not decrypt the cookies for {host}, likely Chrome 127+ App-Bound (v20) \
             encryption, which the cookies method does not read. Use --method extension, or pick \
             another browser with --browser."
        );
    }
    if cfg!(target_os = "macos") {
        return format!(
            "could not decrypt the cookies for {host}: macOS did not let ssoxy use {browser}'s \
             key in your login Keychain. Run ssoxy again where you are logged in to the desktop, \
             and allow `security` when macOS asks."
        );
    }
    format!(
        "could not decrypt the cookies for {host}: {browser} keeps its key in your desktop's \
         keyring (GNOME Keyring or KWallet), and ssoxy could not reach it. Run ssoxy in the \
         desktop session that unlocked the keyring, not over SSH or from cron."
    )
}

/// One line per profile rookie scanned, with the issues it reported (never cookie values). When
/// the OS `blocked` the reads, a browser with no profile is one ssoxy could not read, not one it
/// did not find.
fn diagnose(report: &ExtractionReport, browser: &str, blocked: bool) -> String {
    let mut lines: Vec<String> = report
        .issues
        .iter()
        .filter(|i| relevant(i))
        .map(|i| format!("  {}", issue_line(i)))
        .collect();
    for p in &report.profiles {
        let found: usize = p.sources.iter().map(|s| s.cookies.len()).sum();
        let note = if found == 0 {
            "no cookies for this site".to_owned()
        } else {
            format!("{found} cookie(s) for this domain, none of them sent to this URL")
        };
        lines.push(format!("  {}: {note}", label(&p.profile)));
        lines.extend(profile_issues(p));
    }
    if report.profiles.is_empty() {
        lines.push(match blocked {
            true => {
                format!("  no {browser} profile could be read: the OS did not let ssoxy read it")
            }
            false => format!("  no {browser} profile was found"),
        });
    }
    format!("Checked:\n{}", lines.join("\n"))
}

fn issue_line(i: &ExtractionIssue) -> String {
    format!("{} at {}: {}", i.code.as_str(), i.stage.as_str(), i.message)
}

/// The issues of one profile and its cookie sources.
fn own_issues(p: &ProfileExtraction) -> impl Iterator<Item = &ExtractionIssue> {
    let all = p
        .issues
        .iter()
        .chain(p.sources.iter().flat_map(|s| s.issues.iter()));
    all.filter(|i| relevant(i))
}

/// The issues of one profile and its cookie sources, one indented line each.
fn profile_issues(p: &ProfileExtraction) -> impl Iterator<Item = String> + '_ {
    own_issues(p).map(|i| format!("    {}", issue_line(i)))
}

/// Whether the profile could not be read: a database locked or denied, a row that would not
/// decrypt. A profile with no such issue just has no cookies for the site.
fn failed(p: &ProfileExtraction) -> bool {
    own_issues(p).any(|i| i.severity.as_str() == "error")
}

/// Whether Windows says the browser keeps this database open for itself while it runs.
fn share_locked(i: &ExtractionIssue) -> bool {
    i.message.contains("share-locked")
}

/// Why a profile that has cookies for `host` is not used: another profile ssoxy was to read, which
/// may be the one you are signed in with, could not be read. Taking the one that could be read
/// would send an old or another account's session without a word.
///
/// The first line says what happened and what to do, with no path: it is what a notification and a
/// `401` show ([`ssoxy_core::notify::first_line`]). The profiles come on the lines after. `quit` is
/// the browser to quit first, where a running one keeps the database locked.
fn unsure(found: &str, browser: &str, target: &Url, quit: Option<&str>, checked: &str) -> String {
    let host = target.host_str().unwrap_or_default();
    let fix = match quit {
        Some(name) => format!(
            "Quit {name} completely (check the system tray too) and try again, or pick a profile \
             with --profile"
        ),
        None => format!(
            "Pick a profile with --profile, use --method extension, or run `ssoxy cookies \
             {target} --method cookies --browser {}` to see why",
            browser.to_lowercase()
        ),
    };
    format!(
        "could not read every {browser} profile for {host}: one has cookies for it, but ssoxy \
         could not read another, which may be the one you are signed in with, and it never \
         guesses which you meant. {fix}.\n\
         Has cookies: {found}\nChecked:\n{checked}"
    )
}

/// What to say when `--profile` names none of the `available` profiles. The first line has no path:
/// it is what a notification and a `401` show.
fn no_match(browser: &str, want: &str, available: &[&str]) -> String {
    if available.is_empty() {
        return format!("no {browser} profile matches {want:?}: ssoxy found none");
    }
    let list: Vec<_> = available.iter().map(|p| format!("  {p}")).collect();
    format!(
        "no {browser} profile matches {want:?}. Pick one of the profiles below with \
         --profile.\nAvailable:\n{}",
        list.join("\n")
    )
}

/// Whether the OS refused ssoxy a read: a cookie database that can't be opened (tried again, for
/// its path is in the report), or a folder rookie found and could not list.
///
/// For the folder, rookie 0.6 keeps neither the path (it writes `<path>`) nor the OS's error (a
/// message shows only "read directory <path>"), so there is nothing to try again. Its code
/// `installation_enumeration_failed` is raised only for a folder it had just found and checked to
/// be a directory, so a read that fails there is, in practice, the OS saying no.
/// shortcut: every failure to list such a folder counts as a refusal, so a failing disk would be
/// blamed on permissions too; read the error's kind once rookie keeps it.
// TODO: remove this shortcut once https://github.com/teng-lin/rookie-cookies/issues/104 is fixed and released:
// rookie-cookies has to keep the path and the error kind of a discovery issue.
fn blocked_by_os(report: &ExtractionReport) -> bool {
    let listing = issues(report).any(|i| i.code.as_str() == "installation_enumeration_failed");
    let databases = report
        .profiles
        .iter()
        .flat_map(|p| &p.sources)
        .filter(|s| !s.issues.is_empty())
        .map(|s| &s.source.path);
    listing || denied(databases.map(|p| replay(Path::new(p))))
}

/// Tries a read that failed again: opens a file, or lists a directory. rookie's report has the
/// path of a cookie database but not the OS's answer to opening it, so a denied read looks like a
/// missing or invalid file, and only a second try shows which it was. Nothing is read: a file is
/// opened and closed.
fn replay(path: &Path) -> io::Result<()> {
    match path.is_dir() {
        true => fs::read_dir(path).map(drop),
        false => fs::File::open(path).map(drop),
    }
}

/// Whether the OS refused any of these reads. One refusal is enough: it is the failure the user can
/// fix, and the others stay in the lines under "Checked:". A missing file, a file that is not what
/// ssoxy expects and a read that now works are not refusals.
fn denied(replays: impl IntoIterator<Item = io::Result<()>>) -> bool {
    replays
        .into_iter()
        .any(|r| r.is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied))
}

/// What to say when the OS refuses ssoxy `browser`'s files, and what to do about it. It is the app
/// that runs ssoxy that macOS asks about, not ssoxy, and the same grant is no help to another app.
fn refused(browser: &str, macos: bool) -> String {
    // The toggle is named after the browser's app, which only Chrome's is known to be.
    let toggle = match browser {
        "Chrome" => "the \"Google Chrome.app\" toggle",
        _ => "the toggle for your browser",
    };
    let extension = "or use --method extension, which reads the cookies through the browser and \
                     never opens its files (https://ssoxy.felipecrs.com/getting-started/extension/). \
                     More: https://ssoxy.felipecrs.com/reference/browsers/#when-the-os-blocks-the-read";
    match macos {
        true => format!(
            "macOS is blocking the app that runs ssoxy from reading {browser}'s files. In System \
             Settings > Privacy & Security > Files and Folders, find that app (Terminal, your \
             editor, your agent's host) and turn on {toggle} under it, then quit and reopen the \
             app and try again, {extension}"
        ),
        false => format!(
            "the operating system denied ssoxy permission to read {browser}'s files. Run ssoxy as \
             the user that runs {browser}, check that no sandbox or security software blocks the \
             read, {extension}"
        ),
    }
}

/// What the profiles the user asked for gave.
struct Selection<'a> {
    /// How many profiles were asked for: all, or those `--profile` names.
    matched: usize,
    /// The ones with cookies ssoxy sends to the target.
    found: Vec<Found>,
    /// The ones with none, because they could not be read: the session may be in them.
    unreadable: Vec<&'a ProfileExtraction>,
    /// The folders rookie found and could not list, such as Chrome Beta's beside Chrome's, which may
    /// hold profiles. Only where no profile was named: `--profile` can't say which folder it means.
    unlisted: Vec<&'a ExtractionIssue>,
}

/// Goes through the profiles `want` names, or all of them, and sorts out what each gave.
fn select<'a>(report: &'a ExtractionReport, target: &Url, want: Option<&str>) -> Selection<'a> {
    let unlisted = report.issues.iter().filter(|i| {
        relevant(i) && i.code.as_str() == "installation_enumeration_failed" && want.is_none()
    });
    let mut selection = Selection {
        matched: 0,
        found: Vec::new(),
        unreadable: Vec::new(),
        unlisted: unlisted.collect(),
    };
    for profile in &report.profiles {
        if let Some(want) = want
            && !profile_matches(&profile.profile, want)
        {
            continue;
        }
        selection.matched += 1;
        let mapped = profile
            .sources
            .iter()
            .flat_map(|s| s.cookies.iter().map(map_rookie))
            .collect();
        let cookies = select_cookies(target, mapped);
        if !cookies.is_empty() {
            selection.found.push(Found {
                profile: label(&profile.profile),
                cookies,
            });
        } else if failed(profile) {
            selection.unreadable.push(profile);
        }
    }
    selection
}

/// The one profile to read: [`only`], unless a profile or folder that could not be read stands in
/// the way. `name` is the browser's name, for the advice to quit it where it keeps a database locked.
fn choose(selected: Selection, browser: &str, name: &str, target: &Url) -> Result<Option<Found>> {
    let Selection {
        found,
        unreadable,
        unlisted,
        ..
    } = selected;
    let host = target.host_str().unwrap_or_default();
    let Some(found) = only(found, browser, host)? else {
        return Ok(None);
    };
    if unreadable.is_empty() && unlisted.is_empty() {
        return Ok(Some(found));
    }
    let profiles = unreadable.iter().flat_map(|p| {
        std::iter::once(format!("  {}:", label(&p.profile))).chain(profile_issues(p))
    });
    let folders = unlisted.iter().map(|i| format!("  {}", issue_line(i)));
    let checked = profiles.chain(folders).collect::<Vec<_>>().join("\n");
    let locked = unreadable.iter().any(|p| own_issues(p).any(share_locked));
    let quit = locked.then_some(name);
    bail!(
        "{}",
        unsure(&found.profile, browser, target, quit, &checked)
    )
}

/// The one profile that has cookies for `host`, if any. ssoxy never guesses which you meant.
fn only(mut found: Vec<Found>, browser: &str, host: &str) -> Result<Option<Found>> {
    if found.len() > 1 {
        let profiles: Vec<_> = found.iter().map(|f| format!("  {}", f.profile)).collect();
        bail!(
            "more than one {browser} profile has cookies for {host}. Pick one with --profile:\n{}",
            profiles.join("\n")
        );
    }
    Ok(found.pop())
}

/// `<browser> <profile path>`.
fn label(p: &ProfileIdentity) -> String {
    format!("{} {}", p.browser_id.as_str(), path(p))
}

/// The profile's path, without Windows' `\\?\` prefix.
fn path(p: &ProfileIdentity) -> &str {
    p.path.trim_start_matches(r"\\?\")
}

/// Leaves out rookie's note that it skipped a reserved directory such as "Guest Profile": it is
/// reported as an error, but nothing failed.
fn relevant(i: &rookie_cookies::report::ExtractionIssue) -> bool {
    i.code.as_str() != "profile_excluded_service_directory"
}

/// Maps one rookie cookie into ours.
///
/// shortcut: partition_key is always None here — rookie's report `Cookie` drops the CHIPS
/// top-frame site (only its `read` and `*_detailed` APIs expose it). So partitioned cookies are
/// treated as unpartitioned and selected by domain/path alone, which can over-include cookies
/// partitioned under another site. Upgrade to the detailed extraction path if strict CHIPS
/// isolation is needed. `select_cookies` already enforces partitioning when a key is present.
fn map_rookie(c: &rookie_cookies::enums::Cookie) -> Cookie {
    Cookie {
        name: c.name.clone(),
        value: c.value.clone(),
        domain: c.domain.clone(),
        path: c.path.clone(),
        secure: c.secure,
        http_only: c.http_only,
        expires: c.expires.map(|e| e as i64),
        partition_key: None,
    }
}

/// Matches a requested `--profile` against a profile's full path, directory name, display name,
/// or opaque id. The full path tells apart the same directory in the browser's Beta or Dev channel.
fn profile_matches(p: &ProfileIdentity, want: &str) -> bool {
    let path = path(p);
    let dir = path.rsplit(['/', '\\']).next().unwrap_or(path);
    path.eq_ignore_ascii_case(want.trim_end_matches(['/', '\\']))
        || dir.eq_ignore_ascii_case(want)
        || p.display_name.eq_ignore_ascii_case(want)
        || p.profile_id.as_str() == want
}

/// Every relevant issue: report-wide, and per profile and cookie source.
fn issues(
    report: &rookie_cookies::report::ExtractionReport,
) -> impl Iterator<Item = &rookie_cookies::report::ExtractionIssue> {
    report
        .issues
        .iter()
        .chain(report.profiles.iter().flat_map(|p| {
            p.issues
                .iter()
                .chain(p.sources.iter().flat_map(|s| s.issues.iter()))
        }))
        .filter(|i| relevant(i))
}

/// Domain hints passed to rookie to narrow the DB scan. We give every suffix of `host` down to two
/// labels so rookie returns the target's cookies AND any parent-domain cookies; `select_cookies`
/// then filters authoritatively. (rookie's own filter keeps a cookie whose host equals or is a
/// subdomain of a hint, so a broader-than-needed hint only over-fetches — never under-fetches.)
fn domain_hints(host: &str) -> Vec<String> {
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() <= 2 {
        return vec![host.to_owned()];
    }
    (0..=labels.len() - 2)
        .map(|i| labels[i..].join("."))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Browser, CookieSource, RookieSource, SourceArgs, Url};
    use ssoxy_core::config::BrowserKind;

    #[test]
    fn only_firefox_s_cookies_are_read_silently() {
        let source = |browser| {
            RookieSource::new(SourceArgs {
                target: Url::parse("https://app.example.org").unwrap(),
                browser,
                profile: None,
            })
        };
        assert!(source(Browser::Firefox).reads_silently());
        for kind in [BrowserKind::Chrome, BrowserKind::Edge, BrowserKind::Brave] {
            let browser = Browser::Chromium(kind);
            assert!(!source(browser).reads_silently(), "{browser:?}");
        }
    }

    #[test]
    fn a_site_gets_as_long_as_a_new_session_takes_and_a_read_that_may_prompt_is_slower() {
        use std::time::Duration;
        let sign_in = |browser| {
            RookieSource::new(SourceArgs {
                target: Url::parse("https://app.example.org").unwrap(),
                browser,
                profile: None,
            })
            .sign_in()
        };
        let firefox = sign_in(Browser::Firefox);
        assert_eq!(
            (firefox.renews_within, firefox.polls_every),
            (Duration::from_secs(20), Duration::from_secs(3))
        );
        for kind in [BrowserKind::Chrome, BrowserKind::Edge, BrowserKind::Brave] {
            let chromium = sign_in(Browser::Chromium(kind));
            assert_eq!(
                (chromium.renews_within, chromium.polls_every),
                (Duration::from_secs(35), Duration::from_secs(5)),
                "{kind:?}"
            );
            // Seven reads at most, where each may ask for a password.
            let reads = chromium.renews_within.as_secs() / chromium.polls_every.as_secs();
            assert!(reads <= 7);
        }
    }

    /// Reports as rookie builds them, from JSON: its types are `non_exhaustive`, so they can't be
    /// built any other way outside the crate.
    mod report {
        use crate::{ExtractionReport, Url};
        use rookie_cookies::report::{ExtractionStats, ReportStats};
        use serde_json::{Value, json};

        pub fn issue(code: &str, stage: &str, severity: &str, samples: &[&str]) -> Value {
            json!({
                "code": code, "stage": stage, "severity": severity, "occurrences": 1,
                "samples": samples, "browser_id": null, "installation_id": null,
                "profile_id": null, "message": "m"
            })
        }

        /// The same issue with rookie's own words.
        pub fn said(mut issue: Value, message: &str) -> Value {
            issue["message"] = json!(message);
            issue
        }

        /// The cookie database of a profile, with the cookie and issues it reported.
        pub fn source(path: &str, cookie: bool, issues: Vec<Value>) -> Value {
            let cookies = match cookie {
                true => vec![json!({
                    "domain": "app.example.org", "path": "/", "secure": true, "expires": null,
                    "name": "sid", "value": "v", "http_only": true, "same_site": 0
                })],
                false => vec![],
            };
            json!({
                "source": {
                    "role": "persistent", "format": "sqlite", "path": path,
                    "path_lossy": false, "precedence": 0
                },
                "status": "succeeded", "selected": true, "acquisition_strategy": "not_attempted",
                "cookies": cookies, "stats": ExtractionStats::default(), "issues": issues
            })
        }

        pub fn profile(dir: &str, sources: Vec<Value>, issues: Vec<Value>) -> Value {
            let id = "a".repeat(64);
            json!({
                "profile": {
                    "browser_id": "chrome", "installation_id": id, "profile_id": id,
                    "display_name": dir, "path": format!("/b/{dir}"), "path_lossy": false
                },
                "sources": sources, "stats": ExtractionStats::default(), "issues": issues
            })
        }

        pub fn report(profiles: Vec<Value>, issues: Vec<Value>) -> ExtractionReport {
            serde_json::from_value(json!({
                "status": "partial", "summary": ReportStats::default(),
                "profiles": profiles, "issues": issues
            }))
            .unwrap()
        }

        pub fn target() -> Url {
            Url::parse("https://app.example.org/").unwrap()
        }
    }

    #[test]
    fn only_windows_blames_app_bound() {
        let message = super::cannot_decrypt("Chrome", "app.example.org");
        assert_eq!(message.contains("App-Bound"), cfg!(windows), "{message}");
        if cfg!(target_os = "macos") {
            assert!(message.contains("Keychain"), "{message}");
        } else if !cfg!(windows) {
            assert!(message.contains("keyring"), "{message}");
        }
    }

    use super::{
        ExtractionReport, Found, blocked_by_os, denied, diagnose, failed, from_report, refused,
        replay, unsure,
    };
    use report::{issue, profile, report, said, source, target};
    use std::io::{self, ErrorKind};

    fn refusal(kind: ErrorKind) -> io::Result<()> {
        Err(io::Error::from(kind))
    }

    #[test]
    fn one_refusal_among_the_failed_reads_is_a_denied_read() {
        let no = ErrorKind::PermissionDenied;
        assert!(denied([refusal(no), refusal(no)]));
        assert!(denied([refusal(ErrorKind::NotFound), refusal(no), Ok(())]));
        // Missing, or not what ssoxy expects, or readable now: nothing was refused.
        assert!(!denied([
            refusal(ErrorKind::NotFound),
            refusal(ErrorKind::InvalidData),
            refusal(ErrorKind::Other),
            Ok(())
        ]));
        assert!(!denied([]));
    }

    #[test]
    fn a_failed_read_is_tried_again_the_way_it_failed() {
        let dir = tempfile::tempdir().unwrap();
        // A Local State that can be read but is not JSON: rookie reports it, the OS did not refuse it.
        let local_state = dir.path().join("Local State");
        std::fs::write(&local_state, "{ not json").unwrap();
        assert!(replay(&local_state).is_ok());
        assert!(replay(dir.path()).is_ok());
        let missing = replay(&dir.path().join("Missing")).unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
    }

    /// A profile whose cookie database was found and could not be read.
    fn unopened(database: &str) -> rookie_cookies::report::ExtractionReport {
        let issue = issue("source_extraction_failed", "acquisition", "error", &[]);
        report(
            vec![profile(
                "Default",
                vec![source(database, false, vec![issue])],
                vec![],
            )],
            vec![],
        )
    }

    #[cfg(unix)]
    #[test]
    fn a_cookie_database_the_os_refuses_is_a_refusal() {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let chrome = dir.path().join("Chrome");
        std::fs::create_dir(&chrome).unwrap();
        std::fs::write(chrome.join("Cookies"), "").unwrap();
        std::fs::set_permissions(&chrome, Permissions::from_mode(0o000)).unwrap();
        let database = chrome.join("Cookies");
        let (blocked, root) = (
            blocked_by_os(&unopened(database.to_str().unwrap())),
            // The superuser reads anything.
            std::fs::read_dir(&chrome).is_ok(),
        );
        // So that the folder can be removed.
        std::fs::set_permissions(&chrome, Permissions::from_mode(0o700)).unwrap();
        assert!(blocked || root);
    }

    #[test]
    fn a_folder_rookie_could_not_list_is_a_refusal() {
        let listing = |code, severity| {
            let issues = vec![issue(code, "discovery", severity, &["<path>"])];
            blocked_by_os(&report(vec![], issues))
        };
        assert!(listing("installation_enumeration_failed", "error"));
        // A Local State that can't be read does not stop ssoxy listing the profiles.
        assert!(!listing("local_state_invalid", "warning"));
        assert!(!listing("installation_glob_failed", "error"));
    }

    #[cfg(windows)]
    #[test]
    fn a_database_the_browser_holds_locked_is_not_a_refusal() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cookies = dir.path().join("Cookies");
        // How Chrome holds its cookie database while it runs: with no sharing.
        let mut open = std::fs::OpenOptions::new();
        let _held = open
            .write(true)
            .create(true)
            .share_mode(0)
            .open(&cookies)
            .unwrap();
        let error = replay(&cookies).unwrap_err();
        assert_ne!(error.kind(), ErrorKind::PermissionDenied, "{error}");
    }

    #[test]
    fn a_cookie_database_that_opens_or_is_missing_is_no_refusal() {
        let dir = tempfile::tempdir().unwrap();
        // Readable, though no SQLite: rookie fails on it, the OS didn't refuse it.
        let garbage = dir.path().join("Cookies");
        std::fs::write(&garbage, "not sqlite").unwrap();
        assert!(!blocked_by_os(&unopened(garbage.to_str().unwrap())));
        let missing = dir.path().join("Missing");
        assert!(!blocked_by_os(&unopened(missing.to_str().unwrap())));
        // A source that reported nothing is not tried again.
        let fine = report(
            vec![profile(
                "Default",
                vec![source(missing.to_str().unwrap(), false, vec![])],
                vec![],
            )],
            vec![],
        );
        assert!(!blocked_by_os(&fine));
    }

    #[test]
    fn a_browser_with_no_profile_was_not_found_unless_the_os_refused_it() {
        let stopped = report(
            vec![],
            vec![issue(
                "installation_enumeration_failed",
                "discovery",
                "error",
                &["/b"],
            )],
        );
        let missing = diagnose(&stopped, "chrome", false);
        assert!(missing.contains("no chrome profile was found"), "{missing}");
        let refused = diagnose(&stopped, "chrome", true);
        assert!(!refused.contains("was found"), "{refused}");
        assert!(
            refused.contains("no chrome profile could be read: the OS did not let ssoxy read it")
        );
        // The detail lines stay for the failures that are not refusals.
        assert!(refused.contains("installation_enumeration_failed at discovery: m"));
    }

    #[test]
    fn the_advice_names_the_pane_on_macos_and_the_extension_everywhere() {
        let (mac, other) = (refused("Chrome", true), refused("Chrome", false));
        for message in [&mac, &other] {
            assert!(message.contains("Chrome's files"), "{message}");
            assert!(message.contains("--method extension"), "{message}");
            assert!(message.contains("/getting-started/extension/"), "{message}");
        }
        assert!(mac.contains("System Settings > Privacy & Security > Files and Folders"));
        assert!(mac.contains("blocking the app that runs ssoxy"), "{mac}");
        assert!(
            !other.contains("macOS") && !other.contains("System Settings"),
            "{other}"
        );
        // Chrome's toggle is known by name; the other browsers' are not guessed.
        assert!(mac.contains("\"Google Chrome.app\" toggle"), "{mac}");
        for browser in ["Edge", "Brave", "Firefox"] {
            let message = refused(browser, true);
            assert!(message.contains("the toggle for your browser"), "{message}");
            assert!(!message.contains(".app"), "{message}");
        }
    }

    #[test]
    fn a_profile_is_unreadable_only_for_an_error_that_hides_its_cookies() {
        let error = |code| vec![issue(code, "acquisition", "error", &[])];
        let looks = |p| failed(&report(vec![p], vec![]).profiles[0]);
        assert!(looks(profile(
            "A",
            vec![],
            error("source_extraction_failed")
        )));
        assert!(looks(profile(
            "A",
            vec![source("/b/A/Cookies", false, error("decrypt_failed"))],
            vec![]
        )));
        assert!(!looks(profile(
            "A",
            vec![],
            vec![issue("local_state_invalid", "discovery", "warning", &[])]
        )));
        assert!(!looks(profile(
            "A",
            vec![],
            vec![issue("duplicate_profile", "discovery", "info", &[])]
        )));
        // rookie's note that it skipped "Guest Profile" is no failure.
        assert!(!looks(profile(
            "A",
            vec![],
            error("profile_excluded_service_directory")
        )));
        assert!(!looks(profile(
            "A",
            vec![source("/b/A/Cookies", false, vec![])],
            vec![]
        )));
    }

    /// What reading Chrome's `report` for app.example.org says, for `profile` if one is named.
    fn read(report: &ExtractionReport, profile: Option<&str>) -> anyhow::Result<Found> {
        let src = SourceArgs {
            target: target(),
            browser: Browser::Chromium(BrowserKind::Chrome),
            profile: profile.map(str::to_owned),
        };
        from_report(report, &target(), &src, "app.example.org")
    }

    fn failure(report: &ExtractionReport, profile: Option<&str>) -> String {
        format!("{:#}", read(report, profile).err().expect("no cookies"))
    }

    fn signed_in() -> serde_json::Value {
        profile(
            "Default",
            vec![source("/b/Default/Cookies", true, vec![])],
            vec![],
        )
    }

    /// A profile whose cookie database failed to open, with rookie's `message` for it.
    fn unopened_profile(message: &str) -> serde_json::Value {
        let failure = issue("source_extraction_failed", "acquisition", "error", &[]);
        let source = source("/b/Profile 2/Cookies", false, vec![said(failure, message)]);
        profile("Profile 2", vec![source], vec![])
    }

    #[test]
    fn a_profile_that_could_not_be_read_is_not_skipped_for_one_that_could() {
        // Another profile that simply has no cookies for the site, with a warning only.
        let other = profile(
            "Profile 3",
            vec![],
            vec![issue("local_state_invalid", "discovery", "warning", &[])],
        );
        let report = report(vec![signed_in(), unopened_profile("denied"), other], vec![]);

        // No profile picked: the one that was read may not be the one signed in.
        let error = failure(&report, None);
        assert!(
            error.contains("Profile 2") && !error.contains("Profile 3"),
            "{error}"
        );
        assert!(
            error.contains("source_extraction_failed at acquisition"),
            "{error}"
        );
        // What a notification and a 401 show is the first line: no path (the home folder has the
        // user's name), and what to do, which is to pick a profile, to use the extension, or to
        // run the command that lists what went wrong.
        let first = error.lines().next().unwrap();
        assert!(
            !first.contains("/b/") && !first.contains("Profile") && !first.contains("see below"),
            "{first}"
        );
        for step in [
            "--profile",
            "--method extension",
            "`ssoxy cookies https://app.example.org/ --method cookies --browser chrome`",
        ] {
            assert!(first.contains(step), "{step}: {first}");
        }
        // The profiles come after it.
        assert!(
            error.contains("\nHas cookies: chrome /b/Default\n"),
            "{error}"
        );
        assert!(
            error.contains("\nChecked:\n  chrome /b/Profile 2:"),
            "{error}"
        );

        // --profile names the one that was read: the others are not asked about.
        assert!(read(&report, Some("Default")).is_ok());

        // --profile names the one that could not: nothing was read, and the failure says why.
        let named = failure(&report, Some("Profile 2"));
        assert!(
            named.starts_with("could not read the chrome cookies for app.example.org."),
            "{named}"
        );
    }

    #[test]
    fn only_a_locked_database_is_to_quit_the_browser() {
        // Windows' own word for a database a running browser holds open for itself.
        let locked = unopened_profile("os error 32: share-locked by another process");
        let error = failure(&report(vec![signed_in(), locked], vec![]), None);
        let first = error.lines().next().unwrap();
        assert!(
            first.contains("Quit Chrome completely") && first.contains("--profile"),
            "{first}"
        );
        assert!(!first.contains("/b/"), "{first}");

        // What stops a read for another reason, such as a row that won't decrypt, is not mended by
        // quitting the browser.
        let broken = unopened_profile("cannot decrypt the key");
        let error = failure(&report(vec![signed_in(), broken], vec![]), None);
        let first = error.lines().next().unwrap();
        assert!(!first.contains("Quit"), "{first}");
        assert!(first.contains("--method extension"), "{first}");
    }

    #[test]
    fn a_profile_that_matches_nothing_is_a_wrong_name_unless_the_os_hid_the_folder() {
        // The OS refuses the browser's folder: there is no profile to match, whatever --profile says.
        let denied = issue("installation_enumeration_failed", "discovery", "error", &[]);
        let report_denied = report(vec![], vec![denied.clone()]);
        for name in [None, Some("Default")] {
            let message = failure(&report_denied, name);
            assert!(
                refusal_text(&message) && !message.contains("matches"),
                "{name:?}: {message}"
            );
            assert!(
                message.contains("no chrome profile could be read"),
                "{message}"
            );
        }

        // The same beside a profile that reads, when the name matches none of them: the profile
        // may be in the folder the OS hid.
        let beside = report(vec![signed_in()], vec![denied]);
        let message = failure(&beside, Some("Work"));
        assert!(
            refusal_text(&message) && !message.contains("matches"),
            "{message}"
        );

        // With nothing refused, it is a wrong name, and the paths are not in the first line.
        let message = failure(&report(vec![signed_in()], vec![]), Some("Work"));
        let first = message.lines().next().unwrap();
        assert!(
            first.starts_with("no chrome profile matches \"Work\"") && !first.contains("/b/"),
            "{first}"
        );
        assert!(message.ends_with("\nAvailable:\n  /b/Default"), "{message}");
        let message = failure(&report(vec![], vec![]), Some("Work"));
        assert!(
            message.lines().count() == 1 && message.contains("found none"),
            "{message}"
        );
    }

    #[test]
    fn a_folder_the_os_hid_beside_one_that_read_is_not_skipped() {
        let denied = issue("installation_enumeration_failed", "discovery", "error", &[]);
        let report = report(
            vec![signed_in()],
            vec![said(denied, "read directory <path>")],
        );

        // Chrome's folder reads, another's (Chrome Beta's) does not: the session may be there.
        let error = failure(&report, None);
        let first = error.lines().next().unwrap();
        assert!(
            first.starts_with("could not read every chrome profile") && !first.contains("/b/"),
            "{first}"
        );
        assert!(
            error.contains("\nHas cookies: chrome /b/Default\n"),
            "{error}"
        );
        assert!(
            error.contains("installation_enumeration_failed at discovery: read directory"),
            "{error}"
        );

        // --profile names the one that reads: no folder is asked about.
        assert!(read(&report, Some("Default")).is_ok());
    }

    /// Whether the message says that the OS refused: the macOS text, or the other one.
    fn refusal_text(message: &str) -> bool {
        message.contains("blocking the app that runs ssoxy")
            || message.contains("denied ssoxy permission to read Chrome's files")
    }

    #[test]
    fn a_firefox_profile_is_listed_after_the_first_line() {
        let target = target();
        let message = unsure(
            "firefox /f/A",
            "Firefox",
            &target,
            None,
            "  firefox /f/B: m",
        );
        let first = message.lines().next().unwrap();
        assert!(!first.contains("/f/"), "{first}");
        assert!(first.contains("--browser firefox"), "{first}");
        assert!(
            message.contains("\nHas cookies: firefox /f/A\n"),
            "{message}"
        );
        assert!(
            message.ends_with("\nChecked:\n  firefox /f/B: m"),
            "{message}"
        );
    }
}
