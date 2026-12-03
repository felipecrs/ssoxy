//! End-to-end tests for `ssoxy-devtools` with a real browser on temporary profiles, against the
//! fake upstream from core's test harness. They need Chrome (or another Chromium build in
//! `SSOXY_BROWSER_PATH`) and run only when `SSOXY_REQUIRE_BROWSER` is set (as it is in CI), so a
//! routine `mise run check` never launches a browser on the developer's machine. With Brave the
//! dedicated test fails on purpose: Brave drops session cookies when it starts again.
//!
//! The "Allow remote debugging?" dialog of `--devtools running` cannot be clicked here, so that
//! test starts the browser with `--remote-debugging-port=0` instead of the chrome://inspect
//! toggle. Chromium announces that server in the same `DevToolsActivePort` file and serves the
//! same browser endpoint, minus the dialog, so everything after the click is covered.
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_core::config::BrowserKind;
use ssoxy_core::testkit as common;
use ssoxy_devtools as devtools;
use std::mem::DropGuard;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy-devtools");

/// The real-browser tests run only when asked, so a routine check never spawns a browser.
fn browser() -> Option<PathBuf> {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return None;
    }
    match devtools::executable(BrowserKind::Chrome) {
        Ok(p) => Some(p),
        Err(e) => panic!("{e:#}"),
    }
}

/// `ssoxy-devtools <args>`, using `exe` and the profile in `dir`.
fn ssoxy(exe: &Path, dir: &Path, args: &[&str]) -> Output {
    let state = tempfile::tempdir().unwrap();
    Command::new(BIN)
        .args(args)
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .env("SSOXY_ASK", "never") // nor dialogs
        .env(devtools::BROWSER_PATH_ENV, exe)
        .env("SSOXY_USER_DATA_DIR", dir)
        .env("SSOXY_STATE_DIR", state.path())
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy-devtools")
}

/// `ssoxy-devtools run <up> --devtools <mode>` around the probe, which echoes what reached upstream.
fn run_probe(up: &common::FakeUpstream, exe: &Path, dir: &Path, mode: &str) -> Output {
    let target = up.origin();
    let env = "SSOXY_PROBE_URL={url}".to_owned();
    #[rustfmt::skip]
    let args = [
        "run", &target, "--browser", "chrome", "--devtools", mode, "--env", "SSOXY_TOKEN={token}",
        "--no-open", "--env", &env, "--", BIN, "probe", "--bearer-env", "SSOXY_TOKEN",
    ];
    ssoxy(exe, dir, &args)
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn assert_session_reached_upstream(out: &Output) {
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(out.status.success(), "stderr: {stderr}");
    let body = stdout.split_once("\n\n").map_or("", |(_, b)| b);
    let v: Value = serde_json::from_str(body.trim()).expect(&stdout);
    let cookie = v["cookie"].as_str().unwrap_or_default();
    for want in [
        format!("sid={}", common::SESSION_VALUE),
        format!("keep={}", common::PERSISTENT_VALUE),
    ] {
        assert!(cookie.contains(&want), "missing {want} in {cookie:?}");
    }
    for value in [common::SESSION_VALUE, common::PERSISTENT_VALUE] {
        assert!(
            !stderr.contains(value),
            "a cookie value reached stderr: {stderr}"
        );
    }
}

/// Polls the browser until `/login` has set both cookies. A new profile answers its first
/// `Storage.getCookies` only once its cookie store has loaded, which takes 3 to 5 s on an idle
/// Windows runner and over 10 s beside the suite's other browsers, so each call gets the minute
/// ssoxy itself gives that call (`cdp::ANSWER`).
fn wait_for_login(session: &mut cdp::Session) {
    let t0 = Instant::now();
    let deadline = Instant::now() + cdp::ANSWER;
    loop {
        let t1 = Instant::now();
        let r = session.call("Storage.getCookies", json!({}), cdp::ANSWER);
        cdp::probe::event(
            "getcookies-call",
            t1.elapsed().as_secs_f64(),
            &format!("devtools-dedicated ok={}", r.is_ok()),
        );
        let r = r.unwrap();
        let names: Vec<&str> = r["cookies"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        if names.contains(&"sid") && names.contains(&"keep") {
            cdp::probe::event(
                "login-cookies",
                t0.elapsed().as_secs_f64(),
                "devtools-dedicated",
            );
            return;
        }
        assert!(
            Instant::now() < deadline,
            "login never set cookies: {names:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn dedicated_profile_session_reaches_upstream() {
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();

    // Log in as `ssoxy-devtools login` seeds the profile, then quit normally so the session is
    // saved for restore. Headless: a windowed browser wedges on the Windows CI runner (no usable
    // display), while the cookie write and session save are the same either way.
    let mut b = cdp::Browser::launch(&exe, dir.path(), &["--headless"]).unwrap();
    let login = format!("{}/login", up.origin());
    b.session
        .call(
            "Target.createTarget",
            json!({ "url": login }),
            Duration::from_secs(30),
        )
        .unwrap();
    wait_for_login(&mut b.session);
    b.close();
    drop(b);

    // The session cookie is still sent: ssoxy restarts the profile restoring the last session.
    assert_session_reached_upstream(&run_probe(&up, &exe, dir.path(), "dedicated"));
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn running_browser_session_reaches_upstream() {
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let _browser = DropGuard::new(
        Command::new(&exe)
            .arg(format!("--user-data-dir={}", dir.path().display()))
            .args([
                "--remote-debugging-port=0",
                "--headless",
                "--no-first-run",
                "--no-default-browser-check",
            ])
            .args(cdp::probe::args("port"))
            .arg(format!("{}/login", up.origin()))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
        |mut b| {
            if std::thread::panicking() {
                cdp::probe::diag(b.id(), "test-browser-on-panic");
            }
            let _ = b.kill();
            let _ = b.wait();
        },
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let port_file = dir.path().join("DevToolsActivePort");
    while !port_file.exists() {
        assert!(
            Instant::now() < deadline,
            "the browser never wrote DevToolsActivePort"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // `ssoxy-devtools cookies` lists both once the page has loaded.
    let args = [
        "cookies",
        &up.origin(),
        "--browser",
        "chrome",
        "--devtools",
        "running",
    ];
    let t0 = Instant::now();
    loop {
        let t1 = Instant::now();
        let out = ssoxy(&exe, dir.path(), &args);
        cdp::probe::event(
            "running-cookies-call",
            t1.elapsed().as_secs_f64(),
            &format!(
                "ok={} {}",
                out.status.success(),
                text(&out.stderr).replace('\n', " | ")
            ),
        );
        let names = text(&out.stdout);
        if names.lines().any(|l| l == "sid") && names.lines().any(|l| l == "keep") {
            cdp::probe::event(
                "login-cookies",
                t0.elapsed().as_secs_f64(),
                "devtools-running",
            );
            break;
        }
        assert!(Instant::now() < deadline, "stderr: {}", text(&out.stderr));
        std::thread::sleep(Duration::from_millis(300));
    }
    assert_session_reached_upstream(&run_probe(&up, &exe, dir.path(), "running"));
}

#[test]
fn dedicated_profile_not_logged_in_yet() {
    // Needs no browser: ssoxy checks for its profile before starting anything.
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("none");
    let args = [
        "cookies",
        &up.origin(),
        "--browser",
        "chrome",
        "--devtools",
        "dedicated",
    ];
    let out = ssoxy(Path::new("no-such-browser"), &missing, &args);
    assert!(!out.status.success());
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("ssoxy has no Chrome profile yet"),
        "{stderr}"
    );
    assert!(stderr.contains("ssoxy-devtools login"), "{stderr}");
}

/// Both modes refuse with a message naming `policy`. Needs a browser.
fn assert_policy_refuses(policy: &str) {
    let exe = browser().expect("a browser");
    let dir = tempfile::tempdir().unwrap();
    for mode in ["dedicated", "running"] {
        let args = [
            "cookies",
            "http://127.0.0.1:9/",
            "--browser",
            "chrome",
            "--devtools",
            mode,
        ];
        let out = ssoxy(&exe, dir.path(), &args);
        let stderr = text(&out.stderr);
        assert!(!out.status.success(), "{mode}: {stderr}");
        assert!(
            stderr.contains(&format!("(the {policy} policy)")),
            "{mode}: {stderr}"
        );
    }
}

/// CI's Linux job runs this in a step of its own, with RemoteDebuggingAllowed set to false in
/// Chrome's managed policies (`.github/workflows/ci.yaml`).
#[test]
#[ignore = "needs RemoteDebuggingAllowed set to false"]
fn policy_disallowing_remote_debugging_stops_both_modes() {
    assert_policy_refuses("RemoteDebuggingAllowed");
}

/// CI's Linux job runs this in a step of its own, with DeveloperToolsAvailability set to 2
/// (disallowed) in Chrome's managed policies (`.github/workflows/ci.yaml`).
#[test]
#[ignore = "needs DeveloperToolsAvailability set to 2"]
fn policy_disallowing_devtools_stops_both_modes() {
    assert_policy_refuses("DeveloperToolsAvailability");
}
