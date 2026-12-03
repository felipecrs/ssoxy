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
        .env("SSOXY_ASK", "never") // nor dialogs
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
    "--env",
    "SSOXY_TOKEN={token}",
    "--no-open",
    "--seed-cookie",
    "s=1",
];

/// `ssoxy run <up> --env SSOXY_PROBE_URL={url} <REQUIRED> <extra> -- ssoxy probe --bearer-env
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
    let env = "SSOXY_PROBE_URL={url}".to_owned();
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
fn replaces_url_in_child_args() {
    // No URL in --env: {url} in the child's own arguments is what points it at the proxy.
    let up = common::start();
    let target = up.origin();
    let (out, _s) = run(&[
        "run",
        &target,
        "--browser",
        "chrome",
        "--env",
        "SSOXY_TOKEN={token}",
        "--no-open",
        "--seed-cookie",
        "session=xyz",
        "--",
        BIN,
        "probe",
        "--bearer-env",
        "SSOXY_TOKEN",
        "--url",
        "{url}",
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
fn fails_early_without_url_in_the_command() {
    let up = common::start();
    let target = up.origin();
    let mut args = vec!["run", target.as_str()];
    args.extend_from_slice(&REQUIRED);
    // The site's own URL would bypass the proxy, so it does not count.
    args.extend_from_slice(&["--", BIN, "probe", "--url", &target, "--path", "/echo"]);
    let (out, _s) = run(&args);
    assert_eq!(out.status.code(), Some(70), "stderr: {}", stderr(&out));
    assert!(
        stderr(&out).contains("put {url} where"),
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
fn passes_the_token_inside_an_env_value() {
    // Vault's clients send the headers in VAULT_HEADERS, which needs no shell to build.
    let up = common::start();
    let target = up.origin();
    let url = "SSOXY_PROBE_URL={url}".to_owned();
    let (out, _s) = run(&[
        "run",
        &target,
        "--browser",
        "chrome",
        "--no-open",
        "--seed-cookie",
        "s=1",
        "--env",
        &url,
        "--env",
        r#"VAULT_HEADERS={"Authorization":"Bearer {token}"}"#,
        "--",
        BIN,
        "probe",
        "--headers-env",
        "VAULT_HEADERS",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let (head, body) = parse(&out);
    assert!(has(&head, "STATUS 200"), "head: {head:?} body: {body}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(v["authorization"], "", "the token reached upstream");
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

/// Starts `command` under ssoxy, waits for it to print SLEEPING, sends ssoxy `signal`, and returns
/// how ssoxy exited and how long that took. ssoxy runs in a process group of its own, as under an
/// MCP host, so it is in no terminal's foreground even when the tests run in one.
#[cfg(unix)]
fn signal_ssoxy(
    signal: libc::c_int,
    command: &[&str],
) -> (std::process::ExitStatus, std::time::Duration) {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};
    let up = common::start();
    let mut child = run_command(&up, command)
        .process_group(0)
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
    unsafe { libc::kill(child.id() as i32, signal) };
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return (status, signaled.elapsed());
        }
        if signaled.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("ssoxy did not exit within 10 s of signal {signal}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
#[test]
fn forwards_shutdown_signal_to_child() {
    // A SIGINT that no terminal sent, such as a `kill -INT`, never reached the child either.
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let (status, _) = signal_ssoxy(signal, &[BIN, "probe", "--sleep-secs", "30"]);
        // ssoxy caught the signal and passed it on, the child died of it, and ssoxy exited
        // 128+signal.
        assert_eq!(status.code(), Some(128 + signal), "signal {signal}");
    }
}

#[cfg(unix)]
#[test]
fn kills_a_command_that_ignores_the_signal() {
    // A SIGINT that no terminal sent gets the same grace as SIGTERM.
    let ignores = ["sh", "-c", "trap '' TERM INT; echo SLEEPING; exec sleep 30"];
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let (status, took) = signal_ssoxy(signal, &ignores);
        assert_eq!(status.code(), Some(128 + libc::SIGKILL), "signal {signal}");
        // The grace is 0.9 s, short of the 1 s the TypeScript MCP SDK's probe gives ssoxy before
        // it kills it.
        assert!(
            took > std::time::Duration::from_millis(800)
                && took < std::time::Duration::from_secs(5),
            "signal {signal}: ssoxy took {took:?} to kill the command"
        );
    }
}

/// Ctrl-C in ssoxy's terminal reaches the command too, and ssoxy waits for it to finish, however
/// long it takes to clean up.
#[cfg(unix)]
#[test]
fn ctrl_c_in_a_terminal_lets_the_command_clean_up() {
    use std::ffi::CStr;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    let up = common::start();
    // A terminal of the test's own: ssoxy leads a new session with it as its controlling terminal,
    // in its foreground.
    // SAFETY: plain libc calls on the new descriptor, which the File then owns, and ptsname's
    // static buffer is copied before anything else can call it.
    let (mut terminal, path) = unsafe {
        let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        let terminal = std::fs::File::from_raw_fd(fd);
        assert_eq!(libc::grantpt(fd), 0);
        assert_eq!(libc::unlockpt(fd), 0);
        (terminal, CStr::from_ptr(libc::ptsname(fd)).to_owned())
    };
    // Short sleeps: the shell runs its trap only once the command in front of it ends, and a
    // Ctrl-C can land before it starts `sleep`.
    let cleans_up = "trap 'sleep 2; echo CLEANED UP; exit 3' INT; echo SLEEPING; \
                     n=0; while [ $n -lt 300 ]; do sleep 0.1; n=$((n+1)); done";
    let mut cmd = run_command(&up, &["sh", "-c", cleans_up]);
    // SAFETY: setsid, open, ioctl and close are async-signal-safe, and `path` was made before the
    // fork.
    unsafe {
        cmd.pre_exec(move || {
            libc::setsid();
            let fd = libc::open(path.as_ptr(), libc::O_RDWR);
            if fd < 0 || libc::ioctl(fd, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::close(fd);
            Ok(())
        });
    }
    let mut ssoxy = cmd.stdout(Stdio::piped()).spawn().unwrap();
    let mut stdout = BufReader::new(ssoxy.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "SLEEPING");
    // Ctrl-C, typed: the terminal sends SIGINT to its foreground, ssoxy and the command.
    terminal.write_all(b"\x03").unwrap();
    let status = ssoxy.wait().unwrap();
    let mut rest = String::new();
    stdout.read_to_string(&mut rest).unwrap();
    assert!(
        rest.contains("CLEANED UP"),
        "the command was cut off: {rest:?}"
    );
    assert_eq!(status.code(), Some(3));
}

/// `ssoxy run <up> --env SSOXY_PROBE_URL={url} <REQUIRED> -- <command>`
fn run_command(up: &common::FakeUpstream, command: &[&str]) -> Command {
    let target = up.origin();
    let mut cmd = Command::new(BIN);
    cmd.args(["run", &target, "--env", "SSOXY_PROBE_URL={url}"])
        .args(REQUIRED)
        .arg("--")
        .args(command)
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never") // nor dialogs
        .stdin(Stdio::null());
    cmd
}

#[cfg(windows)]
#[test]
fn passes_on_exit_codes_wider_than_a_byte() {
    let up = common::start();
    // 256 would truncate to 0, a success; 0xC0000409 is what a crashed process exits with.
    for code in [256, 0xC0000409_u32 as i32] {
        let status = run_command(&up, &["cmd", "/d", "/c", &format!("exit {code}")])
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(code));
    }
}

// Linux through PR_SET_PDEATHSIG; macOS has no equivalent.
#[cfg(any(windows, target_os = "linux"))]
#[test]
fn killing_ssoxy_kills_the_command() {
    use std::io::{BufRead, BufReader, Read};
    use std::time::Duration;
    let up = common::start();
    // On Windows with what it started too: cmd starts a second probe in the background.
    #[cfg(windows)]
    let (command, probes) = (
        &[
            "cmd",
            "/d",
            "/c",
            "start",
            "/b",
            BIN,
            "probe",
            "--sleep-secs",
            "60",
            "&",
            BIN,
            "probe",
            "--sleep-secs",
            "60",
        ][..],
        2,
    );
    #[cfg(not(windows))]
    let (command, probes) = (&[BIN, "probe", "--sleep-secs", "60"][..], 1);
    let mut ssoxy = run_command(&up, command)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(ssoxy.stdout.take().unwrap());
    for _ in 0..probes {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "SLEEPING");
    }
    // TerminateProcess or SIGKILL, as an MCP host stops a server. The probes share ssoxy's stdout, so
    // the pipe reaches its end only once they are gone too.
    ssoxy.kill().unwrap();
    ssoxy.wait().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(stdout.read_to_end(&mut Vec::new()).is_ok()));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(true),
        "the command outlived ssoxy"
    );
}

/// What the command starts and leaves running when it exits on its own outlives ssoxy, as it
/// outlives the command without ssoxy: a browser that a CLI starts to log in keeps its windows.
#[cfg(windows)]
#[test]
fn what_the_command_leaves_running_outlives_ssoxy() {
    use std::io::Read;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Duration;
    let up = common::start();
    // cmd starts the probe in the background and exits at once. The probe shares ssoxy's stdout,
    // so the pipe stays open until the probe ends, 5 s on.
    let leftover = [
        "cmd",
        "/d",
        "/c",
        "start",
        "/b",
        BIN,
        "probe",
        "--sleep-secs",
        "5",
    ];
    let mut ssoxy = run_command(&up, &leftover)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = ssoxy.stdout.take().unwrap();
    assert!(ssoxy.wait().unwrap().success());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(stdout.read_to_end(&mut Vec::new()).is_ok()));
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)),
        Err(RecvTimeoutError::Timeout),
        "the probe the command left running ended with ssoxy"
    );
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(true));
}
