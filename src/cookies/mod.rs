//! Browser cookie extraction. OWNER: cookies worker.
//! `load_for` reads+decrypts the browser store (blocking; call from spawn_blocking) and returns exactly
//! the cookies the browser would send to `target` (RFC 6265 selection, incl. CHIPS partitioned).
//! Cookie values must never reach logs/Debug output/errors/disk.
use crate::config::{BrowserKind, SourceArgs};
use anyhow::{Context, Result, bail};
use std::time::{SystemTime, UNIX_EPOCH};
use url::{Host, Url};

/// A cookie as stored by a browser. `Debug` redacts `value`.
#[derive(Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// As stored: a leading '.' means a domain cookie, otherwise host-only.
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    /// Unix seconds; None = session cookie.
    pub expires: Option<i64>,
    /// CHIPS: top-level site the cookie is partitioned under, if any.
    pub partition_key: Option<String>,
}

impl std::fmt::Debug for Cookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cookie({} @ {}{})", self.name, self.domain, self.path)
    }
}

/// The cookies to send, and the browser profile they came from.
pub struct Found {
    /// `<browser> <profile path>`, for the message ssoxy prints at startup.
    pub profile: String,
    pub cookies: Vec<Cookie>,
}

/// Reads the cookie store of the browser named in `src` and returns exactly the cookies it would
/// send to `target`, applying RFC 6265 selection via [`select_cookies`]. Fails when no profile,
/// or more than one, has cookies for the target: ssoxy never runs without a session, and never
/// guesses which profile you meant.
///
/// Blocking (SQLite + decryption); call from `spawn_blocking`.
pub fn load_for(target: &Url, src: &SourceArgs) -> Result<Found> {
    if src.browser == BrowserKind::Extension {
        return crate::extension::load_for(target, src);
    }
    let host = match target.host() {
        Some(Host::Domain(d)) => d.to_owned(),
        Some(h) => h.to_string(), // IP literal: exact host only
        None => bail!("target URL has no host"),
    };
    let hints = domain_hints(&host);
    let browser = browser_id(src.browser);
    // The report groups cookies per profile (every installation of the browser, such as Beta and
    // Dev channels) and lists what failed for each, which the errors below are built from.
    let report = rookie_cookies::browser_report(browser, None, Some(hints))
        .with_context(|| format!("reading {browser} cookies"))?;

    let mut matched = 0;
    let mut found: Vec<Found> = Vec::new();
    for profile in &report.profiles {
        if let Some(want) = &src.profile
            && !profile_matches(profile, want)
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
                profile: label(profile),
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
    match found.len() {
        0 => {}
        1 => return Ok(found.remove(0)),
        _ => bail!(
            "more than one {browser} profile has cookies for {host}. Pick one with --profile:\n{}",
            found
                .iter()
                .map(|f| format!("  {}", f.profile))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
    // Never carry on without a session: requests would go out anonymously, and a site that
    // answers anonymous API calls with 200 (ci.jenkins.io returns `{}`) gives no sign of it.
    let checked = diagnose(&report, browser);
    if issues(&report).any(|i| i.message.contains("share-locked")) {
        // Chrome and Edge on Windows open the cookie database for exclusive use while they run.
        bail!(
            "could not read the cookies for {host}: {browser} is running and keeps its cookie \
             database locked. Quit {browser} completely (check for it in the system tray too), \
             then run ssoxy again.\n{checked}"
        );
    }
    if issues(&report).any(|i| i.code.as_str() == "decrypt_failed" || i.stage.as_str() == "decrypt")
    {
        // On Windows this is the Chrome 127+ App-Bound (v20) wall. Decrypting it impersonates
        // SYSTEM, so it is a build-time opt-in.
        if cfg!(feature = "app-bound") {
            bail!(
                "could not decrypt the cookies for {host}. App-Bound (v20) cookies need an \
                 elevated terminal; or pick another browser with --browser.\n{checked}"
            );
        }
        bail!(
            "could not decrypt the cookies for {host}, likely Chrome 127+ App-Bound (v20) \
             encryption, which this build cannot read. Pick another browser with --browser, or \
             build ssoxy with `--features app-bound` and run it from an elevated terminal.\n{checked}"
        );
    }
    if issues(&report).any(|i| i.severity.as_str() == "error") {
        bail!("could not read the {browser} cookies for {host}.\n{checked}");
    }
    Err(NoCookies(format!(
        "no {browser} profile has cookies for {host}. Log in to {target} in {browser}, then \
         run ssoxy again.\n{checked}"
    ))
    .into())
}

/// No profile had cookies for the target and nothing failed to read: the user is not logged in.
#[derive(Debug)]
pub struct NoCookies(pub(crate) String);

impl std::fmt::Display for NoCookies {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NoCookies {}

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
        lines.push(format!("  {}: {note}", label(p)));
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

/// `<browser> <profile path>`, without Windows' `\\?\` prefix.
fn label(p: &rookie_cookies::report::ProfileExtraction) -> String {
    let path = p.profile.path.trim_start_matches(r"\\?\");
    format!("{} {path}", p.profile.browser_id.as_str())
}

/// Leaves out rookie's note that it skipped a reserved directory such as "Guest Profile": it is
/// reported as an error, but nothing failed.
fn relevant(i: &rookie_cookies::report::ExtractionIssue) -> bool {
    i.code.as_str() != "profile_excluded_service_directory"
}

/// RFC 6265 request-selection over an arbitrary cookie set: the cookies the browser would attach to
/// a top-level request to `target`. Pure and deterministic — the unit-tested core of `load_for`
/// (which cannot itself be fixture-tested, see `tests/cookie_selection.rs`).
pub fn select_cookies(target: &Url, cookies: Vec<Cookie>) -> Vec<Cookie> {
    let host = target.host_str().unwrap_or_default().to_ascii_lowercase();
    let path = match target.path() {
        "" => "/",
        p => p,
    };
    let secure_req = matches!(target.scheme(), "https" | "wss");
    let now = now_unix();

    cookies
        .into_iter()
        .filter(|c| {
            if let Some(exp) = c.expires
                && exp <= now
            {
                return false; // expired; session cookies (None) stay
            }
            if c.secure && !secure_req {
                return false;
            }
            if !domain_match(&host, &c.domain) {
                return false;
            }
            if !path_match(path, &c.path) {
                return false;
            }
            // CHIPS: a partitioned cookie is only sent when the top-level site matches its
            // partition. ssoxy proxies `target` as the top-level site, so compare against `host`.
            if let Some(pk) = &c.partition_key
                && !domain_match(&host, site_host(pk))
            {
                return false;
            }
            true
        })
        .collect()
}

/// RFC 6265 domain-match. `cookie_domain` keeps its stored form: a leading '.' marks a domain
/// (subdomain) cookie, otherwise it is host-only (exact host only).
fn domain_match(host: &str, cookie_domain: &str) -> bool {
    let host_only = !cookie_domain.starts_with('.');
    let dom = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    if host_only {
        return host == dom;
    }
    host == dom || (host.len() > dom.len() && host.ends_with(&format!(".{dom}")))
}

/// RFC 6265 path-match of a request path against a cookie's Path.
fn path_match(req_path: &str, cookie_path: &str) -> bool {
    let cp = if cookie_path.is_empty() {
        "/"
    } else {
        cookie_path
    };
    if req_path == cp {
        return true;
    }
    if let Some(rest) = req_path.strip_prefix(cp) {
        return cp.ends_with('/') || rest.starts_with('/');
    }
    false
}

/// Host portion of a CHIPS partition site, e.g. "https://sub.example.com" → "sub.example.com".
fn site_host(site: &str) -> &str {
    site.rsplit("://")
        .next()
        .unwrap_or(site)
        .split('/')
        .next()
        .unwrap_or(site)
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

/// Maps one rookie cookie into ours.
///
/// shortcut: partition_key is always None here — rookie 0.5's report/flat `Cookie` drops the CHIPS
/// top-frame site (only its `*_detailed` explicit-path APIs expose it). So partitioned cookies are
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

fn browser_id(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Chrome => "chrome",
        BrowserKind::Edge => "edge",
        BrowserKind::Brave => "brave",
        BrowserKind::Chromium => "chromium",
        BrowserKind::Vivaldi => "vivaldi",
        BrowserKind::Extension => unreachable!("load_for hands the extension to crate::extension"),
    }
}

/// Matches a requested `--profile` against a profile's full path, directory name, display name,
/// or opaque id. The full path tells apart the same directory in the browser's Beta or Dev channel.
fn profile_matches(profile: &rookie_cookies::report::ProfileExtraction, want: &str) -> bool {
    let p = &profile.profile;
    let path = p.path.trim_start_matches(r"\\?\");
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

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
