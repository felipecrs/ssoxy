//! End-to-end tests: the real `ssoxy` binary wraps the hidden `probe` client, pointed at the local
//! fake upstream in `common`. No browser is involved: the jar is seeded with `--seed-cookie`.
mod common;

use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

/// Run `ssoxy <args>` with an isolated state dir.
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

/// `ssoxy run <up> --env SSOXY_PROBE_URL=<up> --no-open --seed-cookie s=1 <extra> -- ssoxy probe <probe>`
fn run_probe(up: &common::Upstream, extra: &[&str], probe: &[&str]) -> (Output, tempfile::TempDir) {
    let target = up.origin();
    let env = format!("SSOXY_PROBE_URL={target}");
    let mut args = vec![
        "run",
        &target,
        "--env",
        &env,
        "--no-open",
        "--seed-cookie",
        "s=1",
    ];
    args.extend_from_slice(extra);
    args.extend_from_slice(&["--", BIN, "probe"]);
    args.extend_from_slice(probe);
    run(&args)
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Split probe output into its `KEY value` header lines and the body after the blank line.
fn parse(o: &Output) -> (Vec<String>, String) {
    let out = stdout(o);
    match out.split_once("\n\n") {
        Some((head, body)) => (head.lines().map(str::to_owned).collect(), body.to_owned()),
        None => (out.lines().map(str::to_owned).collect(), String::new()),
    }
}

fn has(head: &[String], line: &str) -> bool {
    head.iter().any(|l| l == line)
}

#[test]
fn injects_cookie_and_rewrites_headers() {
    let up = common::start();
    let (out, _s) = run_probe(
        &up,
        &["--seed-cookie", "session=abc123"],
        &["--path", "/echo"],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (head, body) = parse(&out);
    assert!(has(&head, "STATUS 200"), "head: {head:?}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).expect(&body);
    assert!(
        v["cookie"].as_str().unwrap().contains("session=abc123"),
        "cookie: {v}"
    );
    assert_eq!(
        v["origin"],
        up.origin(),
        "Origin must be rewritten to the target"
    );
    assert!(v["referer"].as_str().unwrap().starts_with(&up.origin()));
    assert_eq!(v["xrw"], "XMLHttpRequest");
    assert_eq!(
        v["host"],
        format!("127.0.0.1:{}", up.port),
        "Host must be the target"
    );
}

#[test]
fn rewrites_target_url_in_child_args() {
    // No --env: the target URL in the child's own arguments is what points it at the proxy.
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
    let (head, body) = parse(&out);
    assert!(has(&head, "STATUS 200"), "head: {head:?}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    assert!(v["cookie"].as_str().unwrap().contains("session=xyz"));
}

#[test]
fn fails_early_when_target_is_not_in_the_command() {
    let up = common::start();
    let (out, _s) = run(&[
        "run",
        &up.origin(),
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--",
        BIN,
        "probe",
        "--path",
        "/echo",
    ]);
    assert_eq!(out.status.code(), Some(70), "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("does not appear"),
        "stderr: {}",
        stderr(&out)
    );
    assert!(
        stdout(&out).is_empty(),
        "the child must not have run: {}",
        stdout(&out)
    );
}

#[test]
fn rejects_browser_origin_header() {
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/echo", "--send-origin"]);
    assert!(
        has(&parse(&out).0, "STATUS 403"),
        "stdout: {}",
        stdout(&out)
    );
}

#[test]
fn rejects_bad_host_header() {
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/echo", "--bad-host"]);
    assert!(
        has(&parse(&out).0, "STATUS 403"),
        "stdout: {}",
        stdout(&out)
    );
}

#[test]
fn checks_and_strips_secret() {
    let up = common::start();
    // With the right bearer the request goes through, and Authorization is stripped before upstream.
    let (out, _s) = run_probe(
        &up,
        &["--token-env", "SSOXY_TOKEN"],
        &["--path", "/echo", "--bearer-env", "SSOXY_TOKEN"],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (head, body) = parse(&out);
    assert!(has(&head, "STATUS 200"), "head: {head:?}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(
        v["authorization"], "",
        "the per-run secret must not reach upstream"
    );

    // Without the bearer, the proxy rejects the request.
    let (out, _s) = run_probe(&up, &["--token-env", "SSOXY_TOKEN"], &["--path", "/echo"]);
    assert!(
        has(&parse(&out).0, "STATUS 403"),
        "stdout: {}",
        stdout(&out)
    );
}

#[test]
fn rewrites_location_back_to_local() {
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/redirect"]);
    let (head, _) = parse(&out);
    assert!(has(&head, "STATUS 302"), "head: {head:?}");
    let loc = head
        .iter()
        .find(|l| l.starts_with("LOCATION "))
        .expect("location");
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
    let (out, _s) = run_probe(&up, &[], &["--path", "/stream"]);
    let (_head, body) = parse(&out);
    assert!(
        body.contains("data: 1") && body.contains("data: 3"),
        "body: {body:?}"
    );
}

#[test]
fn strips_set_cookie_from_child() {
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/setcookie"]);
    let (head, _) = parse(&out);
    assert!(
        !head.iter().any(|l| l.starts_with("SETCOOKIE")),
        "Set-Cookie leaked: {head:?}"
    );
}

#[test]
fn rereads_and_retries_on_expiry() {
    // /flaky answers 401 once, then 200. The proxy re-reads cookies and retries once.
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/flaky"]);
    let (head, body) = parse(&out);
    assert!(has(&head, "STATUS 200"), "head: {head:?}");
    assert_eq!(body.trim(), "recovered");
}

#[test]
fn on_expiry_fail_returns_401_and_keeps_child() {
    let up = common::start();
    let (out, _s) = run_probe(
        &up,
        &["--on-expiry", "fail"],
        &["--path", "/always401", "--exit-code", "7"],
    );
    assert!(
        has(&parse(&out).0, "STATUS 401"),
        "stdout: {}",
        stdout(&out)
    );
    assert_eq!(
        out.status.code(),
        Some(7),
        "the child's own exit code propagates in fail mode"
    );
    assert!(stderr(&out).contains("expired"), "stderr: {}", stderr(&out));
}

#[test]
fn on_expiry_exit_kills_child_and_exits_75() {
    // The child holds after its request, so the proxy's exit path wins the race.
    let up = common::start();
    let (out, _s) = run_probe(
        &up,
        &["--on-expiry", "exit"],
        &[
            "--path",
            "/always401",
            "--hold-secs",
            "30",
            "--exit-code",
            "7",
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(75),
        "exit mode exits 75 (EX_TEMPFAIL)"
    );
}

#[test]
fn propagates_child_exit_code() {
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/echo", "--exit-code", "42"]);
    assert_eq!(out.status.code(), Some(42));
}

#[cfg(unix)]
#[test]
fn forwards_shutdown_signal_to_child() {
    use std::time::{Duration, Instant};
    let up = common::start();
    let target = up.origin();
    let env = format!("SSOXY_PROBE_URL={target}");
    let start = Instant::now();
    let mut child = Command::new(BIN)
        .args([
            "run",
            &target,
            "--env",
            &env,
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
