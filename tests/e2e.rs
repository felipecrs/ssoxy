//! End-to-end tests: the real `ssoxy` binary wraps the hidden `probe` client, pointed at the local
//! fake upstream in `common`. No browser is involved — the jar is seeded with `--seed-cookie`.
mod common;

use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

/// Run `ssoxy <args>` with an isolated state dir; returns its output. `target` and the trailing
/// child command are supplied by each test.
fn run(args: &[&str]) -> (Output, tempfile::TempDir) {
    let state = tempfile::tempdir().unwrap();
    let out = Command::new(BIN)
        .args(args)
        .env("SSOXY_STATE_DIR", state.path())
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy");
    (out, state)
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Split probe output into its `KEY value` header lines and the body after the blank line.
fn parse(out: &str) -> (Vec<String>, String) {
    match out.split_once("\n\n") {
        Some((head, body)) => (head.lines().map(str::to_owned).collect(), body.to_owned()),
        None => (out.lines().map(str::to_owned).collect(), String::new()),
    }
}

#[test]
fn injects_cookie_and_rewrites_headers() {
    let up = common::start();
    let target = up.origin();
    let (out, _s) = run(&[
        "run",
        &target,
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--seed-cookie",
        "session=abc123",
        "--",
        BIN,
        "probe",
        "--path",
        "/echo",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (head, body) = parse(&stdout(&out));
    assert!(head.iter().any(|l| l == "STATUS 200"), "head: {head:?}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).expect(&body);
    assert!(
        v["cookie"].as_str().unwrap().contains("session=abc123"),
        "cookie: {v}"
    );
    assert_eq!(
        v["origin"], target,
        "Origin must be rewritten to the target"
    );
    assert!(v["referer"].as_str().unwrap().starts_with(&target));
    assert_eq!(v["xrw"], "XMLHttpRequest");
    assert_eq!(
        v["host"],
        format!("127.0.0.1:{}", up.port),
        "Host must be the target"
    );
}

#[test]
fn rewrites_target_url_in_child_args() {
    // The headline capability: the target URL in the child's args is rewritten to the local proxy,
    // so no env-var override is needed.
    let up = common::start();
    let target = up.origin();
    let (out, _s) = run(&[
        "run",
        &target,
        "--no-open",
        "--seed-cookie",
        "session=xyz",
        "--",
        BIN,
        "probe",
        "--url",
        &target,
        "--path",
        "/echo",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (head, body) = parse(&stdout(&out));
    assert!(head.iter().any(|l| l == "STATUS 200"), "head: {head:?}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    assert!(v["cookie"].as_str().unwrap().contains("session=xyz"));
}

#[test]
fn rejects_browser_origin_header() {
    let up = common::start();
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/echo",
        "--send-origin",
    ]);
    let (head, _) = parse(&stdout(&out));
    assert!(
        head.iter().any(|l| l == "STATUS 403"),
        "expected 403, head: {head:?}"
    );
}

#[test]
fn rejects_bad_host_header() {
    let up = common::start();
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/echo",
        "--bad-host",
    ]);
    let (head, _) = parse(&stdout(&out));
    assert!(
        head.iter().any(|l| l == "STATUS 403"),
        "expected 403, head: {head:?}"
    );
}

#[test]
fn checks_and_strips_secret() {
    let up = common::start();
    let target = up.origin();
    // With the right bearer the request is accepted and Authorization is stripped before upstream.
    let (out, _s) = run(&[
        "run",
        &target,
        "--url-env",
        "SSOXY_PROBE_URL",
        "--token-env",
        "SSOXY_TOKEN",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/echo",
        "--bearer-env",
        "SSOXY_TOKEN",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (head, body) = parse(&stdout(&out));
    assert!(head.iter().any(|l| l == "STATUS 200"), "head: {head:?}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(
        v["authorization"], "",
        "the per-run secret must be stripped before forwarding"
    );

    // Without the bearer, the proxy rejects.
    let (out2, _s2) = run(&[
        "run",
        &target,
        "--url-env",
        "SSOXY_PROBE_URL",
        "--token-env",
        "SSOXY_TOKEN",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/echo",
    ]);
    let (head2, _) = parse(&stdout(&out2));
    assert!(
        head2.iter().any(|l| l == "STATUS 403"),
        "expected 403 without token, head: {head2:?}"
    );
}

#[test]
fn rewrites_location_back_to_local() {
    let up = common::start();
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/redirect",
    ]);
    let (head, _) = parse(&stdout(&out));
    assert!(head.iter().any(|l| l == "STATUS 302"), "head: {head:?}");
    let loc = head
        .iter()
        .find(|l| l.starts_with("LOCATION "))
        .expect("location")
        .clone();
    assert!(loc.contains("http://127.0.0.1:"), "loc: {loc}");
    assert!(loc.ends_with("/echo"), "loc: {loc}");
    assert!(
        !loc.contains(&up.port.to_string()),
        "Location still points at upstream: {loc}"
    );
}

#[test]
fn stream_passes_through() {
    let up = common::start();
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/stream",
    ]);
    let (_head, body) = parse(&stdout(&out));
    assert!(
        body.contains("data: 1") && body.contains("data: 3"),
        "body: {body:?}"
    );
}

#[test]
fn strips_set_cookie_from_child() {
    let up = common::start();
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/setcookie",
    ]);
    let (head, _) = parse(&stdout(&out));
    assert!(
        !head.iter().any(|l| l.starts_with("SETCOOKIE")),
        "Set-Cookie leaked to child: {head:?}"
    );
}

#[test]
fn rereads_and_retries_on_expiry() {
    let up = common::start();
    // /flaky is 401 once, then 200. The proxy must re-read cookies and retry once → child sees 200.
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/flaky",
    ]);
    let (head, body) = parse(&stdout(&out));
    assert!(head.iter().any(|l| l == "STATUS 200"), "head: {head:?}");
    assert_eq!(body.trim(), "recovered");
}

#[test]
fn on_expiry_fail_returns_401_and_keeps_child() {
    let up = common::start();
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--on-expiry",
        "fail",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/always401",
        "--exit-code",
        "7",
    ]);
    let (head, _) = parse(&stdout(&out));
    assert!(head.iter().any(|l| l == "STATUS 401"), "head: {head:?}");
    assert_eq!(
        out.status.code(),
        Some(7),
        "child's own exit code should propagate in fail mode"
    );
    assert!(stderr(&out).contains("expired"), "stderr: {}", stderr(&out));
}

#[test]
fn on_expiry_exit_kills_child_and_exits_75() {
    let up = common::start();
    // Child holds after its request so the proxy's exit path wins the race.
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--on-expiry",
        "exit",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/always401",
        "--hold-secs",
        "30",
        "--exit-code",
        "7",
    ]);
    assert_eq!(
        out.status.code(),
        Some(75),
        "exit mode should exit 75 (EX_TEMPFAIL)"
    );
}

#[test]
fn propagates_child_exit_code() {
    let up = common::start();
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--url-env",
        "SSOXY_PROBE_URL",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/echo",
        "--exit-code",
        "42",
    ]);
    assert_eq!(out.status.code(), Some(42));
}

#[cfg(unix)]
#[test]
fn forwards_shutdown_signal_to_child() {
    use std::time::{Duration, Instant};
    let up = common::start();
    let start = Instant::now();
    let mut child = Command::new(BIN)
        .args([
            "run",
            &up.origin(),
            "--url-env",
            "SSOXY_PROBE_URL",
            "--no-open",
            "--seed-cookie",
            "s=1",
            "--",
            BIN,
            "probe",
            "--sleep-secs",
            "30",
        ])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(800));
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let status = child.wait().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(10),
        "ssoxy did not shut down promptly"
    );
    // ssoxy caught SIGTERM, SIGKILLed the sleeping child, and exited 128+SIGKILL.
    assert_eq!(
        status.code(),
        Some(128 + libc::SIGKILL),
        "exit code: {:?}",
        status.code()
    );
}
