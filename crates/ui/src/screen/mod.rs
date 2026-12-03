//! The screen method: fetch one authenticated GET through the user's own browser by driving its
//! address bar, and read the response body back. See
//! [ADR 0006](../../../../docs/adr/0006-screen-automation.md), and for Linux
//! [ADR 0009](../../../../docs/adr/0009-wayland-screen-methods.md).
//!
//! This never reads the cookie. It types `view-source:<url>` into the address bar; the browser
//! sends the `HttpOnly` session cookie itself, as it would for any navigation; and the raw body is
//! read back, not from pixels: on Windows and macOS it is copied with the browser's own select-all
//! and copy (Ctrl+A/Ctrl+C, Cmd on macOS) and read off the clipboard, and on Linux the page's text
//! is read over AT-SPI.
//! `HttpOnly` blocks `document.cookie`, not the cookie being sent, which is why this works without
//! ever touching the cookie store. Chrome does not expose the page body to UI Automation, but the
//! browser window's title carries the page's URL, so the title is read (the window's caption on
//! Windows, the Accessibility API on macOS, AT-SPI on Linux) to confirm the page and settle the
//! load.
//!
//! The envelope is narrow and honest: GET only (the address bar cannot POST, set headers or send
//! a body), body only (no status line, no response headers), one request at a time, slow, and it
//! steals keyboard focus while it runs. The prototype runs on Windows, macOS and Linux (Wayland)
//! and validates JSON bodies, so a bad or partial read is caught by `serde_json` rather than
//! trusted blind.
use anyhow::Result;
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use url::Url;

/// Stops a takeover when the user types or clicks. Public because `ssoxy-capture` drives the
/// browser the same way.
pub mod hands;
/// The Linux driver, for Wayland desktops: the RemoteDesktop portal types, AT-SPI reads.
#[cfg(target_os = "linux")]
pub mod linux;
/// The macOS driver. [`macos::browser_pids`] and [`macos::launch`] are public because
/// `ssoxy-capture` finds and launches the browser the same way.
#[cfg(target_os = "macos")]
pub mod macos;
/// The Windows driver. Its launch, focus and address-bar helpers are public because
/// `ssoxy-capture` drives the browser the same way.
#[cfg(windows)]
pub mod windows;

/// How the screen method drives the browser. Shared by [`fetch`] and the Upstream that calls it.
#[derive(Clone, Debug)]
pub struct ScreenOptions {
    /// Browser to use. In launch mode, which browser to start. In attach mode it names the browser
    /// in messages, and on Windows attach types into whatever window is focused, which may not be
    /// this browser. Attach mode's contract is that the caller has focused the browser window and
    /// keeps it focused for the whole read: ssoxy neither owns nor re-asserts focus there, and stops
    /// if focus moves. On Windows it checks before each keystroke burst that the window focused at
    /// the start is still in the foreground, but cannot tell whether that window is the browser. On
    /// macOS it checks that this browser is the frontmost app and, except for Vivaldi, that `Cmd+L`
    /// focused its address bar, so it refuses a terminal or a DevTools window where `Cmd+L` reaches
    /// no address bar. On Linux it checks over AT-SPI, before each burst, that this browser's
    /// window is the active one.
    pub browser: BrowserKind,
    /// Seconds to wait for the page to load and its body to be read back.
    pub timeout: u64,
    /// Open a browser window and drive that, instead of typing into whatever window the user focused
    /// (attach mode). For demos and tests. With `user_data_dir` the window is a throwaway profile
    /// clear of the real session; without one it opens your normal profile. Either way the window
    /// ssoxy launched is killed after each GET, so without `user_data_dir` this closes a window of
    /// your real browser. Without `user_data_dir`, launch also fails when that browser is already
    /// running: the new process hands the URL to the existing instance and exits, so the window has a
    /// different PID and focusing it times out (it fails safe, but launch is unusable then).
    pub launch: bool,
    /// With `launch`: the (throwaway) profile directory to use.
    pub user_data_dir: Option<PathBuf>,
}

/// The outcome of one screen fetch.
pub enum Fetched {
    /// The response body, read intact (validated as JSON).
    Body(String),
    /// The site answered with a login page, or the browser ended up on another host: the session
    /// is logged out. The Upstream turns this into the proxy's expiry path, never a body.
    LoggedOut,
}

/// Fetch `target` through the browser and return its validated body. Blocking.
pub fn fetch(target: &Url, opts: &ScreenOptions) -> Result<Fetched> {
    #[cfg(windows)]
    {
        windows::fetch(target, opts)
    }
    #[cfg(target_os = "macos")]
    {
        macos::fetch(target, opts)
    }
    #[cfg(target_os = "linux")]
    {
        linux::fetch(target, opts)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (target, opts);
        anyhow::bail!(
            "the screen method is only implemented on Windows, macOS and Linux (see ADR 0006); \
             use one of the other methods on this platform"
        )
    }
}

/// The address-bar form of a target URL. `view-source:` makes the browser render the raw response
/// bytes as text and bypasses Chrome's JSON viewer, so select-all copies the real body.
pub fn view_source_url(target: &Url) -> String {
    format!("view-source:{}", target.as_str())
}

/// Where attach mode moves a tab that shows a view-source page before a read, so that page's title
/// cannot pass for the new one. Not `about:blank`: Chrome selects the address bar of a blank page on
/// its own once the page loads, and in the Windows VM that ate the start of the next URL typed
/// there, which then went to the search engine.
pub const LEAVE_URL: &str = "data:text/plain,ssoxy";

/// What one reading of the on-screen body tells us.
#[derive(Debug, PartialEq, Eq)]
pub enum Reading {
    /// Parsed as JSON: the body is complete and was read intact.
    Json(String),
    /// Not valid JSON: still loading, a login page came back, or the body is not JSON.
    NotJson,
}

/// Integrity check. A session cookie carries no checksum, and neither does an accessibility read,
/// so the only way to know the body arrived intact is to parse it. The prototype expects JSON (the
/// MCP API case), so a partial or decorated read fails to parse and is rejected rather than sent on.
pub fn classify(body: &str) -> Reading {
    let trimmed = body.trim();
    if !trimmed.is_empty() && serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
        Reading::Json(trimmed.to_owned())
    } else {
        Reading::NotJson
    }
}

/// Whether the body looks like an HTML page rather than an API response, which is how a logged-out
/// session shows up here: the site answers the GET with its login page. The proxy infers expiry the
/// same way, so the screen method reports it rather than passing an HTML login page off as data.
pub fn looks_like_login(body: &str) -> bool {
    let head = body.trim_start().to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html") || head.contains("<html")
}

/// One read of the body reduced to a decision, with no browser involved so it can be tested
/// directly.
#[derive(Debug, PartialEq, Eq)]
pub enum Read {
    /// Valid JSON: the body arrived intact.
    Body(String),
    /// An HTML page where JSON was expected: the session is logged out.
    LoggedOut,
    /// Empty, truncated or otherwise not JSON: the read did not complete and is not trusted.
    Incomplete,
}

/// Interpret the text read from a `view-source:` page (copied, or over AT-SPI on Linux). JSON is
/// the integrity check (a session read carries no checksum); an HTML page is how a logged-out
/// session shows up (the site answered the GET with its login page); anything else is an incomplete
/// read.
pub fn interpret(copied: &str) -> Read {
    match classify(copied) {
        Reading::Json(body) => Read::Body(body),
        Reading::NotJson if looks_like_login(copied) => Read::LoggedOut,
        Reading::NotJson => Read::Incomplete,
    }
}

/// The inner URL of a `view-source:` omnibox value, or `None` when the omnibox is not showing a
/// view-source page (a plain URL means the view-source navigation did not take, or it redirected).
fn inner_url(omnibox: &str) -> Option<&str> {
    omnibox.trim().strip_prefix("view-source:")
}

/// Whether the shown `view-source:` page is the one requested for `target` (same scheme, host, port,
/// path and query, normalized). The read is trusted only when this holds, so a plain page, a stale
/// previous page or a login redirect to another host is caught before the body is read, not after.
///
/// The window title usually shows the page with its scheme stripped (`view-source:host/path`), but
/// keeps `https://`; when the scheme is absent, the target's is assumed.
fn omnibox_shows(target: &Url, omnibox: &str) -> bool {
    let Some(inner) = inner_url(omnibox) else {
        return false;
    };
    let candidate = if inner.contains("://") {
        inner.to_owned()
    } else {
        format!("{}://{}", target.scheme(), inner)
    };
    Url::parse(&candidate).is_ok_and(|shown| same_resource(target, &shown))
}

/// Whether a browser window title shows the `view-source:` page requested for `target`: `None` when
/// the title is not a view-source page (the navigation has not landed yet), `Some(false)` when it
/// shows another one (a redirect, a login page), `Some(true)` when it shows this one.
///
/// Chrome's window title, as the Windows caption, the macOS Accessibility API and AT-SPI report it,
/// is the
/// tab title, then ` - Google Chrome`, then ` - <profile>` for a named profile. A view-source tab's
/// title is its URL, which can itself hold ` - ` because Chrome shows `%20` as a space. So rather than guess how many suffixes follow, try each cut at a ` - ` from the right.
/// The cost: a page whose URL is the target's plus ` - <more>` also matches, which takes a redirect
/// to exactly such a URL; the JSON check still applies to whatever is read.
pub fn title_shows(target: &Url, title: &str) -> Option<bool> {
    let mut page = title.trim();
    if !page.starts_with("view-source:") {
        return None;
    }
    while !omnibox_shows(target, page) {
        match page.rsplit_once(" - ") {
            Some((head, _)) => page = head,
            None => return Some(false),
        }
    }
    Some(true)
}

fn same_resource(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
        && a.path().trim_end_matches('/') == b.path().trim_end_matches('/')
        && a.query() == b.query()
}

/// A unique marker to place on the clipboard before the copy. If the browser's copy silently does
/// nothing, the marker is still there afterward, so a failed copy is caught instead of returning
/// whatever was on the clipboard before (which could be a previous request's body).
pub fn clipboard_sentinel() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("ssoxy-view-source-pending-{nanos}-{seq}")
}

/// Put a fresh [`clipboard_sentinel`] on the clipboard and return it. It is marked the way
/// password managers mark their copies, so it never shows up in clipboard history or a clipboard
/// manager: on Windows with `ExcludeClipboardContentFromMonitorProcessing`, which keeps it out of
/// clipboard history and the cloud clipboard (Microsoft's "Clipboard Formats"; `arboard` advises
/// against adding the two narrower formats next to it), on macOS with
/// `org.nspasteboard.ConcealedType`. Only ssoxy's own writes can carry these marks; the browser's
/// copy that replaces the sentinel carries none.
#[cfg(any(windows, target_os = "macos"))]
pub fn arm_sentinel(clip: &mut arboard::Clipboard) -> Result<String> {
    use anyhow::Context;
    let sentinel = clipboard_sentinel();
    let set = clip.set();
    #[cfg(windows)]
    let set = {
        use arboard::SetExtWindows;
        set.exclude_from_monitoring()
    };
    #[cfg(target_os = "macos")]
    let set = {
        use arboard::SetExtApple;
        set.exclude_from_history()
    };
    set.text(sentinel.as_str())
        .context("could not arm the clipboard sentinel")?;
    Ok(sentinel)
}

/// Wait until the clipboard holds something other than `sentinel`, the browser's copy, and return
/// it, or `None` at the deadline: the copy did nothing.
#[cfg(any(windows, target_os = "macos"))]
pub fn wait_for_copy(
    clip: &mut arboard::Clipboard,
    sentinel: &str,
    deadline: std::time::Instant,
) -> Option<String> {
    loop {
        if let Ok(text) = clip.get_text()
            && text != sentinel
            && !text.trim().is_empty()
        {
            return Some(text);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Whether Windows uploads every copy to the cloud clipboard: sync across devices is on (WinRT's
/// `Clipboard.IsRoamingEnabled`) and set to sync automatically (`CloudClipboardAutomaticUpload` in
/// `HKCU\Software\Microsoft\Clipboard`, 1 when Settings says "Automatically sync text that I
/// copy", 0 for "Manually sync"). A missing value counts as automatic.
pub fn uploads_every_copy(roaming: bool, automatic_upload: Option<u32>) -> bool {
    roaming && automatic_upload != Some(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_source_prefixes_the_url() {
        let u = Url::parse("https://app.example.org/api/json?x=1").unwrap();
        assert_eq!(
            view_source_url(&u),
            "view-source:https://app.example.org/api/json?x=1"
        );
    }

    #[test]
    fn classify_accepts_only_valid_json() {
        assert_eq!(
            classify("  {\"user\":\"ada\"}  "),
            Reading::Json("{\"user\":\"ada\"}".to_owned())
        );
        assert_eq!(classify("[1, 2, 3]"), Reading::Json("[1, 2, 3]".to_owned()));
        // Empty, mid-load, decorated or truncated reads are not trusted.
        assert_eq!(classify(""), Reading::NotJson);
        assert_eq!(classify("   "), Reading::NotJson);
        assert_eq!(classify("{\"user\":\"ada\""), Reading::NotJson); // truncated
        assert_eq!(classify("1 {\"user\":\"ada\"}"), Reading::NotJson); // line-number noise
        assert_eq!(classify("<!DOCTYPE html><html>login"), Reading::NotJson);
    }

    #[test]
    fn login_page_is_recognised() {
        assert!(looks_like_login("<!DOCTYPE html>\n<html lang=\"en\">"));
        assert!(looks_like_login("  <html><body>Sign in</body></html>"));
        assert!(!looks_like_login("{\"user\":\"ada\"}"));
        assert!(!looks_like_login("plain text, not html"));
    }

    #[test]
    fn interpret_maps_a_read_to_a_decision() {
        assert_eq!(
            interpret("  {\"ok\":true}  "),
            Read::Body("{\"ok\":true}".to_owned())
        );
        assert_eq!(interpret("<!DOCTYPE html><html>sign in"), Read::LoggedOut);
        assert_eq!(interpret("{\"ok\":tr"), Read::Incomplete); // truncated copy
        assert_eq!(interpret(""), Read::Incomplete); // empty clipboard
    }

    #[test]
    fn omnibox_must_show_the_requested_view_source_page() {
        let target = Url::parse("http://127.0.0.1:54321/echo?x=1").unwrap();
        // Exactly the page requested, with the view-source prefix the omnibox shows.
        assert!(omnibox_shows(
            &target,
            "view-source:http://127.0.0.1:54321/echo?x=1"
        ));
        // Trailing whitespace and a redundant trailing slash on the path still match.
        assert!(omnibox_shows(
            &Url::parse("https://app.example.com/").unwrap(),
            " view-source:https://app.example.com "
        ));
        // A login redirect to another host does not match: treated as logged out, not a body.
        assert!(!omnibox_shows(
            &target,
            "view-source:https://sso.example.com/login"
        ));
        // A different path (a stale previous page) does not match.
        assert!(!omnibox_shows(
            &target,
            "view-source:http://127.0.0.1:54321/other"
        ));
        // A plain (non view-source) page does not match, so a half-finished navigation is rejected.
        assert!(!omnibox_shows(&target, "http://127.0.0.1:54321/echo?x=1"));
        // The window-title form drops the scheme; the requested page still matches, and a different
        // path or host in that form is still rejected.
        assert!(omnibox_shows(
            &target,
            "view-source:127.0.0.1:54321/echo?x=1"
        ));
        assert!(!omnibox_shows(&target, "view-source:127.0.0.1:54321/other"));
        assert!(!omnibox_shows(&target, "view-source:sso.example.com/login"));
    }

    #[test]
    fn window_title_must_show_the_requested_view_source_page() {
        let target = Url::parse("http://127.0.0.1:49695/plant").unwrap();
        // The titles Chrome's window had in the e2e runs, on Windows and on macOS: the tab title
        // plus the browser name.
        let shown = "view-source:127.0.0.1:49695/plant - Google Chrome";
        assert_eq!(title_shows(&target, shown), Some(true));
        // A named profile adds one more suffix.
        let profile = "view-source:127.0.0.1:49695/plant - Google Chrome - Work";
        assert_eq!(title_shows(&target, profile), Some(true));
        // `%20` shows as a space, so the URL itself can hold ` - `; the cut still finds it.
        let spaced = Url::parse("http://127.0.0.1:1/q?x=a%20-%20b").unwrap();
        let title = "view-source:127.0.0.1:1/q?x=a - b - Google Chrome";
        assert_eq!(title_shows(&spaced, title), Some(true));
        // The redirect case: another view-source page is a definite no, so it reads as logged out.
        let echo = "view-source:127.0.0.1:49695/echo - Google Chrome";
        assert_eq!(title_shows(&target, echo), Some(false));
        let login = "view-source:https://sso.example.com/login - Google Chrome";
        assert_eq!(title_shows(&target, login), Some(false));
        // Before the navigation lands, or on a plain page, the title is not a view-source page.
        assert_eq!(title_shows(&target, "about:blank - Google Chrome"), None);
        assert_eq!(title_shows(&target, "Untitled - Google Chrome"), None);
        assert_eq!(title_shows(&target, "Sign in - Google Chrome"), None);
    }

    #[test]
    fn cloud_upload_decision() {
        assert!(!uploads_every_copy(false, Some(1))); // sync off
        assert!(uploads_every_copy(true, Some(1))); // "Automatically sync text that I copy"
        assert!(!uploads_every_copy(true, Some(0))); // "Manually sync text that I copy"
        assert!(uploads_every_copy(true, None));
    }

    #[test]
    fn sentinel_is_unique_and_never_looks_like_a_body() {
        let a = clipboard_sentinel();
        let b = clipboard_sentinel();
        assert_ne!(a, b);
        assert_eq!(interpret(&a), Read::Incomplete);
        assert!(!omnibox_shows(
            &Url::parse("http://127.0.0.1:1/x").unwrap(),
            &a
        ));
    }
}
