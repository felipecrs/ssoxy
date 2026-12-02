//! End-to-end tests: the real `ssoxy-cookies` binary wraps the hidden `probe` client, pointed at
//! the fake upstream from core's shared test harness. No browser is involved: the jar is seeded
//! with `--seed-cookie`.
use ssoxy_core::testkit as common;

use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy-cookies");

/// Run `ssoxy <args>` with an isolated state dir.
fn run(args: &[&str]) -> (Output, tempfile::TempDir) {
    let state = tempfile::tempdir().unwrap();
    let out = Command::new(BIN)
        .args(args)
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .env("SSOXY_STATE_DIR", state.path())
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy");
    (out, state)
}

/// The flags every `run` needs. `--browser` is required even though `--seed-cookie` skips it.
const REQUIRED: [&str; 7] = [
    "--browser",
    "chrome",
    "--token-env",
    "SSOXY_TOKEN",
    "--no-open",
    "--seed-cookie",
    "s=1",
];

/// `ssoxy run <up> --env SSOXY_PROBE_URL=<up> <REQUIRED> <extra> -- ssoxy probe --bearer-env
/// SSOXY_TOKEN <probe>`: the probe sends the token as a Bearer, as most clients would.
fn run_probe(
    up: &common::FakeUpstream,
    extra: &[&str],
    probe: &[&str],
) -> (Output, tempfile::TempDir) {
    run_probe_with(up, extra, &["--bearer-env", "SSOXY_TOKEN"], probe)
}

/// Like [`run_probe`], with `auth` choosing how (or whether) the probe sends the token.
fn run_probe_with(
    up: &common::FakeUpstream,
    extra: &[&str],
    auth: &[&str],
    probe: &[&str],
) -> (Output, tempfile::TempDir) {
    let target = up.origin();
    let env = format!("SSOXY_PROBE_URL={target}");
    let mut args = vec!["run", &target, "--env", &env];
    args.extend_from_slice(&REQUIRED);
    args.extend_from_slice(extra);
    args.extend_from_slice(&["--", BIN, "probe"]);
    args.extend_from_slice(auth);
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
        "--browser",
        "chrome",
        "--token-env",
        "SSOXY_TOKEN",
        "--no-open",
        "--seed-cookie",
        "session=xyz",
        "--",
        BIN,
        "probe",
        "--bearer-env",
        "SSOXY_TOKEN",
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
    let target = up.origin();
    let mut args = vec!["run", target.as_str()];
    args.extend_from_slice(&REQUIRED);
    args.extend_from_slice(&["--", BIN, "probe", "--path", "/echo"]);
    let (out, _s) = run(&args);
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
fn requires_the_token_as_bearer_or_basic_and_strips_it() {
    let up = common::start();
    // Bearer and Basic (token as the password) both go through, and the site never sees them.
    for auth in [
        ["--bearer-env", "SSOXY_TOKEN"],
        ["--basic-env", "SSOXY_TOKEN"],
    ] {
        let (out, _s) = run_probe_with(&up, &[], &auth, &["--path", "/echo"]);
        assert!(out.status.success(), "{auth:?} stderr: {}", stderr(&out));
        let (head, body) = parse(&out);
        assert!(has(&head, "STATUS 200"), "{auth:?} head: {head:?}");
        let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
        assert_eq!(
            v["authorization"], "",
            "{auth:?}: the token reached upstream"
        );
    }

    // Without the token, the proxy rejects the request.
    let (out, _s) = run_probe_with(&up, &[], &[], &["--path", "/echo"]);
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
    // /flaky answers 401 once, then 200. The proxy re-reads cookies and retries once. The request
    // waits out the 3 s after the startup read, within which core reuses that read instead.
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/flaky", "--delay-secs", "4"]);
    let (head, body) = parse(&out);
    assert!(has(&head, "STATUS 200"), "head: {head:?}");
    assert_eq!(body.trim(), "recovered");
    assert!(
        stderr(&out).contains("re-read the session"),
        "stderr: {}",
        stderr(&out)
    );
}

#[test]
fn expiry_returns_401_and_keeps_the_child_running() {
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/always401", "--exit-code", "7"]);
    assert!(
        has(&parse(&out).0, "STATUS 401"),
        "stdout: {}",
        stdout(&out)
    );
    assert_eq!(
        out.status.code(),
        Some(7),
        "the child decides when to exit; its code propagates"
    );
    assert!(stderr(&out).contains("expired"), "stderr: {}", stderr(&out));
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
    use std::io::{BufRead, BufReader};
    use std::time::{Duration, Instant};
    let up = common::start();
    let target = up.origin();
    let env = format!("SSOXY_PROBE_URL={target}");
    let mut args = vec!["run", target.as_str(), "--env", env.as_str()];
    args.extend_from_slice(&REQUIRED);
    args.extend_from_slice(&["--", BIN, "probe", "--sleep-secs", "30"]);
    let mut child = Command::new(BIN)
        .args(args)
        .env("SSOXY_NOTIFY", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // ssoxy listens for signals before it spawns the child, so once the child runs it forwards.
    // Read on a thread so a ssoxy that hangs before the spawn fails the test instead of hanging it.
    let stdout = BufReader::new(child.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(stdout.lines().any(|l| l.is_ok_and(|l| l == "SLEEPING")));
    });
    let ready = rx.recv_timeout(Duration::from_secs(10));
    if ready != Ok(true) {
        let _ = child.kill();
        let status = child.wait().unwrap();
        assert!(
            ready.is_err(),
            "ssoxy closed its output before the child printed SLEEPING: {status}"
        );
        panic!("the child did not print SLEEPING within 10 s");
    }
    let signaled = Instant::now();
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if signaled.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("ssoxy did not exit within 10 s of SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // ssoxy caught SIGTERM, SIGKILLed the sleeping child, and exited 128+SIGKILL.
    assert_eq!(
        status.code(),
        Some(128 + libc::SIGKILL),
        "exit code: {:?}",
        status.code()
    );
}
