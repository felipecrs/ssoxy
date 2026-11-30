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
//! [`DevtoolsSource`]. Cookie values never reach logs, errors or disk.
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::{Cookie, CookieSource, Found, NoCookies, select_cookies};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use url::Url;

/// How long the user has to answer the browser's "Allow remote debugging?" dialog.
const APPROVAL: Duration = Duration::from_secs(120);
/// How long a started browser has to come up and answer (cold starts can be slow).
const ANSWER: Duration = Duration::from_secs(60);

/// Hidden overrides for tests and unusual installs.
const USER_DATA_DIR_ENV: &str = "SSOXY_USER_DATA_DIR";
pub const BROWSER_PATH_ENV: &str = "SSOXY_BROWSER_PATH";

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

    fn open_login(&self, login_url: &Url) {
        match self.mode {
            // Reopen ssoxy's own profile, the one `dedicated` reads from.
            DevtoolsMode::Dedicated => open_dedicated(self.browser, login_url),
            // The running browser already holds the session; the system default opens it.
            DevtoolsMode::Running => {
                let _ = open::that(login_url.as_str());
            }
        }
    }
}

/// The cookies `browser` would send to `target`, read through the DevTools protocol.
pub fn load_for(target: &Url, browser: BrowserKind, mode: DevtoolsMode) -> Result<Found> {
    let name = name(browser);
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
    let name = name(browser);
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

/// Mode `running`: connect to the running browser, wait for the user's approval, read, leave.
fn running(browser: BrowserKind) -> Result<Vec<Cookie>> {
    let name = name(browser);
    let dir = user_data_dir(browser)?;
    check_policies(browser)?;
    // Chromium writes the port and path of its debugging server here while it listens
    // (chrome/browser/devtools/remote_debugging_server.cc). The file can outlive the server.
    let endpoint = std::fs::read_to_string(dir.join("DevToolsActivePort"))
        .ok()
        .and_then(|s| parse_active_port(&s));
    let off = || {
        anyhow!(
            "{name} is not accepting DevTools connections: it is not running, or remote debugging \
             is off. In {name}, open {}://inspect/#remote-debugging and allow remote debugging, \
             then run ssoxy again.",
            scheme(browser)
        )
    };
    let Some((port, path)) = endpoint else {
        return Err(off());
    };
    eprintln!(
        "ssoxy: asking {name} for the cookies. Click Allow in its \"Allow remote debugging?\" dialog."
    );
    let mut session = match cdp::Session::connect(port, &path, APPROVAL) {
        Ok(s) => s,
        Err(cdp::ConnectError::NotListening) => return Err(off()),
        Err(cdp::ConnectError::Refused(e)) => bail!(
            "{name} did not allow the DevTools connection: Deny was clicked, or nobody answered \
             within {} seconds ({e})",
            APPROVAL.as_secs()
        ),
    };
    read_cookies(&mut session)
}

/// Mode `dedicated`: start the profile with no window, read, quit.
fn dedicated(browser: BrowserKind, dir: &Path) -> Result<Vec<Cookie>> {
    let name = name(browser);
    check_policies(browser)?;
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
        Some(cdp::Stop::PolicyBlocked) => return Err(policy_error(browser, REMOTE_DEBUGGING)),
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

/// Line 1 is the port, line 2 the browser endpoint path (`/devtools/browser/<id>`).
fn parse_active_port(s: &str) -> Option<(u16, String)> {
    let mut lines = s.lines().map(str::trim).filter(|l| !l.is_empty());
    let port = lines.next()?.parse().ok().filter(|p| *p != 0)?;
    let path = lines.next().filter(|p| p.starts_with('/'))?.to_owned();
    Some((port, path))
}

const REMOTE_DEBUGGING: &str = "RemoteDebuggingAllowed";
const DEVTOOLS: &str = "DeveloperToolsAvailability";

/// Fails when an enterprise policy disables remote debugging or DevTools for `browser`.
///
/// A throwaway headless profile shows both. With remote debugging disallowed the browser prints
/// a line and opens no pipe. With DevTools disallowed it still serves the browser endpoint,
/// which can read every cookie, but refuses to attach to a page; ssoxy treats that refusal as
/// the answer, since the policy covers CDP access (DeveloperToolsAvailability.yaml). A
/// DevTools policy set only for a signed-in account's profile is not seen here.
fn check_policies(browser: BrowserKind) -> Result<()> {
    let exe = executable(browser)?;
    let dir = std::env::temp_dir().join(format!("ssoxy-policy-check-{}", std::process::id()));
    let checked = cdp::Browser::launch(&exe, &dir, &["--headless"]).and_then(|mut b| {
        let t = Duration::from_secs(20);
        let page = b
            .session
            .call("Target.createTarget", json!({ "url": "about:blank" }), t)?;
        let attach = json!({ "targetId": page["targetId"], "flatten": true });
        let allowed = b.session.call("Target.attachToTarget", attach, t).is_ok();
        b.close();
        Ok(allowed)
    });
    let _ = std::fs::remove_dir_all(&dir);
    match checked {
        Ok(true) => Ok(()),
        Ok(false) => Err(policy_error(browser, DEVTOOLS)),
        Err(e) if e.downcast_ref() == Some(&cdp::Stop::PolicyBlocked) => {
            Err(policy_error(browser, REMOTE_DEBUGGING))
        }
        Err(e) => Err(e.context(format!(
            "checking {} policies in a throwaway profile",
            name(browser)
        ))),
    }
}

fn policy_error(browser: BrowserKind, policy: &str) -> anyhow::Error {
    anyhow!(
        "your organization disallows {} in {} (the {policy} policy), so ssoxy cannot read cookies \
         through DevTools, and does not work around it. See {}://policy.",
        if policy == DEVTOOLS {
            "DevTools"
        } else {
            "remote debugging"
        },
        name(browser),
        scheme(browser)
    )
}

/// Where ssoxy keeps its own profile of `browser`.
pub fn dedicated_dir(browser: BrowserKind) -> Result<PathBuf> {
    if let Some(d) = std::env::var_os(USER_DATA_DIR_ENV) {
        return Ok(d.into());
    }
    let base = dirs::data_local_dir().context("no local data directory for this user")?;
    Ok(base.join("ssoxy").join("profiles").join(flag(browser)))
}

/// The browser's default user data directory, where its `DevToolsActivePort` file appears.
fn user_data_dir(browser: BrowserKind) -> Result<PathBuf> {
    if let Some(d) = std::env::var_os(USER_DATA_DIR_ENV) {
        return Ok(d.into());
    }
    use BrowserKind::*;
    let (base, rel) = if cfg!(windows) {
        let rel = match browser {
            Chrome => r"Google\Chrome\User Data",
            Edge => r"Microsoft\Edge\User Data",
            Brave => r"BraveSoftware\Brave-Browser\User Data",
            Chromium => r"Chromium\User Data",
            Vivaldi => r"Vivaldi\User Data",
        };
        (dirs::data_local_dir(), rel)
    } else if cfg!(target_os = "macos") {
        let rel = match browser {
            Chrome => "Google/Chrome",
            Edge => "Microsoft Edge",
            Brave => "BraveSoftware/Brave-Browser",
            Chromium => "Chromium",
            Vivaldi => "Vivaldi",
        };
        (dirs::data_dir(), rel)
    } else {
        let rel = match browser {
            Chrome => "google-chrome",
            Edge => "microsoft-edge",
            Brave => "BraveSoftware/Brave-Browser",
            Chromium => "chromium",
            Vivaldi => "vivaldi",
        };
        (dirs::config_dir(), rel)
    };
    Ok(base.context("no data directory for this user")?.join(rel))
}

/// The browser's executable: `SSOXY_BROWSER_PATH`, else the standard install locations.
pub fn executable(browser: BrowserKind) -> Result<PathBuf> {
    if let Some(p) = std::env::var_os(BROWSER_PATH_ENV) {
        return Ok(p.into());
    }
    use BrowserKind::*;
    let candidates: Vec<PathBuf> = if cfg!(windows) {
        let rel = match browser {
            Chrome => r"Google\Chrome\Application\chrome.exe",
            Edge => r"Microsoft\Edge\Application\msedge.exe",
            Brave => r"BraveSoftware\Brave-Browser\Application\brave.exe",
            Chromium => r"Chromium\Application\chrome.exe",
            Vivaldi => r"Vivaldi\Application\vivaldi.exe",
        };
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|base| PathBuf::from(base).join(rel))
            .collect()
    } else if cfg!(target_os = "macos") {
        let app = match browser {
            Chrome => "Google Chrome",
            Edge => "Microsoft Edge",
            Brave => "Brave Browser",
            Chromium => "Chromium",
            Vivaldi => "Vivaldi",
        };
        let rel = format!("{app}.app/Contents/MacOS/{app}");
        [
            Some(PathBuf::from("/Applications")),
            dirs::home_dir().map(|h| h.join("Applications")),
        ]
        .into_iter()
        .flatten()
        .map(|base| base.join(&rel))
        .collect()
    } else {
        let names: &[&str] = match browser {
            Chrome => &["google-chrome", "google-chrome-stable"],
            Edge => &["microsoft-edge", "microsoft-edge-stable"],
            Brave => &["brave-browser", "brave"],
            Chromium => &["chromium", "chromium-browser"],
            Vivaldi => &["vivaldi", "vivaldi-stable"],
        };
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .flat_map(|d| names.iter().map(move |n| d.join(n)))
            .collect()
    };
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .with_context(|| {
            format!(
                "{} is not installed in a standard location. Install it, or set {BROWSER_PATH_ENV} \
             to its executable.",
                name(browser)
            )
        })
}

fn name(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Chrome => "Chrome",
        BrowserKind::Edge => "Edge",
        BrowserKind::Brave => "Brave",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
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

/// The scheme of the browser's internal pages, as in `edge://inspect`.
fn scheme(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Edge => "edge",
        BrowserKind::Brave => "brave",
        BrowserKind::Vivaldi => "vivaldi",
        BrowserKind::Chrome | BrowserKind::Chromium => "chrome",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devtools_active_port() {
        let ok = "54321\n/devtools/browser/0b8c-41\n";
        assert_eq!(
            parse_active_port(ok),
            Some((54321, "/devtools/browser/0b8c-41".to_owned()))
        );
        assert_eq!(
            parse_active_port("\r\n9222\r\n/devtools/browser/x\r\n").map(|e| e.0),
            Some(9222)
        );
        assert_eq!(parse_active_port(""), None);
        assert_eq!(parse_active_port("0\n/devtools/browser/x"), None);
        assert_eq!(parse_active_port("9222\n"), None);
        assert_eq!(parse_active_port("x\n/devtools/browser/x"), None);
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
