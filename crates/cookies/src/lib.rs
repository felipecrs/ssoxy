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
use rookie_cookies::report::ProfileIdentity;
use ssoxy_core::{
    config::Browser,
    cookie::{Cookie, CookieSource, Found, NoCookies, select_cookies},
};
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
    /// Without it, ssoxy reads every profile and needs exactly one with cookies for the target,
    /// except when Firefox's profiles.ini names the profile of exactly one installation (a removed
    /// one counts): then it reads that profile.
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
/// and never guesses which profile you meant.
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

    let mut matched = 0;
    let mut found: Vec<Found> = Vec::new();
    for profile in &report.profiles {
        if let Some(want) = &src.profile
            && !profile_matches(&profile.profile, want)
        {
            continue;
        }
        matched += 1;
        let mapped = profile
            .sources
            .iter()
            .flat_map(|s| s.cookies.iter().map(map_rookie))
            .collect();
        let cookies = select_cookies(target, mapped);
        if !cookies.is_empty() {
            found.push(Found {
                profile: label(&profile.profile),
                cookies,
            });
        }
    }

    if let Some(want) = &src.profile
        && matched == 0
    {
        bail!(
            "no {browser} profile matches {want:?}; available: {}",
            profile_names(&report).join(", ")
        );
    }
    if let Some(found) = only(found, browser, &host)? {
        return Ok(found);
    }
    // Never carry on without a session: requests would go out anonymously, and a site that
    // answers anonymous API calls with 200 (ci.jenkins.io returns `{}`) gives no sign of it.
    let checked = diagnose(&report, browser);
    if issues(&report).any(|i| i.message.contains("share-locked")) {
        // Chrome and Edge on Windows open the cookie database for exclusive use while they run.
        bail!(
            "could not read the cookies for {host}: {browser} is running and keeps its cookie \
             database locked. Quit {browser} completely (check for it in the system tray too), \
             then try again.\n{checked}"
        );
    }
    if issues(&report).any(|i| i.code.as_str() == "decrypt_failed" || i.stage.as_str() == "decrypt")
    {
        bail!("{}\n{checked}", cannot_decrypt(src.browser.name(), &host));
    }
    if issues(&report).any(|i| i.severity.as_str() == "error") {
        bail!("could not read the {browser} cookies for {host}.\n{checked}");
    }
    // On Windows the browser holds its cookie database locked while it runs (see above).
    let quit = if cfg!(windows) {
        format!(" and quit it (ssoxy cannot read {browser}'s cookies while it runs)")
    } else {
        String::new()
    };
    Err(NoCookies(format!(
        "no {browser} profile has cookies for {host}. Log in to {target} in {browser}{quit}, \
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

/// One line per profile rookie scanned, with the issues it reported (never cookie values).
fn diagnose(report: &rookie_cookies::report::ExtractionReport, browser: &str) -> String {
    let issue = |i: &rookie_cookies::report::ExtractionIssue| {
        format!("{} at {}: {}", i.code.as_str(), i.stage.as_str(), i.message)
    };
    let mut lines: Vec<String> = report
        .issues
        .iter()
        .filter(|i| relevant(i))
        .map(|i| format!("  {}", issue(i)))
        .collect();
    for p in &report.profiles {
        let found: usize = p.sources.iter().map(|s| s.cookies.len()).sum();
        let note = if found == 0 {
            "no cookies for this site".to_owned()
        } else {
            format!("{found} cookie(s) for this domain, none of them sent to this URL")
        };
        lines.push(format!("  {}: {note}", label(&p.profile)));
        let nested = p
            .issues
            .iter()
            .chain(p.sources.iter().flat_map(|s| s.issues.iter()))
            .filter(|i| relevant(i));
        lines.extend(nested.map(|i| format!("    {}", issue(i))));
    }
    if report.profiles.is_empty() {
        lines.push(format!("  no {browser} profile was found"));
    }
    format!("Checked:\n{}", lines.join("\n"))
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

fn profile_names(report: &rookie_cookies::report::ExtractionReport) -> Vec<String> {
    report
        .profiles
        .iter()
        .map(|p| p.profile.path.trim_start_matches(r"\\?\").to_owned())
        .collect()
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
}
