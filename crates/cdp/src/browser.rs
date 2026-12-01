//! Finding a Chromium browser and reaching its running DevTools endpoint. Shared by the methods
//! that talk to the browser over CDP (DevTools cookie reads and the browser-backend relay), so
//! neither carries its own copy of the executable paths, the policy check, or the endpoint file.
use crate::{Browser, ConnectError, Stop};
use anyhow::{Context, Result, anyhow};
use serde_json::json;
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use std::time::Duration;

/// How long the user has to answer the browser's "Allow remote debugging?" dialog.
pub const APPROVAL: Duration = Duration::from_secs(120);

/// Hidden overrides for tests and unusual installs.
pub const USER_DATA_DIR_ENV: &str = "SSOXY_USER_DATA_DIR";
pub const BROWSER_PATH_ENV: &str = "SSOXY_BROWSER_PATH";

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
    let name = name(browser);
    match e {
        ConnectError::NotListening => anyhow!(
            "{name} is not accepting DevTools connections: it is not running, or remote debugging \
             is off. In {name}, open {}://inspect/#remote-debugging and allow remote debugging, \
             then run ssoxy again.",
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
        let t = Duration::from_secs(20);
        let page = b
            .session
            .call("Target.createTarget", json!({ "url": "about:blank" }), t)?;
        let attach = json!({ "targetId": page["targetId"], "flatten": true });
        let allowed = b.session.call("Target.attachToTarget", attach, t).is_ok();
        b.close();
        Ok(allowed)
    });
    match checked {
        Ok(true) => Ok(()),
        Ok(false) => Err(policy_error(browser, DEVTOOLS)),
        Err(e) if e.downcast_ref() == Some(&Stop::PolicyBlocked) => {
            Err(policy_error(browser, REMOTE_DEBUGGING))
        }
        Err(e) => Err(e.context(format!(
            "checking {} policies in a throwaway profile",
            name(browser)
        ))),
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
        name(browser),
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

pub fn name(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Chrome => "Chrome",
        BrowserKind::Edge => "Edge",
        BrowserKind::Brave => "Brave",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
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
