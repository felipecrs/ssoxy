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
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use url::Url;

// Re-exported so the end-to-end tests can point ssoxy at a test browser and read its own path.
pub use ssoxy_cdp::{BROWSER_PATH_ENV, executable};

/// How long a started browser has to come up and answer (cold starts can be slow).
const ANSWER: Duration = Duration::from_secs(60);

/// The least time between two reads. A read in `running` mode asks the user to click Allow, and
/// one in `dedicated` mode starts the browser, while core asks for a new read on every auth
/// failure past its own 3 s cooldown. Without this, a client retrying in a loop would pop the
/// dialog every few seconds, while the user logs in.
const REREAD_AFTER: Duration = Duration::from_secs(60);

/// Which DevTools endpoint to read cookies from.
#[derive(Copy, Clone, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum DevtoolsMode {
    Running,
    Dedicated,
}

/// The DevTools method as a [`CookieSource`]: read the cookies the browser would send, over CDP.
pub struct DevtoolsSource {
    browser: BrowserKind,
    mode: DevtoolsMode,
    /// When the last read ended. The lock also keeps two reads from ever running at once: core
    /// lets a refresh run on detached when its request is cancelled.
    last: Mutex<Option<Instant>>,
}

impl DevtoolsSource {
    pub fn new(browser: BrowserKind, mode: DevtoolsMode) -> Self {
        Self {
            browser,
            mode,
            last: Mutex::new(None),
        }
    }

    /// Runs `read` unless the last one, whatever it found, ended less than [`REREAD_AFTER`] ago.
    fn spaced(&self, read: impl FnOnce() -> Result<Found>) -> Result<Found> {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = *last
            && at.elapsed() < REREAD_AFTER
        {
            // A session read this recently that still fails is logged out, as far as the user can
            // fix it: core's expiry notice says to log in.
            let cost = match self.mode {
                DevtoolsMode::Running => "asking you to allow remote debugging",
                DevtoolsMode::Dedicated => "starting the browser",
            };
            return Err(NoCookies(format!(
                "the session was read {}s ago and still fails; ssoxy waits {}s between reads so it \
                 does not keep {cost}",
                at.elapsed().as_secs(),
                REREAD_AFTER.as_secs()
            ))
            .into());
        }
        let found = read();
        *last = Some(Instant::now());
        found
    }
}

impl CookieSource for DevtoolsSource {
    fn load(&self, target: &Url) -> Result<Found> {
        self.spaced(|| load_for(target, self.browser, self.mode))
    }

    fn open_login(&self, login_url: &Url) {
        match self.mode {
            // Reopen ssoxy's own profile, the one `dedicated` reads from.
            DevtoolsMode::Dedicated => open_dedicated(self.browser, login_url),
            // The running browser holds the session, whichever one is the system default.
            DevtoolsMode::Running => cdp::open_login(self.browser, login_url),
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
            format!("Log in to {target} in {name}, then run ssoxy again."),
        ),
        DevtoolsMode::Dedicated => {
            let dir = dedicated_dir(browser)?;
            let again = format!(
                "Log in to {target} in the window that opens (or with `ssoxy-devtools login \
                 {target} --browser {}`), close the window, then run ssoxy again.",
                flag(browser)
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
    let name = browser.name();
    let dir = dedicated_dir(browser)?;
    let mut cmd = login_command(browser, &dir, url)?;
    eprintln!(
        "ssoxy: opening {url} in the ssoxy {name} profile ({}). Log in, then close the window.",
        dir.display()
    );
    let status = cmd.status().with_context(|| format!("starting {name}"))?;
    if !status.success() {
        bail!("{name} exited with {status}");
    }
    eprintln!(
        "ssoxy: done. Pass `--browser {} --devtools dedicated` to `ssoxy-devtools run` to use this session.",
        flag(browser)
    );
    Ok(0)
}

/// Opens `url` in the dedicated profile without waiting, for when the session has expired.
pub fn open_dedicated(browser: BrowserKind, url: &Url) {
    let Ok(dir) = dedicated_dir(browser) else {
        return;
    };
    if let Ok(mut cmd) = login_command(browser, &dir, url) {
        let _ = cmd.spawn();
    }
}

/// A plain browser window on the dedicated profile: no DevTools switch, so the site sees an
/// ordinary browser (`--remote-debugging-pipe` would set `navigator.webdriver`).
fn login_command(browser: BrowserKind, dir: &Path, url: &Url) -> Result<Command> {
    let mut cmd = Command::new(executable(browser)?);
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    cmd.arg(format!("--user-data-dir={}", dir.display()))
        .args(["--no-first-run", "--no-default-browser-check"])
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

/// Runs `check` (the policy check) until it first passes, then never again in this process, which
/// reads one browser. It starts a headless browser, which every re-read would otherwise pay again,
/// and a policy that turns DevTools off mid-run fails the read itself anyway.
fn check_policies_once(check: impl FnOnce() -> Result<()>) -> Result<()> {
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
            "{name} exited before answering. If the ssoxy {name} window is still open, close it \
             and run ssoxy again; ssoxy can only start that profile when nothing else has it \
             open.\n{}",
            b.stderr_tail()
        ),
        Some(cdp::Stop::TimedOut) => bail!(
            "{name} did not answer within {} seconds.\n{}",
            ANSWER.as_secs(),
            b.stderr_tail()
        ),
        None => {}
    }
    b.close();
    read
}

/// The whole cookie jar of the session's default profile, as `Cookie`s. The caller keeps only
/// the target's (`select_cookies`) and drops the rest.
fn read_cookies(session: &mut cdp::Session) -> Result<Vec<Cookie>> {
    // `Network.getCookies` would narrow this to one URL, but the browser target lacks it.
    let result = session.call("Storage.getCookies", json!({}), ANSWER)?;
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
    Ok(base.join("ssoxy").join("profiles").join(flag(browser)))
}

/// The value of `--browser` for `browser`.
fn flag(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Chrome => "chrome",
        BrowserKind::Edge => "edge",
        BrowserKind::Brave => "brave",
        BrowserKind::Chromium => "chromium",
        BrowserKind::Vivaldi => "vivaldi",
    }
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
    fn reads_are_a_minute_apart_whatever_they_found() {
        let source = DevtoolsSource::new(BrowserKind::Chrome, DevtoolsMode::Running);
        let reads = std::cell::Cell::new(0);
        let read = |ok: bool| {
            reads.set(reads.get() + 1);
            match ok {
                true => Ok(Found {
                    profile: "Default".into(),
                    cookies: vec![],
                }),
                false => Err(anyhow::anyhow!("the user did not click Allow")),
            }
        };
        assert!(source.spaced(|| read(false)).is_err());
        let Err(soon) = source.spaced(|| read(true)) else {
            panic!("a read within a minute of the last one ran")
        };
        assert!(soon.is::<NoCookies>(), "{soon}");
        assert_eq!(reads.get(), 1, "a failed read must not be retried at once");

        *source.last.lock().unwrap() = Instant::now().checked_sub(REREAD_AFTER);
        assert!(source.spaced(|| read(true)).is_ok());
        assert_eq!(reads.get(), 2);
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
