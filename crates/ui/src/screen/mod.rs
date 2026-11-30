//! The screen method: fetch one authenticated GET through the user's own browser by driving its
//! address bar, and read the response body from the OS accessibility tree. See
//! [ADR 0006](../../../docs/adr/0006-screen-automation.md).
//!
//! This never reads the cookie. It types `view-source:<url>` into the address bar; the browser
//! sends the `HttpOnly` session cookie itself, as it would for any navigation; and the rendered
//! raw body is read back from the accessibility tree (UI Automation `TextPattern`), not from
//! pixels. `HttpOnly` blocks `document.cookie`, not the cookie being sent, which is why this
//! works without ever touching the cookie store.
//!
//! The envelope is narrow and honest: GET only (the address bar cannot POST, set headers or send
//! a body), body only (no status line, no response headers), one request at a time, and slow.
//! The prototype is Windows only and validates JSON bodies, so a bad or partial read is caught by
//! `serde_json` rather than trusted blind. It does not yet work on Chrome: see the read-blocker
//! note in `windows.rs` and ADR 0006.
use anyhow::Result;
use ssoxy_core::config::BrowserKind;
use std::path::PathBuf;
use url::Url;

#[cfg(windows)]
mod windows;

/// How the screen method drives the browser. Shared by [`fetch`] and the Upstream that calls it.
#[derive(Clone, Debug)]
pub struct ScreenOptions {
    /// Browser to use. In launch mode, which browser to start. In attach mode it only names the
    /// browser in messages and matches its window title; attach types into whatever window is
    /// focused, which may not be this browser.
    pub browser: BrowserKind,
    /// Seconds to wait for the page to load and its body to appear in the accessibility tree.
    pub timeout: u64,
    /// Open a browser window on the URL and read it back, instead of typing into the focused one.
    /// For demos and tests, and it injects no keystrokes. With `user_data_dir` the window is a
    /// throwaway profile clear of the real session; without one it opens your normal profile. Either
    /// way the window ssoxy launched is killed after each GET, so without `user_data_dir` this closes
    /// a window of your real browser.
    pub launch: bool,
    /// With `launch`: the (throwaway) profile directory to use.
    pub user_data_dir: Option<PathBuf>,
    /// Substring to match the browser window's title when reading (default: the target host).
    pub window: Option<String>,
}

/// Fetch `target` through the browser and return its validated body. Blocking.
pub fn fetch(target: &Url, opts: &ScreenOptions) -> Result<String> {
    #[cfg(windows)]
    {
        windows::fetch(target, opts)
    }
    #[cfg(not(windows))]
    {
        let _ = (target, opts);
        anyhow::bail!(
            "the screen method is only implemented on Windows in this prototype (see ADR 0006); \
             use one of the other methods on this platform"
        )
    }
}

/// The address-bar form of a target URL. `view-source:` makes the browser render the raw response
/// bytes as text and bypasses Chrome's JSON viewer, so the accessibility tree holds the real body.
pub fn view_source_url(target: &Url) -> String {
    format!("view-source:{}", target.as_str())
}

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
}
