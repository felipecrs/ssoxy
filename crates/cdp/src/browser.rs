//! Finding a Chromium browser and reaching its running DevTools endpoint. Shared by the methods
//! that talk to the browser over CDP (DevTools cookie reads and the browser-backend relay), so
//! neither carries its own copy of the executable paths, the policy check, or the endpoint file.
use crate::{Browser, ConnectError, Stop};
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use ssoxy_core::config::BrowserKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the user has to answer the browser's "Allow remote debugging?" dialog.
pub const APPROVAL: Duration = Duration::from_secs(120);

/// How long a started browser has to come up and answer (cold starts can be slow).
pub const ANSWER: Duration = Duration::from_secs(60);

/// Hidden overrides for tests and unusual installs.
pub const USER_DATA_DIR_ENV: &str = "SSOXY_USER_DATA_DIR";
pub use ssoxy_core::browser::{BROWSER_PATH_ENV, executable};

pub const REMOTE_DEBUGGING: &str = "RemoteDebuggingAllowed";
pub const DEVTOOLS: &str = "DeveloperToolsAvailability";

/// The running browser's debugging server, from the `DevToolsActivePort` file Chromium writes
/// while it listens (chrome/browser/devtools/remote_debugging_server.cc). The file can outlive
/// the server, so a refused connection means the same as a missing file.
pub fn endpoint(browser: BrowserKind) -> Result<(u16, String)> {
    let dir = user_data_dir(browser)?;
    std::fs::read_to_string(dir.join("DevToolsActivePort"))
        .ok()
        .and_then(|s| parse_active_port(&s))
        .ok_or_else(|| connect_error(browser, ConnectError::NotListening))
}

/// The error for a running-browser connection that never came up.
pub fn connect_error(browser: BrowserKind, e: ConnectError) -> anyhow::Error {
    let name = browser.name();
    match e {
        ConnectError::NotListening => anyhow!(
            "{name} is not accepting DevTools connections: it is not running, or remote debugging \
             is off. In {name}, open {}://inspect/#remote-debugging and allow remote debugging, \
             then try again.",
            scheme(browser)
        ),
        ConnectError::Refused(e) => anyhow!(
            "{name} did not allow the DevTools connection: Deny was clicked, or nobody answered \
             within {} seconds ({e})",
            APPROVAL.as_secs()
        ),
    }
}

/// Fails when an enterprise policy disables remote debugging or DevTools for `browser`.
///
/// A throwaway headless profile shows both. With remote debugging disallowed the browser prints
/// a line and opens no pipe. With DevTools disallowed it still serves the browser endpoint,
/// which can read every cookie, but refuses to attach to a page; ssoxy treats that refusal as
/// the answer, since the policy covers CDP access (DeveloperToolsAvailability.yaml). A
/// DevTools policy set only for a signed-in account's profile is not seen here.
pub fn check_policies(browser: BrowserKind) -> Result<()> {
    let exe = executable(browser)?;
    // A uniquely named, private temp dir removed on drop: two concurrent checks never share a
    // directory, and nothing can pre-create a guessable path under the system temp dir.
    let dir =
        tempfile::TempDir::new().context("creating a temporary profile for the policy check")?;
    let checked = Browser::launch(&exe, dir.path(), &["--headless"]).and_then(|mut b| {
        // The first call also waits out the browser's start.
        let page = b.session.call(
            "Target.createTarget",
            json!({ "url": "about:blank" }),
            ANSWER,
        )?;
        let attach = json!({ "targetId": page["targetId"], "flatten": true });
        // The browser is up by now, and answers an attach at once. After a timeout, dropping
        // `b` kills the browser without waiting for a graceful close.
        let attached = b.session.call("Target.attachToTarget", attach, ATTACH);
        let refused = attach_refused(attached)?;
        b.close();
        Ok(!refused)
    });
    match checked {
        Ok(true) => Ok(()),
        Ok(false) => Err(policy_error(browser, DEVTOOLS)),
        Err(e) if e.downcast_ref() == Some(&Stop::PolicyBlocked) => {
            Err(policy_error(browser, REMOTE_DEBUGGING))
        }
        Err(e) => Err(e.context(format!(
            "checking {} policies in a throwaway profile",
            browser.name()
        ))),
    }
}

/// How long the policy check waits for the attach, once the browser has answered.
const ATTACH: Duration = Duration::from_secs(20);

/// Whether the DevTools policy refused the attach. Only the browser's own error reply counts;
/// a timeout or a closed pipe ([`Stop`]) says nothing about the policy and stays an error.
fn attach_refused(attached: Result<Value>) -> Result<bool> {
    match attached {
        Ok(_) => Ok(false),
        Err(e) if e.downcast_ref::<Stop>().is_some() => Err(e),
        Err(_) => Ok(true),
    }
}

pub fn policy_error(browser: BrowserKind, policy: &str) -> anyhow::Error {
    anyhow!(
        "your organization disallows {} in {} (the {policy} policy), so ssoxy cannot read cookies \
         through DevTools, and does not work around it. See {}://policy.",
        if policy == DEVTOOLS {
            "DevTools"
        } else {
            "remote debugging"
        },
        browser.name(),
        scheme(browser)
    )
}

/// The browser's default user data directory, where its `DevToolsActivePort` file appears.
pub fn user_data_dir(browser: BrowserKind) -> Result<PathBuf> {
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

/// Opens `login_url` in `browser` (see [`ssoxy_core::browser::open`]), on the profile ssoxy talks
/// to: the test override's `--user-data-dir` when it is set, so the tab lands in that browser
/// instance and not the user's everyday one.
pub fn open_login(browser: BrowserKind, login_url: &url::Url) {
    let profile = std::env::var_os(USER_DATA_DIR_ENV);
    ssoxy_core::browser::open(browser, login_url, profile.as_deref().map(Path::new));
}

/// The scheme of the browser's internal pages, as in `edge://inspect`.
pub fn scheme(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Edge => "edge",
        BrowserKind::Brave => "brave",
        BrowserKind::Vivaldi => "vivaldi",
        BrowserKind::Chrome | BrowserKind::Chromium => "chrome",
    }
}

/// Line 1 is the port, line 2 the browser endpoint path (`/devtools/browser/<id>`).
fn parse_active_port(s: &str) -> Option<(u16, String)> {
    let mut lines = s.lines().map(str::trim).filter(|l| !l.is_empty());
    let port = lines.next()?.parse().ok().filter(|p| *p != 0)?;
    let path = lines.next().filter(|p| p.starts_with('/'))?.to_owned();
    Some((port, path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_browser_s_refusal_is_the_devtools_policy() {
        assert!(!attach_refused(Ok(json!({ "sessionId": "1" }))).unwrap());
        let refusal = anyhow!("Target.attachToTarget failed: Not allowed");
        assert!(attach_refused(Err(refusal)).unwrap());
        for stop in [Stop::TimedOut, Stop::Closed] {
            assert!(attach_refused(Err(stop.into())).is_err());
        }
    }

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
}
