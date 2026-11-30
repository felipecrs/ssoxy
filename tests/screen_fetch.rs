//! Live exercise of the screen method's envelope (ADR 0004). Windows only, and ignored by default:
//! it needs a desktop session and an installed Chrome, which CI cannot supply unattended. Run it
//! with a throwaway profile and a real browser; it never touches your own session.
//!
//!     cargo test --test screen_fetch -- --ignored --nocapture
//!
//! It launches an isolated Chrome profile (no keystrokes injected) on a local fake upstream that
//! plants a cookie and redirects to a text/plain JSON echo, then tries to read the rendered body
//! back from the accessibility tree and check that the cookie was carried.
//!
//! Status: this currently FAILS against Chrome. The window is matched, but UIA exposes only the
//! browser frame, not the page body, so the read returns nothing. It documents the target behavior
//! and will pass once the read step uses IAccessible2 (or keeps the window foreground). See ADR 0004.
#![cfg(windows)]

mod common;

use ssoxy::config::{BrowserKind, ScreenArgs};
use url::Url;

#[test]
#[ignore = "needs a desktop session and an installed Chrome; read step not yet working on Chrome (ADR 0004)"]
fn reads_authenticated_body_from_the_accessibility_tree() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();

    let args = ScreenArgs {
        target: Url::parse(&format!("{}/plant", up.origin())).unwrap(),
        browser: BrowserKind::Chrome,
        timeout: 30,
        launch: true,
        user_data_dir: Some(dir.path().to_path_buf()),
        window: None,
    };

    let body = ssoxy::screen::fetch(&args).expect("should read a JSON body from the browser");
    let v: serde_json::Value = serde_json::from_str(&body).expect("body is valid JSON");
    assert_eq!(
        v["cookie"], "up=1",
        "the browser should have carried the planted cookie on the GET; body was {body}"
    );
}
