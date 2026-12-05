//! ssoxy, DevTools method: ask the browser itself for its cookies over the DevTools protocol,
//! instead of reading its cookie files. See docs/adr/0003-devtools-cookie-sources.md.
//!
//! - `running`: the user's running browser and everyday profile, through the browser's own
//!   consent flow. The user turns remote debugging on at chrome://inspect/#remote-debugging, and
//!   the browser asks them to allow every connection.
//! - `dedicated`: a separate profile that ssoxy owns and starts with `--remote-debugging-pipe`.
//!   The user logs in to it once with `ssoxy-devtools login`.
//!
//! Both fail when an enterprise policy disables remote debugging, and never try anything else.
//! The cookies are replayed through core's [`ssoxy_core::upstream::CookieReplayUpstream`] via
//! [`DevtoolsSource`]. Cookie values never reach logs, errors or disk. The browser-reaching
//! pieces (executable, endpoint, policy check) live in [`ssoxy_cdp`], shared with the browser
//! method.
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::{Cookie, CookieSource, Found, NoCookies, select_cookies};
use ssoxy_core::expiry::login::SignIn;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use url::Url;

// Re-exported so the end-to-end tests can point ssoxy at a test browser and read its own path.
pub use ssoxy_cdp::{BROWSER_PATH_ENV, executable};

pub use ssoxy_core::config::DevtoolsMode;

/// The DevTools method as a [`CookieSource`]: read the cookies the browser would send, over CDP.
pub struct DevtoolsSource {
    browser: BrowserKind,
    mode: DevtoolsMode,
}

impl DevtoolsSource {
    pub fn new(browser: BrowserKind, mode: DevtoolsMode) -> Self {
        Self { browser, mode }
    }
}

impl CookieSource for DevtoolsSource {
    fn load(&self, target: &Url) -> Result<Found> {
        load_for(target, self.browser, self.mode)
    }

    /// A read in `running` mode asks the user to click Allow, and one in `dedicated` mode starts
    /// the browser: a client retrying in a loop must not do either every few seconds.
    fn reread_after(&self) -> Duration {
        Duration::from_secs(60)
    }

    fn open_login(&self, login_url: &Url) {
        match self.mode {
            // Reopen ssoxy's own profile, the one `dedicated` reads from.
            DevtoolsMode::Dedicated => open_dedicated(self.browser, login_url),
            // The running browser holds the session, whichever one is the system default.
            DevtoolsMode::Running => cdp::open_login(self.browser, login_url),
        }
    }

    fn sign_in(&self) -> SignIn {
        let name = self.browser.name();
        match self.mode {
            // The read starts the browser on that profile, which a window still open would hold.
            DevtoolsMode::Dedicated => SignIn {
                browser: format!("the {name} window ssoxy opened"),
                then: Some("close that window".to_owned()),
                ..SignIn::default()
            },
            DevtoolsMode::Running => SignIn {
                browser: name.to_owned(),
                after: Some(format!(
                    "{name} then asks whether to allow remote debugging: click Allow."
                )),
                ..SignIn::default()
            },
        }
    }
}

/// The cookies `browser` would send to `target`, read through the DevTools protocol.
pub fn load_for(target: &Url, browser: BrowserKind, mode: DevtoolsMode) -> Result<Found> {
    let name = browser.name();
    let host = target.host_str().unwrap_or_default();
    let (profile, all, not_logged_in) = match mode {
        DevtoolsMode::Running => (
            format!("the running {name} (the profile it started with)"),
            running(browser)?,
            format!("Log in to {target} in {name}, then try again."),
        ),
        DevtoolsMode::Dedicated => {
            let dir = dedicated_dir(browser)?;
            let again = format!(
                "Log in to {target} in the window that opens (or with `ssoxy-devtools login \
                 {target} --browser {}`), close the window, then try again.",
                browser.id()
            );
            if !dir.exists() {
                return Err(NoCookies(format!("ssoxy has no {name} profile yet. {again}")).into());
            }
            // brave-core's BraveCleanupSessionCookiesOnSessionRestore feature drops them on
            // purpose; ssoxy leaves that privacy choice alone.
            let brave = if browser == BrowserKind::Brave {
                " Brave deletes session cookies whenever it starts again, so this works only for \
                 sites that keep you logged in with a persistent cookie (a \"remember me\" option)."
            } else {
                ""
            };
            (
                format!("the ssoxy {name} profile at {}", dir.display()),
                dedicated(browser, &dir)?,
                format!("{again}{brave}"),
            )
        }
    };
    let cookies = select_cookies(target, all);
    if cookies.is_empty() {
        return Err(NoCookies(format!(
            "{profile} has no cookies for {host}. {not_logged_in}"
        ))
        .into());
    }
    Ok(Found { profile, cookies })
}

/// `ssoxy-devtools login`: opens the dedicated profile at `url` and waits until the user closes it.
pub fn login(browser: BrowserKind, url: &Url) -> Result<u8> {
    login_at(browser, &dedicated_dir(browser)?, url)?;
    ssoxy_core::eprintln!(
        "ssoxy: done. Pass `--browser {} --devtools dedicated` to `ssoxy-devtools run` to use this session.",
        browser.id()
    );
    Ok(0)
}

/// Opens `url` in the profile at `dir`, in a window, and waits until the user closes it.
pub fn login_at(browser: BrowserKind, dir: &Path, url: &Url) -> Result<()> {
    if ssoxy_core::browser::no_open() {
        bail!(
            "not opening {url}: {} is set",
            ssoxy_core::browser::NO_OPEN_ENV
        );
    }
    let name = browser.name();
    let mut cmd = Command::new(executable(browser)?);
    cmd.args(login_args(dir, url)?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    ssoxy_core::eprintln!(
        "ssoxy: opening {url} in the ssoxy {name} profile ({}). Log in, then close the window.",
        dir.display()
    );
    let status = cmd.status().with_context(|| format!("starting {name}"))?;
    if status.code() == Some(cdp::PROFILE_IN_USE) {
        return Err(ProfileInUse {
            browser,
            dir: dir.to_owned(),
        }
        .into());
    }
    if !status.success() {
        bail!("{name} exited with {status}");
    }
    Ok(())
}

/// [`login_at`]'s browser quit at once (exit 21): another process holds the profile. A caller that
/// knows who can say so instead.
#[derive(Debug)]
pub struct ProfileInUse {
    pub browser: BrowserKind,
    pub dir: PathBuf,
}

impl std::fmt::Display for ProfileInUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} quit at once: another program holds this profile ({}), most likely ssoxy using \
             it without a window (ssoxy-webtools closes it 5 minutes after its last page). Stop \
             that program, or wait for it, then run this again.",
            self.browser.name(),
            self.dir.display()
        )
    }
}

impl std::error::Error for ProfileInUse {}

/// Opens `url` in the dedicated profile without waiting, for when the session has expired. Started
/// as core starts every login browser, so that it outlives ssoxy: a host that stops ssoxy must not
/// close it before the user logs in and Chromium saves the cookies.
pub fn open_dedicated(browser: BrowserKind, url: &Url) {
    let Ok(dir) = dedicated_dir(browser) else {
        return;
    };
    if let (Ok(exe), Ok(args)) = (executable(browser), login_args(&dir, url)) {
        let _ = ssoxy_core::browser::start(&exe, &args);
    }
}

/// A plain browser window on the dedicated profile, which this creates: no DevTools switch, so the
/// site sees an ordinary browser (`--remote-debugging-pipe` would set `navigator.webdriver`).
fn login_args(dir: &Path, url: &Url) -> Result<Vec<OsString>> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let mut profile = OsString::from("--user-data-dir=");
    profile.push(std::path::absolute(dir)?);
    Ok(vec![
        profile,
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        url.as_str().into(),
    ])
}

/// Runs `check` (the policy check) until it first passes, then never again in this process, which
/// reads one browser. It starts a headless browser, which every re-read would otherwise pay again,
/// and a policy that turns DevTools off mid-run fails the read itself anyway.
pub fn check_policies_once(check: impl FnOnce() -> Result<()>) -> Result<()> {
    static PASSED: AtomicBool = AtomicBool::new(false);
    if !PASSED.load(Ordering::Relaxed) {
        check()?;
        PASSED.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// Mode `running`: connect to the running browser, wait for the user's approval, read, leave.
fn running(browser: BrowserKind) -> Result<Vec<Cookie>> {
    check_policies_once(|| cdp::check_policies(browser))?;
    let (port, path) = cdp::endpoint(browser)?;
    ssoxy_core::notify::tell(
        "needs you to click Allow",
        &format!(
            "click Allow in {}'s \"Allow remote debugging?\" dialog so ssoxy can read the cookies",
            browser.name()
        ),
    );
    let mut session = cdp::Session::connect(port, &path, cdp::APPROVAL)
        .map_err(|e| cdp::connect_error(browser, e))?;
    read_cookies(&mut session)
}

/// Mode `dedicated`: start the profile with no window, read, quit.
fn dedicated(browser: BrowserKind, dir: &Path) -> Result<Vec<Cookie>> {
    let name = browser.name();
    check_policies_once(|| cdp::check_policies(browser))?;
    // Session cookies are on disk, but Chromium drops them at startup unless it restores the
    // last session (ProfileImpl::ShouldRestoreOldSessionCookies). With no startup window it
    // restores them without reopening any tab.
    let mut b = cdp::Browser::launch(
        &executable(browser)?,
        dir,
        &["--no-startup-window", "--restore-last-session"],
    )?;
    let read = read_cookies(&mut b.session);
    match read
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<cdp::Stop>())
    {
        Some(cdp::Stop::PolicyBlocked) => {
            return Err(cdp::policy_error(browser, cdp::REMOTE_DEBUGGING));
        }
        Some(cdp::Stop::Closed) => bail!(
            "{name} exited before answering. If the ssoxy {name} window is still open, close it, \
             then try again; ssoxy can only read that profile when nothing else has it open.\n{}",
            b.stderr_tail()
        ),
        Some(cdp::Stop::TimedOut) => bail!(
            "{name} did not answer within {} seconds.\n{}",
            cdp::ANSWER.as_secs(),
            b.stderr_tail()
        ),
        // Only a relay ends a session with a reason; this one talks to the browser directly.
        Some(cdp::Stop::Ended(_)) | None => {}
    }
    b.close();
    read
}

/// The whole cookie jar of the session's default profile, as `Cookie`s. The caller keeps only
/// the target's (`select_cookies`) and drops the rest.
fn read_cookies(session: &mut cdp::Session) -> Result<Vec<Cookie>> {
    // `Network.getCookies` would narrow this to one URL, but the browser target lacks it.
    let result = session.call("Storage.getCookies", json!({}), cdp::ANSWER)?;
    let list = result["cookies"]
        .as_array()
        .context("Storage.getCookies returned no cookie list")?;
    Ok(list.iter().filter_map(map_cookie).collect())
}

/// Maps one CDP `Network.Cookie`. `None` for a cookie no top-level request would carry.
fn map_cookie(c: &Value) -> Option<Cookie> {
    let partition_key = match c.get("partitionKey") {
        None => None,
        // A cookie partitioned under a cross-site frame is never sent to a top-level page.
        Some(pk) if pk["hasCrossSiteAncestor"].as_bool() == Some(true) => return None,
        // The partition is a site (scheme and registrable domain), which every host under it
        // shares. The leading dot makes `select_cookies` match it the same way.
        Some(pk) => {
            let site = Url::parse(pk["topLevelSite"].as_str()?).ok()?;
            Some(format!(".{}", site.host_str()?))
        }
    };
    let session = c["session"].as_bool().unwrap_or(false);
    Some(Cookie {
        name: c["name"].as_str()?.to_owned(),
        value: c["value"].as_str()?.to_owned(),
        domain: c["domain"].as_str()?.to_owned(),
        path: c["path"].as_str().unwrap_or("/").to_owned(),
        secure: c["secure"].as_bool().unwrap_or(false),
        http_only: c["httpOnly"].as_bool().unwrap_or(false),
        expires: if session {
            None
        } else {
            c["expires"].as_f64().map(|e| e as i64)
        },
        partition_key,
    })
}

/// Where ssoxy keeps its own profile of `browser`.
pub fn dedicated_dir(browser: BrowserKind) -> Result<PathBuf> {
    if let Some(d) = std::env::var_os(cdp::USER_DATA_DIR_ENV) {
        return Ok(d.into());
    }
    let base = dirs::data_local_dir().context("no local data directory for this user")?;
    Ok(base.join("ssoxy").join("profiles").join(browser.id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_policy_check_runs_until_it_passes_once() {
        let runs = std::cell::Cell::new(0);
        let failing = || {
            runs.set(runs.get() + 1);
            Err(anyhow::anyhow!("blocked"))
        };
        assert!(check_policies_once(failing).is_err());
        let passing = || {
            runs.set(runs.get() + 1);
            Ok(())
        };
        check_policies_once(passing).unwrap();
        check_policies_once(passing).unwrap();
        assert_eq!(
            runs.get(),
            2,
            "a passed check must not launch a browser again"
        );
    }

    #[test]
    fn maps_cdp_cookies() {
        let c = |extra: Value| {
            let mut v = json!({"name": "n", "value": "v", "domain": ".example.com", "path": "/",
                "expires": 2000000000.5, "secure": true, "httpOnly": true, "session": false});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            map_cookie(&v)
        };
        let base = c(json!({})).unwrap();
        assert_eq!(base.expires, Some(2000000000));
        assert!(base.http_only && base.secure && base.partition_key.is_none());
        assert_eq!(
            c(json!({"session": true, "expires": -1})).unwrap().expires,
            None
        );
        let part = c(
            json!({"partitionKey": {"topLevelSite": "https://example.com",
            "hasCrossSiteAncestor": false}}),
        );
        assert_eq!(part.unwrap().partition_key.as_deref(), Some(".example.com"));
        let cross = c(
            json!({"partitionKey": {"topLevelSite": "https://example.com",
            "hasCrossSiteAncestor": true}}),
        );
        assert!(cross.is_none());
    }

    #[test]
    fn partitioned_cookies_follow_the_top_level_site() {
        let cookie = |site: &str| {
            map_cookie(
                &json!({"name": "p", "value": "v", "domain": "app.example.com",
                "path": "/", "secure": true, "session": true,
                "partitionKey": {"topLevelSite": site, "hasCrossSiteAncestor": false}}),
            )
            .unwrap()
        };
        let target = Url::parse("https://app.example.com/").unwrap();
        let same = select_cookies(&target, vec![cookie("https://example.com")]);
        assert_eq!(same.len(), 1, "same site must be sent");
        let other = select_cookies(&target, vec![cookie("https://other.test")]);
        assert!(
            other.is_empty(),
            "another site's partition must not be sent"
        );
    }
}
