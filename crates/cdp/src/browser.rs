//! Finding a Chromium browser and checking that policy lets ssoxy drive it over CDP.
use crate::{Browser, Stop};
use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};
use ssoxy_core::browser::scheme;
use ssoxy_core::config::BrowserKind;
use std::time::Duration;

/// How long a started browser has to come up and answer (cold starts can be slow).
pub const ANSWER: Duration = Duration::from_secs(60);

pub use ssoxy_core::browser::{BROWSER_PATH_ENV, executable};

const REMOTE_DEBUGGING: &str = "RemoteDebuggingAllowed";
const DEVTOOLS: &str = "DeveloperToolsAvailability";

/// For every browser ssoxy (or a test) starts in the background, so no updater rewrites the
/// browser's app while it or a later one runs from it. Google Chrome otherwise installs and wakes
/// Google's updater 19 s after it starts (chrome/browser/updater/scheduler.cc), and on a Mac with no
/// updater yet that updater soon rewrites the Chrome app in place while further browsers start from
/// it; Chromium's own browser tests pass the first switch for the same reason
/// (chrome/test/base/in_process_browser_test.cc). Brave on macOS updates with Sparkle instead,
/// which the first switch doesn't stop: it installs an update under the running browser and
/// deletes that version's framework folder (brave/brave-browser#59560), so the next browser
/// started from the app can't load its resources. The second switch turns Sparkle off
/// (`brave::UpdateEnabled` in brave-core's browser/update_util.cc); other browsers ignore it.
pub const UPDATER_OFF: [&str; 2] = ["--disable-updater-scheduler", "--disable-brave-update"];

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
        let allowed = attach_allowed(attached)?;
        b.close();
        Ok(allowed)
    });
    match checked {
        Ok(true) => Ok(()),
        Ok(false) => Err(policy_error(browser, DEVTOOLS)),
        Err(e) if e.downcast_ref() == Some(&Stop::PolicyBlocked) => Err(policy_blocked(browser)),
        Err(e) => Err(e.context(format!(
            "checking {} policies in a throwaway profile",
            browser.name()
        ))),
    }
}

/// How long the policy check waits for the attach, once the browser has answered.
const ATTACH: Duration = Duration::from_secs(20);

/// Whether the DevTools policy allowed the attach. The browser's error reply is its refusal; a
/// timeout or a closed pipe ([`Stop`]) says nothing about the policy and stays an error.
fn attach_allowed(attached: Result<Value>) -> Result<bool> {
    match attached {
        Ok(_) => Ok(true),
        Err(e) if e.is::<Stop>() => Err(e),
        Err(_) => Ok(false),
    }
}

/// The error for a browser that said a policy disallows remote debugging, whether the check or a
/// later start saw it. [`Stop::PolicyBlocked`] stays in its chain, for `downcast_ref`.
pub fn policy_blocked(browser: BrowserKind) -> anyhow::Error {
    anyhow::Error::from(Stop::PolicyBlocked).context(policy_message(browser, REMOTE_DEBUGGING))
}

fn policy_error(browser: BrowserKind, policy: &str) -> anyhow::Error {
    anyhow!(policy_message(browser, policy))
}

fn policy_message(browser: BrowserKind, policy: &str) -> String {
    format!(
        "your organization disallows {} in {} (the {policy} policy), so ssoxy cannot load pages \
         in its own browser, and does not work around it. See {}://policy. If the user agrees, a \
         Chromium-based browser your organization doesn't manage can load the pages instead, with \
         their session copied in: they pass --render, or set `web.render` in ssoxy's config.",
        if policy == DEVTOOLS {
            "DevTools"
        } else {
            "remote debugging"
        },
        browser.name(),
        scheme(browser)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_browser_s_refusal_is_the_devtools_policy() {
        assert!(attach_allowed(Ok(json!({ "sessionId": "1" }))).unwrap());
        let refusal = anyhow!("Target.attachToTarget failed: Not allowed");
        assert!(!attach_allowed(Err(refusal)).unwrap());
        for stop in [Stop::TimedOut, Stop::Closed] {
            assert!(attach_allowed(Err(stop.into())).is_err());
        }
    }

    /// The error of a blocked browser names the policy, and what can be done: load the pages in
    /// another browser (ADR 0068).
    #[test]
    fn the_policy_error_names_the_browser_the_policy_and_the_flag_that_loads_pages_elsewhere() {
        let said = format!("{:#}", policy_blocked(BrowserKind::Chrome));
        assert!(
            said.starts_with("your organization disallows remote debugging in Chrome"),
            "{said}"
        );
        assert!(said.contains("chrome://policy"), "{said}");
        assert!(
            said.contains("--render") && said.contains("web.render"),
            "{said}"
        );
    }
}
