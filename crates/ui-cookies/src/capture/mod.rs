//! The on-screen capture: drive a browser window to copy one request as cURL in DevTools, and read
//! the command back. The platform driver lives in a submodule; this module holds the options and
//! the pure decisions the driver makes, so they are unit-tested without a browser.
use anyhow::{Result, bail};
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use url::Url;

#[cfg(windows)]
mod windows;

/// How the capture drives the browser.
#[derive(Clone, Debug)]
pub struct CaptureOptions {
    pub browser: BrowserKind,
    /// The page whose request is copied. Its `Cookie` header is what gets replayed, so it should be
    /// a page of the target the session cookie is sent to (the target root by default).
    pub capture_url: Url,
    /// Seconds to wait for each step (window, page load, DevTools, the copy).
    pub timeout: u64,
    /// Open a browser window of our own instead of using the running browser (tests and demos).
    pub launch: bool,
    /// With `launch`: the (throwaway) profile directory to use.
    pub user_data_dir: Option<PathBuf>,
}

/// Capture the `Cookie` header the browser sends to `opts.capture_url`. `Ok(None)` means the
/// browser sent no cookies there (not logged in). Blocking.
pub fn capture(opts: &CaptureOptions) -> Result<Option<String>> {
    #[cfg(windows)]
    {
        windows::capture(opts)
    }
    #[cfg(not(windows))]
    {
        let _ = opts;
        bail!(
            "the visible-capture method is only implemented on Windows so far (see ADR 0007); \
             use one of the other methods on this platform"
        )
    }
}

/// The capture URL must be on the target's origin: its cookies are replayed to the target only.
pub fn check_capture_url(target: &Url, capture_url: &Url) -> Result<()> {
    if target.origin() != capture_url.origin() {
        bail!(
            "--capture-url {capture_url} is not on the target's origin {}; the cookies the browser \
             sends there would be replayed to a different site",
            target.origin().ascii_serialization()
        );
    }
    Ok(())
}

pub fn browser_name(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Chrome => "Chrome",
        BrowserKind::Edge => "Edge",
        BrowserKind::Brave => "Brave",
        BrowserKind::Chromium => "Chromium",
        BrowserKind::Vivaldi => "Vivaldi",
    }
}

/// The executable file name of `kind`, used to tell its windows from any other app's before a
/// single key is sent.
pub fn browser_exe_name(kind: BrowserKind) -> &'static str {
    match kind {
        BrowserKind::Chrome | BrowserKind::Chromium => "chrome.exe",
        BrowserKind::Edge => "msedge.exe",
        BrowserKind::Brave => "brave.exe",
        BrowserKind::Vivaldi => "vivaldi.exe",
    }
}

/// Whether the process image at `path` is `kind`'s browser.
pub fn is_browser_process(kind: BrowserKind, path: &str) -> bool {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    file.eq_ignore_ascii_case(browser_exe_name(kind))
}

/// The DevTools context-menu item that copies one request as a bash cURL command. DevTools names it
/// "Copy as cURL (bash)" on Windows (next to a "(cmd)" one) and "Copy as cURL" elsewhere.
pub fn is_copy_as_curl_bash(name: &str) -> bool {
    let name = name.replace('`', "");
    let name = name.trim();
    name.eq_ignore_ascii_case("Copy as cURL (bash)") || name.eq_ignore_ascii_case("Copy as cURL")
}

/// Whether Windows clipboard history is on, from the per-user setting and the machine policy. The
/// copied command carries the session cookies, and history (and its cloud sync) would keep them
/// after ssoxy clears the clipboard, so the capture refuses to run while it is on.
pub fn clipboard_history_on(policy_allow: Option<u32>, user_enabled: Option<u32>) -> bool {
    policy_allow != Some(0) && user_enabled == Some(1)
}

/// A unique marker put on the clipboard before each copy, so a copy that silently did nothing is
/// caught rather than reading whatever was there before.
pub fn clipboard_sentinel() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!(
        "ssoxy-cookie-capture-pending-{nanos}-{}",
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_url_must_share_the_target_origin() {
        let target = Url::parse("https://app.example.org").unwrap();
        assert!(
            check_capture_url(
                &target,
                &Url::parse("https://app.example.org/api/x").unwrap()
            )
            .is_ok()
        );
        assert!(
            check_capture_url(&target, &Url::parse("https://sso.example.org/").unwrap()).is_err()
        );
        assert!(
            check_capture_url(&target, &Url::parse("http://app.example.org/").unwrap()).is_err()
        );
        assert!(
            check_capture_url(
                &target,
                &Url::parse("https://app.example.org:8443/").unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn recognises_only_the_named_browser_process() {
        let chrome = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
        assert!(is_browser_process(BrowserKind::Chrome, chrome));
        assert!(is_browser_process(BrowserKind::Chrome, r"c:\x\CHROME.EXE"));
        assert!(!is_browser_process(BrowserKind::Edge, chrome));
        assert!(!is_browser_process(
            BrowserKind::Chrome,
            r"C:\Windows\System32\WindowsTerminal.exe"
        ));
        assert!(!is_browser_process(
            BrowserKind::Chrome,
            r"C:\tools\notchrome.exe"
        ));
        assert!(is_browser_process(
            BrowserKind::Edge,
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
        ));
    }

    #[test]
    fn matches_the_copy_as_curl_bash_item_only() {
        assert!(is_copy_as_curl_bash("Copy as cURL (bash)"));
        assert!(is_copy_as_curl_bash("Copy as `cURL` (`bash`)"));
        assert!(is_copy_as_curl_bash("Copy as cURL"));
        assert!(!is_copy_as_curl_bash("Copy as cURL (cmd)"));
        assert!(!is_copy_as_curl_bash("Copy all as cURL (bash)"));
        assert!(!is_copy_as_curl_bash("Copy as fetch"));
    }

    #[test]
    fn clipboard_history_decision() {
        assert!(!clipboard_history_on(None, None)); // Windows default: off
        assert!(clipboard_history_on(None, Some(1)));
        assert!(!clipboard_history_on(None, Some(0)));
        assert!(!clipboard_history_on(Some(0), Some(1))); // policy disables it
        assert!(clipboard_history_on(Some(1), Some(1)));
    }

    #[test]
    fn sentinel_is_unique_and_never_parses_as_curl() {
        let (a, b) = (clipboard_sentinel(), clipboard_sentinel());
        assert_ne!(a, b);
        assert!(crate::curl::parse(&a).is_err());
    }
}
