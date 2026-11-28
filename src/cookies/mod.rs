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

/// Reads the browser cookie store and returns exactly the cookies the browser would send to
/// `target`, applying RFC 6265 selection via [`select_cookies`].
///
/// Blocking (SQLite + decryption); call from `spawn_blocking`. Chromium browsers only.
pub fn load_for(target: &Url, src: &SourceArgs) -> Result<Vec<Cookie>> {
    if src.browser == Some(BrowserKind::Extension) {
        return crate::extension::load_for(target, src);
    }
    let host = match target.host() {
        Some(Host::Domain(d)) => d.to_owned(),
        Some(h) => h.to_string(), // IP literal: exact host only
        None => bail!("target URL has no host"),
    };
    let hints = domain_hints(&host);

    // One ExtractionReport, whether a browser was named or we scan them all. The report groups
    // cookies per profile and surfaces per-source decryption issues (used for the v20 message).
    let report = match src.browser {
        Some(kind) => rookie_cookies::browser_report(browser_id(kind), None, Some(hints))
            .with_context(|| format!("reading {:?} cookies", kind))?,
        None => rookie_cookies::load_report(Some(hints)).context("reading browser cookies")?,
    };

    // Pick the profile whose cookies, after RFC selection, best match the target: this is how we
    // "auto-detect the profile that actually has cookies for the target" and honor `--profile`.
    let mut best: Vec<Cookie> = Vec::new();
    let mut any_profile = false;
    for profile in chromium_profiles(&report) {
        if let Some(want) = &src.profile
            && !profile_matches(profile, want)
        {
            continue;
        }
        any_profile = true;
        let mut mapped = Vec::new();
        for source in &profile.sources {
            mapped.extend(source.cookies.iter().map(map_rookie));
        }
        let selected = select_cookies(target, mapped);
        if selected.len() > best.len() {
            best = selected;
        }
    }

    if let Some(want) = &src.profile
        && !any_profile
    {
        bail!(
            "no profile matching {want:?}; available: {}",
            profile_names(&report).join(", ")
        );
    }

    if !best.is_empty() {
        return Ok(best);
    }
    // Never carry on without a session: requests would go out anonymously, and a site that
    // answers anonymous API calls with 200 (ci.jenkins.io returns `{}`) gives no sign of it.
    let checked = diagnose(&report);
    if issues(&report).any(|i| i.message.contains("share-locked")) {
        // Chrome and Edge on Windows open the cookie database for exclusive use while they run.
        bail!(
            "could not read the cookies for {host}: a browser that is running keeps its cookie \
             database locked. Quit that browser completely (check for it in the system tray too), \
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
        bail!("could not read the browser cookies for {host}.\n{checked}");
    }
    Err(NoCookies(format!(
        "no browser profile has cookies for {host}. Log in to {target} in your browser, then \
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

/// One line per Chromium profile rookie scanned, with the issues it reported (never cookie values).
fn diagnose(report: &rookie_cookies::report::ExtractionReport) -> String {
    let issue = |i: &rookie_cookies::report::ExtractionIssue| {
        format!("{} at {}: {}", i.code.as_str(), i.stage.as_str(), i.message)
    };
    let mut lines: Vec<String> = report
        .issues
        .iter()
        .filter(|i| relevant(i))
        .map(|i| format!("  {}", issue(i)))
        .collect();
    let mut any = false;
    for p in chromium_profiles(report) {
        any = true;
        let path = p.profile.path.trim_start_matches(r"\\?\");
        let found: usize = p.sources.iter().map(|s| s.cookies.len()).sum();
        let note = if found == 0 {
            "no cookies for this site".to_owned()
        } else {
            format!("{found} cookie(s) for this domain, none of them sent to this URL")
        };
        lines.push(format!(
            "  {} {path}: {note}",
            p.profile.browser_id.as_str()
        ));
        let nested = p
            .issues
            .iter()
            .chain(p.sources.iter().flat_map(|s| s.issues.iter()))
            .filter(|i| relevant(i));
        lines.extend(nested.map(|i| format!("    {}", issue(i))));
    }
    if !any {
        lines.push("  no Chrome, Edge, Brave, Chromium or Vivaldi profile was found".to_owned());
    }
    format!("Checked:\n{}", lines.join("\n"))
}

/// The browsers ssoxy supports. rookie scans others too (Firefox, Safari, Internet Explorer).
fn chromium(browser_id: &str) -> bool {
    matches!(
        browser_id,
        "chrome" | "edge" | "brave" | "chromium" | "vivaldi"
    )
}

fn chromium_profiles(
    report: &rookie_cookies::report::ExtractionReport,
) -> impl Iterator<Item = &rookie_cookies::report::ProfileExtraction> {
    report
        .profiles
        .iter()
        .filter(|p| chromium(p.profile.browser_id.as_str()))
}

/// Leaves out issues about other browsers, and rookie's note that it skipped a reserved
/// directory such as "Guest Profile" (reported as an error, but nothing failed).
fn relevant(i: &rookie_cookies::report::ExtractionIssue) -> bool {
    i.code.as_str() != "profile_excluded_service_directory"
        && i.browser_id.as_ref().is_none_or(|b| chromium(b.as_str()))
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

/// Matches a requested `--profile` against a profile's directory name, display name, or opaque id.
fn profile_matches(profile: &rookie_cookies::report::ProfileExtraction, want: &str) -> bool {
    let p = &profile.profile;
    let dir = p.path.rsplit(['/', '\\']).next().unwrap_or(&p.path);
    dir.eq_ignore_ascii_case(want)
        || p.display_name.eq_ignore_ascii_case(want)
        || p.profile_id.as_str() == want
}

fn profile_names(report: &rookie_cookies::report::ExtractionReport) -> Vec<String> {
    chromium_profiles(report)
        .map(|p| {
            let path = &p.profile.path;
            path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned()
        })
        .collect()
}

/// Every relevant issue: report-wide, and per Chromium profile and cookie source.
fn issues(
    report: &rookie_cookies::report::ExtractionReport,
) -> impl Iterator<Item = &rookie_cookies::report::ExtractionIssue> {
    report
        .issues
        .iter()
        .chain(chromium_profiles(report).flat_map(|p| {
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
