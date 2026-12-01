//! Live end-to-end checks for the screen method's clipboard read, driving a real Chrome.
//!
//! These launch Chrome and inject Ctrl+L / Ctrl+A / Ctrl+C, so they steal keyboard focus and need
//! an interactive Windows desktop. They run inside a disposable Windows VM: locally, or on an Ubuntu
//! CI runner with KVM. Either way `cargo xtask e2e` (`mise run e2e`) drives them; it sets `CI` and
//! `SSOXY_UI_BIN`, so a bare `cargo test -p ssoxy-e2e` refuses to run rather than hijack your
//! keyboard. See docs/e2e-tests.md.
use ssoxy_core::testkit as upstream;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;

/// `ssoxy-ui-cookies`, the visible-capture method, drives the same browser the same way, so its
/// cases share this test binary, the harness guard and the lock. It sits in a subfolder so Cargo
/// does not build it as a second test binary.
#[path = "screen/ui_cookies.rs"]
mod ui_cookies;

/// The screen read steals global keyboard focus, so only one read can run at a time. cargo runs
/// tests in parallel by default; this serializes them whatever the invocation.
static SCREEN_LOCK: Mutex<()> = Mutex::new(());

/// Refuse to run outside the e2e harness: these steal focus and need Chrome. `mise run e2e` sets
/// `CI`; a developer running `cargo test -p ssoxy-e2e` by hand gets a clear message, not a hijacked
/// keyboard.
fn require_harness() -> bool {
    if std::env::var_os("CI").is_none() {
        eprintln!(
            "skipping: run the screen e2e with `mise run e2e`, which sets CI and runs it in a VM or \
             on a CI runner. Running it directly would launch Chrome and steal keyboard focus."
        );
        return false;
    }
    true
}

/// Where xtask put the `ssoxy-ui` binary under test.
fn ui_bin() -> PathBuf {
    std::env::var_os("SSOXY_UI_BIN")
        .map(PathBuf::from)
        .expect("SSOXY_UI_BIN is not set; run the e2e via `mise run e2e`")
}

/// Run `ssoxy-ui` against the fake upstream's `path`, reading it back through the probe client.
///
/// `ssoxy-ui run <origin>` serves a loopback proxy; the screen method fetches `<origin>` plus each
/// proxied request's path. The probe is the client: `--env SSOXY_PROBE_URL=<origin>` names the proxy
/// (ssoxy rewrites that origin to the proxy's address when it spawns the probe, and refuses to run if
/// the origin appears nowhere in the command), and `--path` picks which page to GET.
fn read_through_browser(path: &str) -> Output {
    let _guard = SCREEN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let up = upstream::start();
    let origin = up.origin();
    let probe_url = format!("SSOXY_PROBE_URL={origin}");
    let profile = tempfile::tempdir().expect("make a throwaway Chrome profile");
    let bin = ui_bin();
    let bin_str = bin.to_str().expect("ssoxy-ui path is not UTF-8");
    let out = Command::new(&bin)
        .args([
            "run",
            &origin,
            "--browser",
            "chrome",
            "--launch",
            "--user-data-dir",
            profile.path().to_str().expect("profile path is not UTF-8"),
            "--token-env",
            "SSOXY_TOKEN",
            "--no-open",
            "--env",
            &probe_url,
            "--",
            bin_str,
            "probe",
            "--bearer-env",
            "SSOXY_TOKEN",
            "--path",
            path,
        ])
        .env("SSOXY_TOKEN", "e2e-token")
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy-ui");
    eprintln!(
        "--- ssoxy-ui stderr ({path}) ---\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    eprintln!(
        "--- probe stdout ({path}) ---\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    out
}

#[test]
fn reads_the_planted_body() {
    if !require_harness() {
        return;
    }
    let out = read_through_browser("/plant");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 200"),
        "expected a 200 from the screen read:\n{stdout}"
    );
    assert!(
        stdout.contains(upstream::PLANT_BODY),
        "the read body did not contain the planted JSON {:?}:\n{stdout}",
        upstream::PLANT_BODY
    );
}

#[test]
fn reports_logged_out_when_the_page_redirects_away() {
    if !require_harness() {
        return;
    }
    // `/redirect` bounces to `/echo`, a different resource that itself returns valid JSON. The
    // omnibox guard must catch that the browser left the requested page and report a logged-out
    // session (401), never pass `/echo`'s body off as the answer.
    let out = read_through_browser("/redirect");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("STATUS 401"),
        "a redirect away from the requested page should read as logged out (401):\n{stdout}"
    );
    assert!(
        !stdout.contains("\"host\""),
        "the redirected page's JSON must not be returned as the body:\n{stdout}"
    );
}
