//! Where each Chromium browser lives (its executable, user data directory and internal-page
//! scheme), and opening a page in it. In core, because every method that names a browser with
//! `--browser` opens its login page there, including the ones that never talk DevTools.
use crate::config::BrowserKind;
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use url::Url;

/// Hidden override for tests and unusual installs: the browser's executable.
pub const BROWSER_PATH_ENV: &str = "SSOXY_BROWSER_PATH";

/// The browser's executable: `SSOXY_BROWSER_PATH`, else the [`installed`] one.
pub fn executable(browser: BrowserKind) -> Result<PathBuf> {
    if let Some(p) = std::env::var_os(BROWSER_PATH_ENV) {
        return Ok(p.into());
    }
    installed(browser).with_context(|| {
        format!(
            "{} is not installed in a standard location. Install it, or set {BROWSER_PATH_ENV} \
             to its executable.",
            browser.name()
        )
    })
}

/// The executable of a standard install of the browser: the first of its install locations that
/// holds one.
pub fn installed(browser: BrowserKind) -> Option<PathBuf> {
    install_locations(browser).into_iter().find(|p| p.is_file())
}

/// Where a standard install of the browser puts its executable on this platform, in the order to
/// try them.
fn install_locations(browser: BrowserKind) -> Vec<PathBuf> {
    if cfg!(windows) {
        ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|base| PathBuf::from(base).join(windows_exe(browser)))
            .collect()
    } else if cfg!(target_os = "macos") {
        let app = mac_app(browser);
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
        let path = std::env::var_os("PATH").unwrap_or_default();
        std::env::split_paths(&path)
            .flat_map(|d| linux_launchers(browser).iter().map(move |n| d.join(n)))
            .collect()
    }
}

/// The browser's executable on Windows, under Program Files or `%LOCALAPPDATA%`.
pub fn windows_exe(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Chrome => r"Google\Chrome\Application\chrome.exe",
        BrowserKind::Edge => r"Microsoft\Edge\Application\msedge.exe",
        BrowserKind::Brave => r"BraveSoftware\Brave-Browser\Application\brave.exe",
        BrowserKind::Chromium => r"Chromium\Application\chrome.exe",
        BrowserKind::Vivaldi => r"Vivaldi\Application\vivaldi.exe",
    }
}

/// The browser's app bundle name on macOS, as installed in `/Applications`.
pub fn mac_app(browser: BrowserKind) -> &'static str {
    match browser {
        BrowserKind::Chrome => "Google Chrome",
        BrowserKind::Edge => "Microsoft Edge",
        BrowserKind::Brave => "Brave Browser",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}

/// The browser's launchers on `PATH` on Linux. Each is a script that `exec`s the browser, so the
/// PID of a child started through one is the browser's.
pub fn linux_launchers(browser: BrowserKind) -> &'static [&'static str] {
    match browser {
        BrowserKind::Chrome => &["google-chrome", "google-chrome-stable"],
        BrowserKind::Edge => &["microsoft-edge", "microsoft-edge-stable"],
        BrowserKind::Brave => &["brave-browser", "brave-browser-stable", "brave"],
        BrowserKind::Chromium => &["chromium", "chromium-browser"],
        BrowserKind::Vivaldi => &["vivaldi", "vivaldi-stable"],
    }
}

/// The browser's default user data directory, or `None` when this user has no data directory.
pub fn default_user_data_dir(browser: BrowserKind) -> Option<PathBuf> {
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
    Some(base?.join(rel))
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

/// Opens `url` in `browser` rather than the system's default browser: the session ssoxy reads lives
/// in that browser, so logging in anywhere else would not fix it. `profile` is the
/// `--user-data-dir` to open it on, if not the browser's default. A browser that is already
/// running opens a tab in its window. Falls back to the default browser when `browser` is not where
/// ssoxy looks for it or does not start (a stale `SSOXY_BROWSER_PATH`), and says so on stderr when
/// that fails too.
pub fn open(browser: BrowserKind, url: &Url, profile: Option<&Path>) {
    let started = executable(browser).and_then(|exe| {
        let mut cmd = Command::new(exe);
        if let Some(dir) = profile {
            let mut arg = OsString::from("--user-data-dir=");
            arg.push(dir);
            cmd.arg(arg);
        }
        // Silence the browser's stdio: on Linux a hand-off to an already-running Chrome prints
        // "Opening in existing browser session.", which would otherwise land in the wrapped
        // command's stdout, i.e. an MCP server's JSON-RPC channel. open::that nulls it too.
        cmd.arg(url.as_str())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // A process group of its own: a browser this starts is the one the user logs in with,
        // and a host that stops ssoxy by signalling its group must not close it.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        Ok(cmd.spawn()?)
    });
    match started {
        // Reaped on a thread of its own: the launcher exits once it hands the URL to the running
        // browser, or runs as the browser it started until the user quits it.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(_) => {
            if let Err(e) = open::that_detached(url.as_str()) {
                eprintln!("ssoxy: could not open {url} ({e}); open it in your browser yourself");
            }
        }
    }
}
