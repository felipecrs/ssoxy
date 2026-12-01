//! The on-screen capture: drive a browser window to copy one request as cURL in DevTools, and read
//! the command back. The platform driver lives in a submodule; this module holds the options and
//! the pure decisions the driver makes, so they are unit-tested without a browser.
use anyhow::{Result, bail};
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use url::Url;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(any(windows, target_os = "macos"))]
use clipboard::ClipboardGuard;

#[cfg(any(windows, target_os = "macos"))]
mod clipboard {
    use arboard::Clipboard;
    use std::sync::Once;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Set while a capture may have DevTools' copied command, which holds the session cookies, on
    /// the clipboard.
    static ARMED: AtomicBool = AtomicBool::new(false);

    /// The clipboard for one capture, cleared however the capture ends: by `Drop` on return or
    /// unwind, and by a panic hook on a panic in a release build, which aborts without unwinding
    /// (`panic = "abort"` in the workspace's release profile), so `Drop` would not run. On Windows
    /// `Drop` also deletes what it read from clipboard history.
    pub(crate) struct ClipboardGuard {
        pub(crate) clipboard: Clipboard,
        /// The commands read off the clipboard, which hold the session cookies.
        // macOS offers no way to remove an entry from a clipboard history or manager.
        #[cfg_attr(not(windows), allow(dead_code))]
        copied: Vec<String>,
    }

    impl ClipboardGuard {
        /// Wait until the clipboard holds something other than `sentinel`, the browser's copy, and
        /// return it. `None` at the deadline: the copy did nothing.
        pub(crate) fn wait_for_copy(
            &mut self,
            sentinel: &str,
            deadline: std::time::Instant,
        ) -> Option<String> {
            loop {
                if let Ok(text) = self.clipboard.get_text()
                    && text != sentinel
                    && !text.trim().is_empty()
                {
                    self.copied.push(text.clone());
                    return Some(text);
                }
                if std::time::Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        pub(crate) fn new() -> anyhow::Result<Self> {
            static HOOK: Once = Once::new();
            HOOK.call_once(|| {
                let previous = std::panic::take_hook();
                std::panic::set_hook(Box::new(move |info| {
                    if ARMED.load(Ordering::SeqCst)
                        && let Ok(mut clip) = Clipboard::new()
                    {
                        let _ = clip.clear();
                    }
                    previous(info);
                }));
            });
            let clip =
                Clipboard::new().map_err(|e| anyhow::anyhow!("clipboard unavailable: {e}"))?;
            ARMED.store(true, Ordering::SeqCst);
            Ok(Self {
                clipboard: clip,
                copied: Vec::new(),
            })
        }
    }

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            let _ = self.clipboard.clear();
            ARMED.store(false, Ordering::SeqCst);
            #[cfg(windows)]
            ssoxy_ui::screen::windows::forget_in_history(&self.copied);
        }
    }
}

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
    /// The browser's profile directory: with `launch` the one to start on, otherwise the one the
    /// running browser uses (`None` for the browser's default).
    pub user_data_dir: Option<PathBuf>,
}

/// What one capture found.
pub enum Captured {
    /// The `Cookie` header the browser sent to the capture URL's site.
    Cookies(String),
    /// The browser sent that site no cookies: not logged in.
    NoCookies,
    /// The site sent the browser to another origin, usually its login page: logged out.
    Redirected(url::Origin),
}

/// Capture the `Cookie` header the browser sends to `opts.capture_url`. Blocking.
pub fn capture(opts: &CaptureOptions) -> Result<Captured> {
    #[cfg(windows)]
    {
        windows::capture(opts)
    }
    #[cfg(target_os = "macos")]
    {
        macos::capture(opts)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = opts;
        bail!(
            "the visible-capture method is only implemented on Windows and macOS so far (see ADR \
             0007); use one of the other methods on this platform"
        )
    }
}

/// Open `login_url` where the capture will look for the session: the named browser, on the
/// `--user-data-dir` profile if one is set. Only Windows and macOS have a capture, so elsewhere this
/// never runs.
pub fn open_login(opts: &CaptureOptions, login_url: &Url) {
    #[cfg(windows)]
    windows::open_login(opts, login_url);
    #[cfg(target_os = "macos")]
    macos::open_login(opts, login_url);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = (opts, login_url);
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

/// Whether a space-separated class list holds `class`. Chrome reports a DevTools element's CSS
/// classes as its UI Automation class name (measured: `data-grid no-selection small
/// network-log-grid` for the Network log), so the Windows driver finds DevTools' parts by them.
pub fn has_class(classes: &str, class: &str) -> bool {
    classes.split_whitespace().any(|c| c == class)
}

/// Whether a command-menu entry, by its accessible name, is DevTools' "Show Network" command. The
/// name is the command and its category (measured: "Show Network Panel"); "Show Network conditions
/// Drawer" is listed right below it.
pub fn is_show_network(name: &str) -> bool {
    name.trim() == "Show Network Panel"
}

/// A screen rectangle in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn area(&self) -> i64 {
        i64::from((self.right - self.left).max(0)) * i64::from((self.bottom - self.top).max(0))
    }
}

/// Where DevTools is drawn. Docked DevTools' render widget spans the whole content area and the
/// inspected page is inset over part of it (measured on Chrome 158: DevTools 18,97-1052,734, page
/// 18,97-497,734 with DevTools docked right), so DevTools is the widest strip the page leaves
/// uncovered. Undocked, nothing overlaps and DevTools is its whole widget.
pub fn devtools_area(devtools: Rect, page: Option<Rect>) -> Rect {
    let Some(p) = page.filter(|p| p.left < devtools.right && p.right > devtools.left) else {
        return devtools;
    };
    [
        Rect {
            left: p.right,
            ..devtools
        },
        Rect {
            right: p.left,
            ..devtools
        },
        Rect {
            top: p.bottom,
            ..devtools
        },
        Rect {
            bottom: p.top,
            ..devtools
        },
    ]
    .into_iter()
    .max_by_key(Rect::area)
    .unwrap_or(devtools)
}

/// Where to right-click, top to bottom, to find the first request row in DevTools' Network panel.
/// DevTools content is not on UI Automation, so the rows cannot be located directly; the scan
/// stops at the first point whose context menu has a "Copy" submenu, which only request rows
/// have. It keeps to the left edge, in the Name column, which stays put when a request's details
/// open beside it. Rows are about 21 px tall at 100% scaling, so a 12 px step hits every one.
pub fn scan_points(area: Rect) -> impl Iterator<Item = (i32, i32)> {
    let x = area.left + 40.min((area.right - area.left) / 4);
    (area.top + 30..area.bottom - 20)
        .step_by(12)
        .map(move |y| (x, y))
}

/// The name DevTools' Network log shows in the Name column for a request to `url`: the last path
/// segment with the query, else the last folder with a slash, else the host (`name()` in DevTools'
/// front_end/core/sdk/NetworkRequest.ts). The macOS driver finds the request's row by it.
pub fn request_name(url: &Url) -> String {
    let (folder, last) = url.path().rsplit_once('/').unwrap_or(("", url.path()));
    let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
    if !last.is_empty() || !query.is_empty() {
        format!("{last}{query}")
    } else if let Some(dir) = folder.rsplit('/').next().filter(|d| !d.is_empty()) {
        format!("{dir}/")
    } else {
        url.host_str().unwrap_or_default().to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_request_as_devtools_does() {
        let name = |u: &str| request_name(&Url::parse(u).unwrap());
        assert_eq!(name("http://127.0.0.1:4000/login"), "login");
        assert_eq!(name("https://app.example/a/b?x=1#f"), "b?x=1");
        assert_eq!(name("https://app.example/a/b/"), "b/");
        assert_eq!(name("https://app.example/?x=1"), "?x=1");
        assert_eq!(name("https://app.example/"), "app.example");
    }

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn devtools_area_is_the_strip_the_page_leaves() {
        let dt = rect(18, 97, 1052, 734);
        // Docked right, as measured on Chrome 158.
        assert_eq!(
            devtools_area(dt, Some(rect(18, 97, 497, 734))),
            rect(497, 97, 1052, 734)
        );
        // Docked bottom and left.
        assert_eq!(
            devtools_area(dt, Some(rect(18, 97, 1052, 400))),
            rect(18, 400, 1052, 734)
        );
        assert_eq!(
            devtools_area(dt, Some(rect(600, 97, 1052, 734))),
            rect(18, 97, 600, 734)
        );
        // Undocked: its own window, nothing overlaps.
        assert_eq!(devtools_area(dt, None), dt);
        assert_eq!(devtools_area(dt, Some(rect(2000, 0, 2500, 500))), dt);
    }

    #[test]
    fn scan_walks_down_the_name_column() {
        let points: Vec<_> = scan_points(rect(497, 97, 1052, 734)).collect();
        assert_eq!(points.first(), Some(&(537, 127)));
        assert!(points.iter().all(|&(x, y)| x == 537 && y < 714));
        // The measured first row (y 338 to 358 on screen) is hit.
        assert!(points.iter().any(|&(_, y)| (338..358).contains(&y)));
        // A narrow DevTools still clicks inside it.
        assert_eq!(scan_points(rect(0, 0, 100, 200)).next(), Some((25, 30)));
    }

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
    fn finds_devtools_parts_by_class_and_name() {
        let grid = "data-grid no-selection small network-log-grid data-grid-fits-viewport";
        assert!(has_class(grid, "network-log-grid"));
        assert!(!has_class(grid, "network-log"));
        assert!(has_class("filtered-list-widget-item selected", "selected"));
        assert!(!has_class("filtered-list-widget-item", "selected"));
        assert!(is_show_network("Show Network Panel"));
        assert!(!is_show_network("Show Network conditions Drawer"));
        assert!(!is_show_network("Show Elements Panel"));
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
}
