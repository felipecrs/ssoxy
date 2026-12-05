//! ssoxy's own browser profile, which ssoxy-webtools loads pages in and signs in with
//! `ssoxy-webtools login`. What is left of the DevTools method (ADR 0003), which ADR 0025 dropped;
//! it goes with webtools' own profile.
use anyhow::{Context, Result, bail};
use ssoxy_cdp as cdp;
use ssoxy_core::config::BrowserKind;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use url::Url;

// Re-exported so the tests can point ssoxy at a test browser.
pub use ssoxy_cdp::{BROWSER_PATH_ENV, executable};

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
}
