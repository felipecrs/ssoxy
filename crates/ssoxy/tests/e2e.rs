//! End-to-end tests: the real `ssoxy` binary wraps the hidden `probe` client, pointed at
//! the fake upstream from core's shared test harness. No browser is involved: the jar is seeded
//! with `--seed-cookie`.
use ssoxy_core::testkit as common;

use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

/// Run `ssoxy <args>` with an isolated state dir.
fn run(args: &[&str]) -> (Output, tempfile::TempDir) {
    let state = tempfile::tempdir().unwrap();
    let out = Command::new(BIN)
        .args(args)
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .env("SSOXY_ASK", "never") // nor dialogs
        .env("SSOXY_HOME", state.path())
        .env(
            "SSOXY_CONFIG",
            common::allow_hosts(state.path(), &["127.0.0.1"]),
        )
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy");
    (out, state)
}

/// The flags every `run` needs. `--browser` is required even though `--seed-cookie` skips it.
const REQUIRED: [&str; 9] = [
    "--method",
    "cookies",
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
        "--method",
        "cookies",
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
        "--method",
        "cookies",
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

/// The command follows a redirect within the site through the proxy, and what it prints of it names
/// the site.
#[test]
fn rewrites_location_back_to_local() {
    let up = common::start();
    let (out, _s) = run_probe(&up, &[], &["--path", "/redirect"]);
    let (head, _) = parse(&out);
    assert!(has(&head, "STATUS 302"), "head: {head:?}");
    assert!(has(&head, "LOCATION_ON_PROXY true"), "head: {head:?}");
    let shown = format!("LOCATION {}/echo", up.origin());
    assert!(has(&head, &shown), "head: {head:?}");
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

/// A cookie's value goes to the site and nowhere else (the site gets it: see
/// `injects_cookie_and_rewrites_headers`): not into what the command prints, its environment, what
/// ssoxy prints, or a file ssoxy writes.
#[test]
fn a_cookie_s_value_stays_out_of_every_output() {
    const VALUE: &str = "cookie-value-that-must-not-leak";
    fn files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let Ok(read) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        read.flatten()
            .flat_map(|e| match e.path() {
                p if p.is_dir() => files(&p),
                p => vec![p],
            })
            .collect()
    }
    let up = common::start();
    let seed = format!("session={VALUE}");

    // A request the site answers without echoing its cookies back.
    let (out, state) = run_probe(&up, &["--seed-cookie", &seed], &["--path", "/plant"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(has(&parse(&out).0, "STATUS 200"), "{}", stdout(&out));
    // The command's environment, as `env` or `set` prints it.
    #[cfg(windows)]
    let dump = ["cmd", "/d", "/c", "set"];
    #[cfg(unix)]
    let dump = ["sh", "-c", "env"];
    let env = run_command_with(&up, &["--seed-cookie", &seed], &dump)
        .output()
        .unwrap();
    assert!(env.status.success(), "stderr: {}", stderr(&env));

    for (what, text) in [
        ("the command's output", stdout(&out)),
        ("ssoxy's output", stderr(&out)),
        ("the command's environment", stdout(&env)),
        ("ssoxy's output with it", stderr(&env)),
    ] {
        assert!(!text.contains(VALUE), "{what} holds the cookie: {text}");
    }
    // The folders ssoxy writes to: the one `run_probe` gave it, and the one `run_command_with` did.
    let shared = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("state");
    for f in files(state.path()).into_iter().chain(files(&shared)) {
        let bytes = std::fs::read(&f).unwrap_or_default();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(VALUE),
            "{} holds the cookie",
            f.display()
        );
    }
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
fn signal_ssoxy(signal: libc::c_int, command: &[&str]) -> (std::process::ExitStatus, Duration) {
    use std::os::unix::process::CommandExt;
    let up = common::start();
    let mut ssoxy = run_command(&up, command)
        .process_group(0)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // ssoxy listens for signals before it spawns the child, so once the child runs it forwards.
    let lines = lines_of(&mut ssoxy);
    wait_for(&lines, "SLEEPING", &mut ssoxy);
    unsafe { libc::kill(ssoxy.id() as i32, signal) };
    exits_within_10s(&mut ssoxy, format!("signal {signal}"))
}

/// What ssoxy's piped stdout prints, line by line, read on a thread so that a test waits for a line
/// with a timeout instead of hanging.
fn lines_of(ssoxy: &mut Child) -> Receiver<String> {
    use std::io::{BufRead, BufReader};
    let stdout = BufReader::new(ssoxy.stdout.take().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in stdout.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

/// Waits up to 10 s for the line `want` among `lines`; past that, or if ssoxy's output ends first,
/// kills ssoxy and fails the test.
fn wait_for(lines: &Receiver<String>, want: &str, ssoxy: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) if line == want => return,
            Ok(_) => {}
            Err(e) => {
                let _ = ssoxy.kill();
                let status = ssoxy.wait().unwrap();
                panic!("no {want} line from ssoxy ({e}; ssoxy: {status})");
            }
        }
    }
}

/// The rest of `lines`, once ssoxy and what shares its stdout are gone.
fn rest(lines: Receiver<String>) -> String {
    std::iter::from_fn(|| lines.recv_timeout(Duration::from_secs(5)).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

/// How ssoxy exited, and how long that took from now. Past 10 s, kills it and fails the test, so a
/// ssoxy that `what` should have stopped does not hang the tests.
fn exits_within_10s(
    ssoxy: &mut Child,
    what: impl std::fmt::Display,
) -> (std::process::ExitStatus, Duration) {
    let since = Instant::now();
    loop {
        if let Some(status) = ssoxy.try_wait().unwrap() {
            return (status, since.elapsed());
        }
        if since.elapsed() > Duration::from_secs(10) {
            let _ = ssoxy.kill();
            let _ = ssoxy.wait();
            panic!("ssoxy did not exit within 10 s of {what}");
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
    use std::io::Write;
    let up = common::start();
    let (mut ssoxy, mut terminal, lines) = in_a_terminal(
        &up,
        r#"$SIG{INT} = sub { sleep 2; print "CLEANED UP\n"; exit 3 }"#,
    );
    // Ctrl-C, typed: the terminal sends SIGINT to its foreground, ssoxy and the command.
    terminal.write_all(b"\x03").unwrap();
    let (status, _) = exits_within_10s(&mut ssoxy, "Ctrl-C");
    let rest = rest(lines);
    assert!(
        rest.contains("CLEANED UP"),
        "the command was cut off: {rest:?}"
    );
    assert_eq!(status.code(), Some(3));
}

/// When Ctrl-C in ssoxy's terminal ends the command, ssoxy ends by SIGINT too, so that the shell
/// running it stops its script or loop there, as it would without ssoxy.
#[cfg(unix)]
#[test]
fn ctrl_c_in_a_terminal_that_ends_the_command_ends_ssoxy_too() {
    use std::io::Write;
    use std::os::unix::process::ExitStatusExt;
    let up = common::start();
    let (mut ssoxy, mut terminal, _lines) = in_a_terminal(&up, "");
    terminal.write_all(b"\x03").unwrap();
    let (status, _) = exits_within_10s(&mut ssoxy, "Ctrl-C");
    assert_eq!(status.signal(), Some(libc::SIGINT), "ssoxy {status}");
}

/// A SIGTERM still stops ssoxy while it waits for the command after a Ctrl-C, as an MCP host that
/// sends one expects: ssoxy passes it on and kills the command 0.9 s later.
#[cfg(unix)]
#[test]
fn sigterm_after_ctrl_c_still_stops_the_command() {
    use std::io::Write;
    let up = common::start();
    let (mut ssoxy, mut terminal, lines) = in_a_terminal(
        &up,
        r#"$SIG{INT} = sub { print "GOT INT\n" }; $SIG{TERM} = sub { print "GOT TERM\n" }"#,
    );
    terminal.write_all(b"\x03").unwrap();
    wait_for(&lines, "GOT INT", &mut ssoxy);
    // The command carries on. Give ssoxy, which got the Ctrl-C at the same moment, time to take it
    // as one, so that the SIGTERM lands while it waits.
    std::thread::sleep(Duration::from_millis(300));
    unsafe { libc::kill(ssoxy.id() as i32, libc::SIGTERM) };
    let (status, took) = exits_within_10s(&mut ssoxy, "SIGTERM");
    assert_eq!(status.code(), Some(128 + libc::SIGKILL));
    assert!(
        took > Duration::from_millis(800) && took < Duration::from_secs(5),
        "ssoxy took {took:?} to kill the command"
    );
    let rest = rest(lines);
    assert!(
        rest.contains("GOT TERM"),
        "the SIGTERM was not passed on: {rest:?}"
    );
}

/// A command for the tests that end it with Ctrl-C: prints READY, then CONTINUED on each SIGCONT,
/// and sleeps until a signal ends it. perl, not a `sh` loop on short sleeps: macOS's bash 3.2 takes
/// a SIGINT that lands as `sleep` exits on its own for one the command handled, and goes on, even
/// with an INT trap. On macOS runners that lost the Ctrl-C of 1 in 400 loops of
/// `bg_and_fg_on_a_terminal_of_its_own`.
#[cfg(unix)]
const UNTIL_SIGINT: &str = r#"exec perl -e '$| = 1; $SIG{CONT} = sub { print "CONTINUED\n" }; print "READY\n"; sleep 1 while 1'"#;

/// The shell for the job-control tests' commands, which a test stops, or stops ssoxy around. dash,
/// Linux's `sh`, starts each command with vfork, and a stop that lands before the child's exec stops
/// the child alone: dash waits for it where no stop reaches, so the job never stops. Under load, on
/// a pseudo-terminal without ssoxy, a Ctrl-Z left dash running in 4 of 150 loops, and bash, which
/// forks, in none.
#[cfg(unix)]
const STOPPABLE_SH: &str = "bash";

/// ssoxy running a perl command that runs `handlers`, prints SLEEPING and sleeps for 30 s, in a
/// terminal of the test's own: ssoxy leads a new session with it as its controlling terminal, so
/// ssoxy and the command are in its foreground. Returns once the command printed SLEEPING, with
/// the terminal's other end, to type into, and the command's output.
#[cfg(unix)]
fn in_a_terminal(
    up: &common::FakeUpstream,
    handlers: &str,
) -> (Child, std::fs::File, Receiver<String>) {
    use std::os::unix::process::CommandExt;
    let (terminal, command_end) = new_terminal();
    // perl, as a `sh` loop can lose a Ctrl-C (see UNTIL_SIGINT). A signal cuts a `sleep` short.
    let script = format!(r#"$| = 1; {handlers}; print "SLEEPING\n"; sleep 1 for 1..30"#);
    let mut cmd = run_command(up, &["perl", "-e", &script]);
    // The terminal is the command's stdin, so that it stays open: macOS fails writes to a terminal
    // that no process has open with EIO.
    cmd.stdin(command_end).stdout(Stdio::piped());
    // SAFETY: setsid and ioctl are async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut ssoxy = cmd.spawn().unwrap();
    drop(cmd);
    // Read what the terminal shows, such as the ^C it echoes, as a terminal emulator would: on
    // macOS the last process to close a terminal waits for that to be read, so it can't exit.
    let mut shown = terminal.try_clone().unwrap();
    std::thread::spawn(move || std::io::copy(&mut shown, &mut std::io::sink()));
    let lines = lines_of(&mut ssoxy);
    wait_for(&lines, "SLEEPING", &mut ssoxy);
    (ssoxy, terminal, lines)
}

/// A new terminal: the end a terminal emulator holds, and the end its programs get.
#[cfg(unix)]
fn new_terminal() -> (std::fs::File, std::fs::File) {
    use std::ffi::CStr;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    // ptsname returns a static buffer, which tests on other threads would share.
    static PTSNAME: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // std opens files close-on-exec, so the commands other tests start meanwhile don't hold them.
    let open = |path: &str| {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(path)
            .unwrap()
    };
    let terminal = open("/dev/ptmx");
    let path = {
        let _one = PTSNAME.lock().unwrap_or_else(|e| e.into_inner());
        let fd = terminal.as_raw_fd();
        // SAFETY: plain libc calls on an open descriptor, and the buffer ptsname returns is copied
        // while the lock is held.
        unsafe {
            assert_eq!(libc::grantpt(fd), 0);
            assert_eq!(libc::unlockpt(fd), 0);
            CStr::from_ptr(libc::ptsname(fd))
                .to_str()
                .unwrap()
                .to_owned()
        }
    };
    let programs = open(&path);
    (terminal, programs)
}

/// A command whose output goes to a terminal through ssoxy gets a terminal, and what it prints
/// there shows the site's URLs.
#[cfg(unix)]
#[test]
fn a_command_that_prints_to_a_terminal_gets_one() {
    use std::io::Read;
    let up = common::start();
    let (mut terminal, programs) = new_terminal();
    let script = r#"[ -t 1 ] && echo "terminal $SSOXY_PROBE_URL/a""#;
    let mut cmd = run_command(&up, &["sh", "-c", script]);
    cmd.stdout(programs).stderr(Stdio::null());
    let mut ssoxy = cmd.spawn().unwrap();
    // Leaves ssoxy the only holder of the terminal, so that reading it ends when ssoxy exits.
    drop(cmd);
    // Reads what the terminal shows as a terminal emulator would, until EOF, or EIO as on Linux
    // once the last program closed it.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut chunk = [0; 4096];
        while let Ok(n @ 1..) = terminal.read(&mut chunk) {
            if tx.send(chunk[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let (status, _) = exits_within_10s(&mut ssoxy, "the command's exit");
    let want = format!("terminal {}/a", up.origin());
    let mut shown = String::new();
    while !shown.contains(&want)
        && let Ok(chunk) = rx.recv_timeout(Duration::from_secs(5))
    {
        shown.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(status.success(), "stdout was no terminal: {shown:?}");
    assert!(shown.contains(&want), "{shown:?}");
}

/// Ctrl-C in ssoxy's console reaches the command too, and ssoxy waits for it to clean up, through
/// a second Ctrl-C.
#[cfg(windows)]
#[test]
fn ctrl_c_in_a_console_lets_the_command_clean_up() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let up = common::start();
    let me = std::env::current_exe().unwrap();
    let me = me.to_str().unwrap();
    // A process ignores Ctrl-C when its parent did, or when it starts a process group, as a test
    // runner may start this one. One started from a terminal does not, so neither does ssoxy.
    // SAFETY: a plain call with no pointers.
    unsafe { windows::Win32::System::Console::SetConsoleCtrlHandler(None, false) }.unwrap();
    // A console of ssoxy's own, without a window, which the command shares.
    let command = [
        me,
        "--exact",
        "cleans_up_after_ctrl_c",
        "--ignored",
        "--nocapture",
    ];
    let mut ssoxy = run_command(&up, &command)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = lines_of(&mut ssoxy);
    wait_for(&lines, "SLEEPING", &mut ssoxy);
    let pid = ssoxy.id().to_string();
    let type_ctrl_c = || {
        let typed = Command::new(me)
            .args(["--exact", "types_ctrl_c", "--ignored"])
            .env("SSOXY_TEST_CONSOLE_OF", &pid)
            .creation_flags(DETACHED_PROCESS)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(typed.success(), "could not type Ctrl-C: {typed}");
    };
    type_ctrl_c();
    wait_for(&lines, "CLEANING UP", &mut ssoxy);
    // Give ssoxy, which got the Ctrl-C at the same moment, time to take it as one, so that the
    // second lands while it waits.
    std::thread::sleep(Duration::from_millis(300));
    type_ctrl_c();
    let (status, _) = exits_within_10s(&mut ssoxy, "Ctrl-C");
    let rest = rest(lines);
    assert!(
        rest.contains("CLEANED UP"),
        "the command was cut off: {rest:?}"
    );
    assert_eq!(status.code(), Some(3));
}

/// The command `ctrl_c_in_a_console_lets_the_command_clean_up` runs: after a Ctrl-C it cleans up
/// for 2 s, through more of them, and exits 3.
#[cfg(windows)]
#[test]
#[ignore = "runs as the command of ctrl_c_in_a_console_lets_the_command_clean_up"]
fn cleans_up_after_ctrl_c() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::System::Console::SetConsoleCtrlHandler;
    static GOT: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn on_ctrl_c(_: u32) -> windows::core::BOOL {
        GOT.store(true, Ordering::SeqCst);
        true.into()
    }
    // Set only under ssoxy.
    if std::env::var_os("SSOXY_PROBE_URL").is_none() {
        return;
    }
    // SAFETY: `on_ctrl_c` only stores to an atomic.
    unsafe { SetConsoleCtrlHandler(Some(on_ctrl_c), true) }.unwrap();
    println!("SLEEPING");
    let started = Instant::now();
    while !GOT.load(Ordering::SeqCst) && started.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(10));
    }
    println!("CLEANING UP");
    std::thread::sleep(Duration::from_secs(2));
    println!("CLEANED UP");
    std::process::exit(3);
}

/// Types Ctrl-C into the console of the process `SSOXY_TEST_CONSOLE_OF` names, for
/// `ctrl_c_in_a_console_lets_the_command_clean_up`. It starts with no console, to attach to that
/// one.
#[cfg(windows)]
#[test]
#[ignore = "runs as a helper of ctrl_c_in_a_console_lets_the_command_clean_up"]
fn types_ctrl_c() {
    use windows::Win32::System::Console::{
        AttachConsole, CTRL_C_EVENT, GenerateConsoleCtrlEvent, SetConsoleCtrlHandler,
    };
    let Some(pid) = std::env::var("SSOXY_TEST_CONSOLE_OF")
        .ok()
        .and_then(|p| p.parse().ok())
    else {
        return;
    };
    // SAFETY: plain calls with no pointers.
    unsafe {
        AttachConsole(pid).unwrap();
        // Every process on the console gets the Ctrl-C, this one too.
        SetConsoleCtrlHandler(None, true).unwrap();
        GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0).unwrap();
    }
}

/// `ssoxy run <up> --env SSOXY_PROBE_URL={url} <REQUIRED> -- <command>`
fn run_command(up: &common::FakeUpstream, command: &[&str]) -> Command {
    run_command_with(up, &[], command)
}

/// [`run_command`] with `flags` for `run`.
fn run_command_with(up: &common::FakeUpstream, flags: &[&str], command: &[&str]) -> Command {
    let target = up.origin();
    let mut cmd = Command::new(BIN);
    cmd.args(["run", &target, "--env", "SSOXY_PROBE_URL={url}"])
        .args(REQUIRED)
        .args(flags)
        .arg("--")
        .args(command)
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never") // nor dialogs
        // Nor the user's own ssoxy folder.
        .env(
            "SSOXY_HOME",
            std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("state"),
        )
        .env(
            "SSOXY_CONFIG",
            common::allow_hosts(
                std::path::Path::new(env!("CARGO_TARGET_TMPDIR")),
                &["127.0.0.1"],
            ),
        )
        .stdin(Stdio::null());
    cmd
}

/// `ssoxy-test-tool.cmd` in a folder put first on `PATH`, as npm's global installs are: `cmd.exe`
/// runs it, and a process can't start it by its bare name unless something looks it up.
#[cfg(windows)]
fn on_path_script(body: &str) -> (tempfile::TempDir, std::ffi::OsString) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ssoxy-test-tool.cmd"), body).unwrap();
    let rest = std::env::var_os("PATH").unwrap();
    let path = std::env::join_paths(
        std::iter::once(dir.path().to_owned()).chain(std::env::split_paths(&rest)),
    );
    (dir, path.unwrap())
}

/// Arguments a shell treats as syntax or as variables.
#[cfg(windows)]
const HOSTILE: [&str; 9] = [
    "a b",
    "c&d",
    "say \"hi\"",
    "100%",
    "x%PATH%y",
    "e^f",
    "x|y",
    "<a>",
    "trailing\\",
];

/// A `.cmd` script starts this test program, as npm's scripts start node, and passes it `%*`: what
/// it prints is what a real program gets from cmd.exe after Rust's quoting. The test program ignores
/// everything but its own name and `--nocapture`, so the hostile arguments after them are free
/// arguments to its runner.
#[cfg(windows)]
#[test]
#[ignore = "runs as the program of starts_a_cmd_script_by_its_bare_name"]
fn prints_its_arguments() {
    for arg in std::env::args().skip_while(|a| a != "--nocapture").skip(1) {
        println!("arg:{arg}");
    }
}

#[cfg(windows)]
#[test]
fn starts_a_cmd_script_by_its_bare_name() {
    let up = common::start();
    let me = std::env::current_exe().unwrap();
    let script = format!(
        "@echo off\r\n\"{}\" --exact prints_its_arguments --ignored --nocapture %*\r\nexit /b 7\r\n",
        me.display()
    );
    let (_dir, path) = on_path_script(&script);
    for name in ["ssoxy-test-tool", "ssoxy-test-tool.cmd"] {
        let mut command = vec![name];
        command.extend(HOSTILE);
        command.push("url={url}/x");
        let out = run_command(&up, &command)
            .env("PATH", &path)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(7), "{name}: {out:?}");
        // Each argument arrives as typed, with no command run and no variable expanded.
        let got: Vec<_> = stdout
            .lines()
            .filter_map(|l| l.strip_prefix("arg:"))
            .collect();
        assert_eq!(got[..HOSTILE.len()], HOSTILE, "{name}: {stdout}");
        // {url} is ssoxy's placeholder, filled in before cmd.exe sees it.
        assert!(
            got[HOSTILE.len()].starts_with("url=http://127.0.0.1:")
                && got[HOSTILE.len()].ends_with("/x"),
            "{name}: {stdout}"
        );
        assert_eq!(got.len(), HOSTILE.len() + 1, "{name}: {stdout}");
    }
}

/// An argument that cmd.exe could not take safely, such as one with a newline, is refused with the
/// reason, not run.
#[cfg(windows)]
#[test]
fn refuses_arguments_a_cmd_script_cannot_take_safely() {
    let up = common::start();
    let (_dir, path) = on_path_script("@echo off\r\necho ran\r\n");
    for arg in ["a\nb", "a\r\nb"] {
        let out = run_command(&up, &["ssoxy-test-tool", arg])
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{arg:?}");
        assert!(
            !String::from_utf8_lossy(&out.stdout).contains("ran"),
            "{arg:?}"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("batch file arguments are invalid"),
            "{arg:?}: {stderr}"
        );
    }
}

#[cfg(windows)]
#[test]
fn a_command_that_is_not_on_path_says_what_to_install() {
    let up = common::start();
    let out = run_command(&up, &["ssoxy-no-such-tool"]).output().unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("could not find ssoxy-no-such-tool") && stderr.contains(".cmd"),
        "{stderr}"
    );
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = BufReader::new(ssoxy.stdout.take().unwrap());
    for _ in 0..probes {
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "SLEEPING");
    }
    // TerminateProcess or SIGKILL, as an MCP host stops a server. The probes share ssoxy's stdin, a
    // pipe that takes writes until its last reader is gone. Not its stdout, which ssoxy copies
    // from a pipe of its own (ADR 0016).
    let mut stdin = ssoxy.stdin.take().unwrap();
    ssoxy.kill().unwrap();
    ssoxy.wait().unwrap();
    let since = std::time::Instant::now();
    while std::io::Write::write_all(&mut stdin, b"\n").is_ok() {
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "the command outlived ssoxy"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(stdout.read_to_end(&mut Vec::new()));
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
    // cmd starts the probe in the background and exits at once. The probe holds ssoxy's stdout,
    // which Windows hands every process ssoxy starts, so the pipe stays open until the probe ends,
    // 5 s on.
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

/// ssoxy's local URLs in what the command prints, on stdout and on stderr, show as the site's.
#[test]
fn the_command_s_output_names_the_site() {
    let up = common::start();
    #[cfg(windows)]
    let command = ["cmd", "/d", "/c", "(echo {url}/a)&(echo {url}/b 1>&2)"];
    #[cfg(unix)]
    let command = ["sh", "-c", "echo {url}/a; echo {url}/b >&2"];
    let out = run_command(&up, &command).output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_eq!(stdout(&out).trim_end(), format!("{}/a", up.origin()));
    let err = stderr(&out);
    assert!(err.contains(&format!("{}/b", up.origin())), "{err}");
    // The fake site is on loopback too: every loopback URL left is the site's.
    let all = stdout(&out) + &err;
    for (at, _) in all.match_indices("http://127.0.0.1:") {
        assert!(all[at..].starts_with(&up.origin()), "{all}");
    }
}

/// A command whose stdout and stderr go to the same pipe (`2>&1`) writes both to one pipe of
/// ssoxy's, so its lines keep their order.
#[test]
fn keeps_the_order_of_stdout_and_stderr_on_one_pipe() {
    use std::io::Read;
    let up = common::start();
    #[cfg(windows)]
    let command = [
        "cmd",
        "/d",
        "/c",
        "for /l %i in (1,1,50) do @((echo out%i)&(echo err%i 1>&2))",
    ];
    #[cfg(unix)]
    let command = [
        "sh",
        "-c",
        "i=1; while [ $i -le 50 ]; do echo out$i; echo err$i >&2; i=$((i+1)); done",
    ];
    let (mut read, write) = std::io::pipe().unwrap();
    let mut cmd = run_command(&up, &command);
    cmd.stdout(write.try_clone().unwrap()).stderr(write);
    let mut ssoxy = cmd.spawn().unwrap();
    drop(cmd);
    let mut all = String::new();
    read.read_to_string(&mut all).unwrap();
    assert!(ssoxy.wait().unwrap().success(), "{all}");
    let lines: Vec<_> = all
        .lines()
        .map(str::trim_end)
        .filter(|l| l.starts_with("out") || l.starts_with("err"))
        .collect();
    let want: Vec<_> = (1..=50)
        .flat_map(|i| [format!("out{i}"), format!("err{i}")])
        .collect();
    assert_eq!(lines, want);
}

/// The URL in a tool call, under ssoxy run with `flags`, as the command got it, `http://` left out.
fn tool_call_url(up: &common::FakeUpstream, flags: &[&str]) -> String {
    use std::io::Write;
    let me = std::env::current_exe().unwrap();
    let command = [
        me.to_str().unwrap(),
        "--exact",
        "prints_what_it_reads",
        "--ignored",
        "--nocapture",
    ];
    let mut ssoxy = run_command_with(up, flags, &command)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let call = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"get","arguments":{{"url":"{}/x"}}}}}}"#,
        up.origin()
    );
    let mut stdin = ssoxy.stdin.take().unwrap();
    writeln!(stdin, "{call}").unwrap();
    drop(stdin);
    let out = ssoxy.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let got = stdout(&out);
    let line = got
        .lines()
        .find(|l| l.contains("tools/call"))
        .unwrap_or_else(|| panic!("no tool call in {got:?}"));
    let got: serde_json::Value = serde_json::from_str(line).unwrap();
    got["params"]["arguments"]["url"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// With `--mcp`, a link the host got as the site's, passed back in a tool's arguments, reaches the
/// server as ssoxy's: the server's call goes through ssoxy, not to the site with the token. Without
/// it, the command reads ssoxy's stdin as it is.
#[test]
fn an_mcp_server_gets_back_the_address_it_was_given() {
    let up = common::start();
    let site = format!("{}/x", up.origin().replace("http://", ""));
    let mapped = tool_call_url(&up, &["--mcp"]);
    assert!(
        mapped.starts_with("127.0.0.1:") && mapped.ends_with("/x"),
        "{mapped}"
    );
    assert_ne!(mapped, site, "the server got the site's URL");
    assert_eq!(tool_call_url(&up, &[]), site);
}

/// Without `--mcp`, what the command doesn't read of ssoxy's stdin stays there for what runs next,
/// such as the next lines of a `while read` loop.
#[test]
fn leaves_stdin_to_the_command() {
    use std::io::{Read, Write};
    let up = common::start();
    let (mut rest, mut lines) = std::io::pipe().unwrap();
    lines.write_all(b"1\n2\n").unwrap();
    drop(lines);
    #[cfg(windows)]
    let command = ["cmd", "/d", "/c", "exit 0"];
    #[cfg(unix)]
    let command = ["true"];
    let out = run_command(&up, &command)
        .stdin(rest.try_clone().unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let mut left = String::new();
    rest.read_to_string(&mut left).unwrap();
    assert_eq!(left, "1\n2\n");
}

/// The command of `an_mcp_server_gets_back_the_address_it_was_given`: prints each line it reads,
/// `http://` left out so that ssoxy's way out leaves it alone.
#[test]
#[ignore = "runs as the command of an_mcp_server_gets_back_the_address_it_was_given"]
fn prints_what_it_reads() {
    use std::io::BufRead;
    // Set only under ssoxy.
    if std::env::var_os("SSOXY_PROBE_URL").is_none() {
        return;
    }
    for line in std::io::stdin().lock().lines() {
        println!("{}", line.unwrap().replace("http://", ""));
    }
}

/// With `--no-rewrite`, what the command prints keeps ssoxy's local URLs.
#[test]
fn no_rewrite_leaves_the_output_as_it_is() {
    let up = common::start();
    #[cfg(windows)]
    let command = ["cmd", "/d", "/c", "echo {url}/a"];
    #[cfg(unix)]
    let command = ["sh", "-c", "echo {url}/a"];
    let out = run_command_with(&up, &["--no-rewrite"], &command)
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let got = stdout(&out);
    let got = got.trim_end();
    assert!(
        got.starts_with("http://127.0.0.1:") && got.ends_with("/a"),
        "{got}"
    );
    assert_ne!(
        got,
        format!("{}/a", up.origin()),
        "ssoxy rewrote the output"
    );
}

/// Something the command leaves running with its output open, as a CLI that starts a browser
/// may, doesn't keep ssoxy from exiting with the command.
#[test]
fn exits_with_the_command_while_what_it_left_still_writes() {
    let up = common::start();
    #[cfg(windows)]
    let command = [
        "cmd",
        "/d",
        "/c",
        "start /b ping -n 6 127.0.0.1 & echo done",
    ];
    #[cfg(unix)]
    let command = ["sh", "-c", "(sleep 1; echo later; sleep 4) & echo done"];
    let since = Instant::now();
    let status = run_command(&up, &command)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    assert!(
        since.elapsed() < Duration::from_secs(3),
        "ssoxy waited {:?} for what the command left running",
        since.elapsed()
    );
}

/// All the command printed reaches a reader that takes its time, though the command has long
/// exited.
#[test]
fn a_slow_reader_gets_all_the_command_printed() {
    let up = common::start();
    let me = std::env::current_exe().unwrap();
    let command = [
        me.to_str().unwrap(),
        "--exact",
        "prints_a_lot",
        "--ignored",
        "--nocapture",
    ];
    let ssoxy = run_command(&up, &command)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The command is done well before this, and ssoxy holds what it printed.
    std::thread::sleep(Duration::from_secs(2));
    let out = ssoxy.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let all = format!("{}END", "x".repeat(1_000_000));
    assert!(
        stdout(&out).contains(&all),
        "got {} bytes",
        out.stdout.len()
    );
}

/// All the command printed reaches a reader that reads slowly but steadily, as `| less` does,
/// though that takes far longer than ssoxy goes on reading after the command exits.
#[test]
fn a_steady_slow_reader_gets_all_the_command_printed() {
    use std::io::Read;
    let up = common::start();
    let me = std::env::current_exe().unwrap();
    let command = [
        me.to_str().unwrap(),
        "--exact",
        "prints_a_lot",
        "--ignored",
        "--nocapture",
    ];
    // More than ssoxy holds, so much of it still waits in the command's pipe as it exits, and takes
    // the reader longer than ssoxy goes on reading after that.
    let bytes = 4 << 20;
    let mut ssoxy = run_command(&up, &command)
        .env("SSOXY_TEST_BYTES", bytes.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdout = ssoxy.stdout.take().unwrap();
    let (mut got, mut chunk) = (Vec::new(), vec![0; 64 * 1024]);
    loop {
        std::thread::sleep(Duration::from_millis(50));
        match stdout.read(&mut chunk).unwrap() {
            0 => break,
            n => got.extend_from_slice(&chunk[..n]),
        }
    }
    assert!(ssoxy.wait().unwrap().success());
    let all = format!("{}END", "x".repeat(bytes));
    assert!(
        String::from_utf8_lossy(&got).contains(&all),
        "got {} bytes",
        got.len()
    );
}

/// The command of the slow reader tests: `SSOXY_TEST_BYTES` of `x`, a million by default, then
/// `END`, into a pipe as large as Linux allows.
#[test]
#[ignore = "runs as the command of the slow reader tests"]
fn prints_a_lot() {
    use std::io::Write;
    // Set only under ssoxy.
    if std::env::var_os("SSOXY_PROBE_URL").is_none() {
        return;
    }
    let bytes = std::env::var("SSOXY_TEST_BYTES").map_or(1_000_000, |n| n.parse().unwrap());
    // The largest pipe a user may ask Linux for, so that more of it still waits there as it exits.
    #[cfg(target_os = "linux")]
    // SAFETY: a plain fcntl on stdout, a pipe from ssoxy.
    unsafe {
        libc::fcntl(1, libc::F_SETPIPE_SZ, 1 << 20)
    };
    let mut out = std::io::stdout().lock();
    out.write_all(&vec![b'x'; bytes]).unwrap();
    out.write_all(b"END\n").unwrap();
}

/// When only the command's output is on a terminal, Ctrl-Z stops ssoxy with the command, once what
/// the command wrote as it stopped, a full-screen program putting the terminal back, has reached the
/// terminal; and only once the command stopped.
#[cfg(unix)]
#[test]
fn ctrl_z_lets_the_command_put_the_terminal_back_first() {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    let up = common::start();
    let (mut terminal, programs) = new_terminal();
    let me = std::env::current_exe().unwrap();
    let command = [
        me.to_str().unwrap(),
        "--exact",
        "puts_the_terminal_back_and_stops",
        "--ignored",
        "--nocapture",
    ];
    let mut cmd = run_command(&up, &command);
    // A job of its own, as a shell starts it, which the shell could continue.
    cmd.stdout(programs).stderr(Stdio::null()).process_group(0);
    let mut ssoxy = cmd.spawn().unwrap();
    drop(cmd);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut chunk = [0; 4096];
        while let Ok(n @ 1..) = terminal.read(&mut chunk) {
            if tx.send(chunk[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut shown = String::new();
    while !shown.contains("READY")
        && let Ok(chunk) = rx.recv_timeout(Duration::from_secs(10))
    {
        shown.push_str(&String::from_utf8_lossy(&chunk));
    }
    let job = ssoxy.id() as libc::pid_t;
    let stopped = || {
        let mut status = 0;
        // SAFETY: `status` is a valid int; WNOHANG returns at once.
        let pid = unsafe { libc::waitpid(job, &mut status, libc::WUNTRACED | libc::WNOHANG) };
        pid == job && libc::WIFSTOPPED(status)
    };
    // A stop signal to ssoxy alone, while the command runs on, doesn't stop ssoxy: it would stop
    // relaying the output of a command that goes on writing.
    // SAFETY: a plain call with no pointers.
    unsafe { libc::kill(job, libc::SIGTSTP) };
    std::thread::sleep(Duration::from_millis(500));
    assert!(!stopped(), "ssoxy stopped while the command ran on");
    // What the terminal sends its foreground job on Ctrl-Z.
    // SAFETY: a plain call with no pointers.
    unsafe { libc::kill(-job, libc::SIGTSTP) };
    let since = Instant::now();
    while !stopped() {
        assert!(
            since.elapsed() < Duration::from_secs(10),
            "ssoxy did not stop"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    while let Ok(chunk) = rx.recv_timeout(Duration::from_millis(300)) {
        shown.push_str(&String::from_utf8_lossy(&chunk));
    }
    // SAFETY: a plain call with no pointers.
    unsafe { libc::kill(-job, libc::SIGKILL) };
    let _ = ssoxy.wait();
    assert!(shown.contains("PUT BACK"), "{shown:?}");
}

/// The command of `ctrl_z_lets_the_command_put_the_terminal_back_first`: on Ctrl-Z, what a
/// full-screen program does, it writes to the terminal and stops itself.
#[cfg(unix)]
#[test]
#[ignore = "runs as the command of ctrl_z_lets_the_command_put_the_terminal_back_first"]
fn puts_the_terminal_back_and_stops() {
    extern "C" fn stop(_: libc::c_int) {
        let back = b"PUT BACK\n";
        // SAFETY: write and raise are async-signal-safe, and `back` is static.
        unsafe {
            libc::write(1, back.as_ptr().cast(), back.len());
            libc::raise(libc::SIGSTOP);
        }
    }
    // Set only under ssoxy.
    if std::env::var_os("SSOXY_PROBE_URL").is_none() {
        return;
    }
    let stop = stop as extern "C" fn(libc::c_int);
    // SAFETY: the handler calls only async-signal-safe functions.
    unsafe { libc::signal(libc::SIGTSTP, stop as libc::sighandler_t) };
    println!("READY");
    std::thread::sleep(Duration::from_secs(30));
}

/// A terminal of the test's own, standing in for the user's: a process started on it leads a
/// session with it as its controlling terminal, stdin, stdout and stderr, as a terminal emulator
/// starts a shell.
#[cfg(unix)]
struct Terminal {
    /// The emulator's end: what is typed goes in.
    keys: std::fs::File,
    /// The programs' end.
    programs: std::fs::File,
    /// What it showed so far.
    shown: std::sync::Arc<std::sync::Mutex<String>>,
}

#[cfg(unix)]
impl Terminal {
    fn new() -> Self {
        use std::io::Read;
        let (keys, programs) = new_terminal();
        let shown = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let (mut screen, into) = (keys.try_clone().unwrap(), shown.clone());
        // Read as an emulator would: on macOS a program can't exit until what it wrote was read.
        std::thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(n @ 1..) = screen.read(&mut chunk) {
                let text = String::from_utf8_lossy(&chunk[..n]);
                into.lock().unwrap().push_str(&text);
            }
        });
        Self {
            keys,
            programs,
            shown,
        }
    }

    /// Starts `cmd` on it, leading a session.
    fn start(&self, mut cmd: Command) -> Child {
        use std::os::unix::process::CommandExt;
        let end = || self.programs.try_clone().unwrap();
        cmd.stdin(end()).stdout(end()).stderr(end());
        // SAFETY: setsid and ioctl are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        cmd.spawn().unwrap()
    }

    /// Waits up to 10 s for `want` to show; past that, kills `leader` and fails the test.
    fn wait_for(&self, want: &str, leader: &mut Child) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.shown().contains(want) {
            if Instant::now() > deadline {
                let _ = leader.kill();
                panic!("{want:?} did not show: {:?}", self.shown());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn shown(&self) -> String {
        self.shown.lock().unwrap().clone()
    }

    /// `what`, and what the terminal showed by the time a test fails on it.
    fn after<'a>(&'a self, what: &'a str) -> impl std::fmt::Display + 'a {
        std::fmt::from_fn(move |f| write!(f, "{what}; the terminal showed {:?}", self.shown()))
    }

    fn type_keys(&mut self, keys: &[u8]) {
        use std::io::Write;
        self.keys.write_all(keys).unwrap();
    }

    fn resize(&self, rows: u16, cols: u16) {
        use std::os::fd::AsRawFd;
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: `size` outlives the call that reads it.
        assert_eq!(
            unsafe { libc::ioctl(self.keys.as_raw_fd(), libc::TIOCSWINSZ, &size) },
            0
        );
    }

    /// Its input, output and local modes, read through the emulator's end: once the session's
    /// leader exits, macOS revokes the programs' end.
    fn modes(&self) -> (libc::tcflag_t, libc::tcflag_t, libc::tcflag_t) {
        use std::os::fd::AsRawFd;
        let mut t = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr fills `t`, checked before it is read.
        let t = unsafe {
            assert_eq!(libc::tcgetattr(self.keys.as_raw_fd(), t.as_mut_ptr()), 0);
            t.assume_init()
        };
        (t.c_iflag, t.c_oflag, t.c_lflag)
    }
}

/// `cmd`, its environment aside, as a line of `sh`.
#[cfg(unix)]
fn shell_line(cmd: &Command) -> String {
    std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(|arg| format!("'{}'", arg.to_str().unwrap().replace('\'', r"'\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// A shell with job control, as the user's, running `script` on `terminal`. It isn't interactive,
/// so it leaves the terminal's modes as a job left them, for the test to see. macOS's bash 3.2
/// learns that a job stopped only when interactive (its `waitchld` asks `waitpid` for `WUNTRACED`
/// only then), so there it is, and it puts back the modes itself when a job stops or dies of a
/// signal.
#[cfg(unix)]
fn job_control_shell(terminal: &Terminal, script: &str) -> Child {
    let mut bash = Command::new("bash");
    if cfg!(target_os = "macos") {
        bash.args(["--norc", "-i", "-c", script])
            .env("BASH_SILENCE_DEPRECATION_WARNING", "1");
    } else {
        bash.args(["-m", "-c", script]);
    }
    bash.env("SSOXY_NOTIFY", "never").env("SSOXY_ASK", "never");
    terminal.start(bash)
}

/// A command run from a terminal gets one of its own, of the same size: what it sets there, such
/// as `stty -echo -icanon` left behind, stays there, and the user's terminal is as it was once
/// ssoxy exits.
#[cfg(unix)]
#[test]
fn a_command_run_from_a_terminal_gets_one_of_its_own() {
    let up = common::start();
    let terminal = Terminal::new();
    terminal.resize(33, 77);
    let before = terminal.modes();
    let script = r#"stty -echo -icanon; [ -t 0 ] && echo "own $(stty size) $SSOXY_PROBE_URL/a""#;
    let mut ssoxy = terminal.start(run_command(&up, &["sh", "-c", script]));
    terminal.wait_for(&format!("own 33 77 {}/a", up.origin()), &mut ssoxy);
    let (status, _) = exits_within_10s(&mut ssoxy, "the command's exit");
    assert!(status.success(), "{:?}", terminal.shown());
    assert_eq!(terminal.modes(), before);
}

/// The command's terminal follows the user's size, and the command hears of it.
#[cfg(unix)]
#[test]
fn a_terminal_of_its_own_follows_the_user_s_size() {
    let up = common::start();
    let terminal = Terminal::new();
    let script =
        r#"trap 'echo "size $(stty size)"' WINCH; echo READY; while :; do sleep 0.1; done"#;
    let mut ssoxy = terminal.start(run_command(&up, &["sh", "-c", script]));
    terminal.wait_for("READY", &mut ssoxy);
    terminal.resize(50, 132);
    terminal.wait_for("size 50 132", &mut ssoxy);
    let _ = ssoxy.kill();
    let _ = ssoxy.wait();
}

/// On a terminal of its own, Ctrl-Z stops the command, and ssoxy with it, the user's terminal put
/// back for the shell; `fg` continues both; Ctrl-C ends the command and ssoxy dies of it, with the
/// terminal put back again.
#[cfg(unix)]
#[test]
fn ctrl_z_fg_and_ctrl_c_on_a_terminal_of_its_own() {
    let up = common::start();
    let mut terminal = Terminal::new();
    let before = terminal.modes();
    let ssoxy = shell_line(&run_command(&up, &[STOPPABLE_SH, "-c", UNTIL_SIGINT]));
    // `fg` last: after a job dies of SIGINT, bash 5 stops the list and bash 3.2 goes on, each with
    // a status of its own, but neither ends well.
    let script = format!(
        r#"before=$(stty -g); {ssoxy}; echo "STOPPED $?"; [ "$(stty -g)" = "$before" ] && echo "MODES BACK"; fg"#
    );
    let mut shell = job_control_shell(&terminal, &script);
    terminal.wait_for("READY", &mut shell);
    terminal.type_keys(b"\x1a");
    terminal.wait_for(&format!("STOPPED {}", 128 + libc::SIGTSTP), &mut shell);
    terminal.wait_for("MODES BACK", &mut shell);
    // Not the command line `fg` shows, which names it too.
    terminal.wait_for("CONTINUED\r\n", &mut shell);
    terminal.type_keys(b"\x03");
    let (status, _) = exits_within_10s(&mut shell, terminal.after("Ctrl-C"));
    assert!(!status.success(), "{:?}", terminal.shown());
    assert_eq!(terminal.modes(), before);
}

/// Waits up to 10 s until `terminal` is raw, as ssoxy makes it in front; past that, kills `leader`
/// and fails the test.
#[cfg(unix)]
fn wait_until_raw(terminal: &Terminal, leader: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while terminal.modes().2 & libc::ISIG != 0 {
        if Instant::now() > deadline {
            let _ = leader.kill();
            panic!("the terminal didn't turn raw: {:?}", terminal.shown());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// On a terminal of its own, after a Ctrl-Z, `bg` runs the command on in the background, its output
/// shown and the user's terminal left to the shell; `fg` gives ssoxy the keys again.
#[cfg(unix)]
#[test]
fn bg_and_fg_on_a_terminal_of_its_own() {
    let up = common::start();
    let mut terminal = Terminal::new();
    let before = terminal.modes();
    let ssoxy = shell_line(&run_command(&up, &[STOPPABLE_SH, "-c", UNTIL_SIGINT]));
    let script = format!(
        r#"{ssoxy}; echo "STOPPED $?"; bg; sleep 1; echo "STILL IN THE BACKGROUND"; sleep 1; fg"#
    );
    let mut shell = job_control_shell(&terminal, &script);
    terminal.wait_for("READY", &mut shell);
    terminal.type_keys(b"\x1a");
    terminal.wait_for("STILL IN THE BACKGROUND", &mut shell);
    let shown = terminal.shown();
    // Not the command line `bg` shows, which names it too. The command's terminal ends the line
    // with "\r\n", which the user's, out of raw mode, makes "\r\r\n".
    let continued = shown.find("CONTINUED\r");
    assert!(
        continued.is_some_and(|at| at < shown.find("STILL IN THE BACKGROUND").unwrap()),
        "{shown:?}"
    );
    assert_eq!(terminal.modes(), before);
    wait_until_raw(&terminal, &mut shell);
    terminal.type_keys(b"\x03");
    let (status, _) = exits_within_10s(&mut shell, terminal.after("Ctrl-C"));
    assert!(!status.success(), "{:?}", terminal.shown());
    assert_eq!(terminal.modes(), before);
}

/// `kill %1` ends a stopped ssoxy job: the shell continues ssoxy, which passes the SIGTERM on and
/// continues the command, there in a job of its own.
#[cfg(unix)]
#[test]
fn kill_ends_a_stopped_job_on_a_terminal_of_its_own() {
    let up = common::start();
    let mut terminal = Terminal::new();
    let before = terminal.modes();
    let command = r#"trap "echo TERMINATED; exit 3" TERM; echo READY; while :; do sleep 0.1; done"#;
    let ssoxy = shell_line(&run_command(&up, &[STOPPABLE_SH, "-c", command]));
    // bash's `wait` skips a job it still takes for stopped: `kill -0` sees ssoxy go.
    let script = format!(
        r#"{ssoxy}; echo "STOPPED $?"; pid=$(jobs -p %1); kill %1; while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done; echo "ALL DONE""#
    );
    let mut shell = job_control_shell(&terminal, &script);
    terminal.wait_for("READY", &mut shell);
    terminal.type_keys(b"\x1a");
    terminal.wait_for("ALL DONE", &mut shell);
    let shown = terminal.shown();
    // Not the command line the shell may show, which names it too.
    let terminated = shown.find("TERMINATED\r");
    assert!(
        terminated.is_some_and(|at| at < shown.find("ALL DONE").unwrap()),
        "{shown:?}"
    );
    let (status, _) = exits_within_10s(&mut shell, terminal.after("the script's end"));
    assert!(status.success(), "{:?}", terminal.shown());
    assert_eq!(terminal.modes(), before);
}

/// ssoxy's pid, once the command, run as `echo "SSOXY $(ps -o ppid= -p $PPID) READY"; …`, shows it:
/// ssoxy is the parent of the command's session leader.
#[cfg(unix)]
fn ssoxy_pid(terminal: &Terminal, leader: &mut Child) -> libc::pid_t {
    terminal.wait_for(" READY", leader);
    let shown = terminal.shown();
    shown
        .split("SSOXY ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {shown:?}"))
}

/// Stopped from elsewhere, with a SIGSTOP, ssoxy can't put the terminal back first: the shell puts
/// back its own modes, as an interactive one does, and `fg` makes the terminal raw again.
#[cfg(unix)]
#[test]
fn fg_after_a_stop_from_elsewhere_on_a_terminal_of_its_own() {
    let up = common::start();
    let mut terminal = Terminal::new();
    let before = terminal.modes();
    let command = format!(r#"echo "SSOXY $(ps -o ppid= -p $PPID) READY"; {UNTIL_SIGINT}"#);
    let ssoxy = shell_line(&run_command(&up, &[STOPPABLE_SH, "-c", &command]));
    let script = format!(r#"before=$(stty -g); {ssoxy}; echo "STOPPED $?"; stty "$before"; fg"#);
    let mut shell = job_control_shell(&terminal, &script);
    let pid = ssoxy_pid(&terminal, &mut shell);
    // SAFETY: a plain call with no pointers.
    unsafe { libc::kill(pid, libc::SIGSTOP) };
    terminal.wait_for(&format!("STOPPED {}", 128 + libc::SIGSTOP), &mut shell);
    wait_until_raw(&terminal, &mut shell);
    terminal.type_keys(b"\x03");
    let (status, _) = exits_within_10s(&mut shell, terminal.after("Ctrl-C"));
    assert!(!status.success(), "{:?}", terminal.shown());
    assert_eq!(terminal.modes(), before);
}

/// Stopped from elsewhere, then sent to the background with `bg`, ssoxy exits with the command and
/// leaves the terminal to the shell in front, where setting its modes would stop ssoxy.
#[cfg(unix)]
#[test]
fn bg_after_a_stop_from_elsewhere_ssoxy_exits_with_the_command() {
    let up = common::start();
    let terminal = Terminal::new();
    let before = terminal.modes();
    let command = r#"echo "SSOXY $(ps -o ppid= -p $PPID) READY"; sleep 1"#;
    let ssoxy = shell_line(&run_command(&up, &["sh", "-c", command]));
    // bash's `wait` skips a job it still takes for stopped: `kill -0` sees ssoxy go.
    let script = format!(
        r#"before=$(stty -g); {ssoxy}; echo "STOPPED $?"; stty "$before"; pid=$(jobs -p %1); bg; while kill -0 "$pid" 2>/dev/null; do sleep 0.1; done; echo "ALL DONE""#
    );
    let mut shell = job_control_shell(&terminal, &script);
    let pid = ssoxy_pid(&terminal, &mut shell);
    // SAFETY: a plain call with no pointers.
    unsafe { libc::kill(pid, libc::SIGSTOP) };
    terminal.wait_for("ALL DONE", &mut shell);
    let (status, _) = exits_within_10s(&mut shell, terminal.after("the script's end"));
    assert!(status.success(), "{:?}", terminal.shown());
    assert_eq!(terminal.modes(), before);
}

/// On a terminal of its own, a SIGINT sent to ssoxy from elsewhere goes on to the command alone:
/// ssoxy dies of it as the command did, and the script that runs ssoxy goes on, as after a
/// `kill -INT` of the command without ssoxy.
#[cfg(unix)]
#[test]
fn a_sigint_from_elsewhere_reaches_the_command_alone() {
    let up = common::start();
    let terminal = Terminal::new();
    let command = r#"echo "SSOXY $(ps -o ppid= -p $PPID) READY"; exec sleep 30"#;
    let ssoxy = shell_line(&run_command(&up, &["sh", "-c", command]));
    let mut sh = Command::new("sh");
    sh.args(["-c", &format!(r#"{ssoxy}; echo "SCRIPT WENT ON $?""#)])
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never");
    let mut script = terminal.start(sh);
    let ssoxy = ssoxy_pid(&terminal, &mut script);
    // SAFETY: a plain call with no pointers.
    unsafe { libc::kill(ssoxy, libc::SIGINT) };
    terminal.wait_for(
        &format!("SCRIPT WENT ON {}", 128 + libc::SIGINT),
        &mut script,
    );
    let (status, _) = exits_within_10s(&mut script, "the script's end");
    assert!(status.success(), "{:?}", terminal.shown());
}

/// ssoxy out of the terminal's front, in the background or under `timeout` in a script, which runs
/// it in a process group of its own, leaves the terminal alone, where taking it would stop ssoxy:
/// the command gets the terminal for its output only.
#[cfg(unix)]
#[test]
fn out_of_the_terminal_s_front_ssoxy_leaves_it_alone() {
    let up = common::start();
    let terminal = Terminal::new();
    let before = terminal.modes();
    let in_background = shell_line(&run_command(&up, &["sh", "-c", "echo RAN"]));
    let under_timeout = shell_line(&run_command(&up, &["sh", "-c", "echo UNDER WAY; sleep 1"]));
    // `set +m`, as in a script: `timeout` leaves the shell's job, which is in front. macOS has no
    // `timeout`; perl does what it does with the process group.
    let script = format!(
        r#"command -v timeout >/dev/null || timeout() {{ shift; perl -e 'setpgrp; exec @ARGV' -- "$@"; }}
{in_background} & wait $!; echo "IN THE BACKGROUND $?"
set +m; timeout 20 {under_timeout}; echo "UNDER TIMEOUT $?""#
    );
    let mut shell = job_control_shell(&terminal, &script);
    terminal.wait_for("IN THE BACKGROUND 0", &mut shell);
    terminal.wait_for("UNDER WAY", &mut shell);
    assert_eq!(terminal.modes(), before, "{:?}", terminal.shown());
    terminal.wait_for("UNDER TIMEOUT 0", &mut shell);
    let (status, _) = exits_within_10s(&mut shell, terminal.after("the script's end"));
    assert!(status.success(), "{:?}", terminal.shown());
    assert!(terminal.shown().contains("RAN\r\n"));
    assert_eq!(terminal.modes(), before);
}

/// Ctrl-C on the command's own terminal reaches the command alone; ssoxy passes it on to its job, so
/// that a script running ssoxy stops there, as it would without ssoxy.
#[cfg(unix)]
#[test]
fn ctrl_c_on_a_terminal_of_its_own_stops_the_script_that_runs_ssoxy() {
    use std::os::unix::process::ExitStatusExt;
    let up = common::start();
    let mut terminal = Terminal::new();
    let ssoxy = shell_line(&run_command(
        &up,
        &["sh", "-c", "echo READY; exec sleep 30"],
    ));
    let mut sh = Command::new("sh");
    sh.args(["-c", &format!("{ssoxy}; echo SCRIPT WENT ON")])
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never");
    let mut script = terminal.start(sh);
    terminal.wait_for("READY", &mut script);
    terminal.type_keys(b"\x03");
    let (status, _) = exits_within_10s(&mut script, "Ctrl-C");
    assert_eq!(
        status.signal(),
        Some(libc::SIGINT),
        "{:?}",
        terminal.shown()
    );
    assert!(!terminal.shown().contains("SCRIPT WENT ON"));
}

/// Returns the moment ssoxy makes `terminal` raw, which it does before it starts the command;
/// past 10 s, kills `leader` and fails the test.
#[cfg(unix)]
fn as_it_turns_raw(terminal: &Terminal, leader: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while terminal.modes().2 & libc::ISIG != 0 {
        if Instant::now() > deadline {
            let _ = leader.kill();
            panic!("the terminal didn't turn raw: {:?}", terminal.shown());
        }
        std::thread::yield_now();
    }
}

/// A Ctrl-C typed as ssoxy starts the command on a terminal of its own reaches the command: ssoxy
/// passes on the keys only once the command runs there. Before, a Ctrl-C passed on while the
/// command's process looked for `sleep` on the PATH, still with ssoxy's SIGINT handler, was lost.
/// A long PATH makes that look take a while.
#[cfg(unix)]
#[test]
fn a_ctrl_c_typed_as_the_command_starts_reaches_it() {
    use std::os::unix::process::ExitStatusExt;
    let up = common::start();
    let mut terminal = Terminal::new();
    let mut ssoxy = run_command(&up, &["sleep", "30"]);
    let path = std::env::var("PATH").unwrap();
    let missing = (0..10_000).map(|n| format!("/n/{n}"));
    ssoxy.env("PATH", missing.chain([path]).collect::<Vec<_>>().join(":"));
    let mut ssoxy = terminal.start(ssoxy);
    as_it_turns_raw(&terminal, &mut ssoxy);
    terminal.type_keys(b"\x03");
    let (status, _) = exits_within_10s(&mut ssoxy, terminal.after("Ctrl-C"));
    assert_eq!(status.signal(), Some(libc::SIGINT), "{status}");
}

/// A resize as ssoxy starts the command on a terminal of its own reaches the command's terminal,
/// though it may land before ssoxy listens for resizes.
#[cfg(unix)]
#[test]
fn a_resize_as_the_command_starts_reaches_its_terminal() {
    let up = common::start();
    let terminal = Terminal::new();
    terminal.resize(24, 80);
    let script = r#"until [ "$(stty size)" = "50 132" ]; do sleep 0.05; done; echo RESIZED"#;
    let mut ssoxy = terminal.start(run_command(&up, &["sh", "-c", script]));
    as_it_turns_raw(&terminal, &mut ssoxy);
    terminal.resize(50, 132);
    terminal.wait_for("RESIZED", &mut ssoxy);
    let _ = exits_within_10s(&mut ssoxy, "the command's exit");
}

/// ssoxy in the background of a terminal, its output on it: under `stty tostop` the command's
/// output still shows, and when ssoxy finds the terminal resized, as on a SIGCONT, it tells its own
/// job, not the job in front.
#[cfg(unix)]
#[test]
fn in_the_background_ssoxy_shows_the_output_and_leaves_the_job_in_front_alone() {
    let up = common::start();
    let terminal = Terminal::new();
    let command = [
        "sh",
        "-c",
        "echo STARTED; sleep 2; echo FROM THE BACKGROUND",
    ];
    let ssoxy = shell_line(&run_command_with(&up, &["--quiet"], &command));
    let me = std::env::current_exe().unwrap();
    let mut counter = Command::new(me);
    counter.args(["--exact", "counts_sigwinch", "--ignored", "--nocapture"]);
    let counter = shell_line(&counter);
    let script = format!(
        r#"stty tostop; {ssoxy} </dev/null & echo "IN THE BACKGROUND $!"; SSOXY_TEST_COUNT_SIGWINCH=1 {counter}; wait"#
    );
    let mut shell = job_control_shell(&terminal, &script);
    // ssoxy follows the size once the command has started.
    terminal.wait_for("STARTED", &mut shell);
    terminal.wait_for("COUNTING", &mut shell);
    let shown = terminal.shown();
    let ssoxy: libc::pid_t = shown
        .split("IN THE BACKGROUND ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or_else(|| panic!("no pid in {shown:?}"));
    terminal.resize(50, 132);
    // SAFETY: a plain call with no pointers.
    unsafe { libc::kill(ssoxy, libc::SIGCONT) };
    terminal.wait_for("FROM THE BACKGROUND", &mut shell);
    terminal.wait_for("SIGWINCH ", &mut shell);
    let _ = shell.wait();
    assert!(
        terminal.shown().contains("SIGWINCH 1\r"),
        "{:?}",
        terminal.shown()
    );
}

/// The job in front of `in_the_background_ssoxy_shows_the_output_and_leaves_the_job_in_front_alone`:
/// counts the SIGWINCHes it gets in 3 s.
#[cfg(unix)]
#[test]
#[ignore = "runs in front of in_the_background_ssoxy_shows_the_output_and_leaves_the_job_in_front_alone"]
fn counts_sigwinch() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    extern "C" fn count(_: libc::c_int) {
        COUNT.fetch_add(1, Ordering::Relaxed);
    }
    if std::env::var_os("SSOXY_TEST_COUNT_SIGWINCH").is_none() {
        return;
    }
    let count = count as extern "C" fn(libc::c_int);
    // SAFETY: the handler only adds to an atomic.
    unsafe { libc::signal(libc::SIGWINCH, count as libc::sighandler_t) };
    println!("COUNTING");
    std::thread::sleep(Duration::from_secs(3));
    println!("SIGWINCH {}", COUNT.load(Ordering::Relaxed));
}

/// A process the command left running that writes all the time doesn't keep ssoxy either, with a
/// reader that keeps up.
#[test]
fn exits_with_the_command_while_what_it_left_writes_all_the_time() {
    let up = common::start();
    let me = std::env::current_exe().unwrap();
    let command = [
        me.to_str().unwrap(),
        "--exact",
        "leaves_a_process_that_writes_all_the_time",
        "--ignored",
        "--nocapture",
    ];
    let mut ssoxy = run_command(&up, &command)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut out = ssoxy.stdout.take().unwrap();
    std::thread::spawn(move || std::io::copy(&mut out, &mut std::io::sink()));
    let (status, took) = exits_within_10s(&mut ssoxy, "the command's exit");
    assert!(status.success());
    assert!(
        took < Duration::from_secs(5),
        "ssoxy waited {took:?} for what the command left running"
    );
}

/// A stop signal ends ssoxy though whoever reads its output stopped reading and keeps it open, as an
/// MCP host that stops its server may.
#[cfg(unix)]
#[test]
fn a_stop_signal_ends_ssoxy_though_its_reader_stopped_reading() {
    let up = common::start();
    let mut ssoxy = run_command(&up, &["yes"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // `yes` has long filled the pipe that nothing reads.
    std::thread::sleep(Duration::from_secs(1));
    unsafe { libc::kill(ssoxy.id() as i32, libc::SIGTERM) };
    let (status, took) = exits_within_10s(&mut ssoxy, "SIGTERM");
    assert_eq!(status.code(), Some(128 + libc::SIGTERM), "{status:?}");
    assert!(took < Duration::from_secs(3), "ssoxy took {took:?}");
}

/// The command `exits_with_the_command_while_what_it_left_writes_all_the_time` runs: it starts a
/// copy of itself that writes until nothing reads it, and exits.
#[test]
#[ignore = "runs as the command of exits_with_the_command_while_what_it_left_writes_all_the_time"]
fn leaves_a_process_that_writes_all_the_time() {
    use std::io::Write;
    // Set only under ssoxy.
    if std::env::var_os("SSOXY_PROBE_URL").is_none() {
        return;
    }
    if std::env::var_os("SSOXY_TEST_WRITER").is_some() {
        let mut out = std::io::stdout().lock();
        while out.write_all(&[b'y'; 64 * 1024]).is_ok() {}
        return;
    }
    let me = std::env::current_exe().unwrap();
    let writer = std::process::Command::new(me)
        .args(["--exact", "leaves_a_process_that_writes_all_the_time"])
        .args(["--ignored", "--nocapture"])
        .env("SSOXY_TEST_WRITER", "1")
        .spawn()
        .unwrap();
    // Not waited for: it outlives this process, which exits now.
    std::mem::forget(writer);
    println!("done");
}

/// A reader that stops reading (`| head`) ends a command that goes on writing, as without ssoxy.
#[cfg(unix)]
#[test]
fn a_reader_that_stops_stops_the_command() {
    use std::io::Read;
    let up = common::start();
    let mut ssoxy = run_command(&up, &["sh", "-c", "exec yes"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = ssoxy.stdout.take().unwrap();
    let mut some = [0; 4096];
    stdout.read_exact(&mut some).unwrap();
    drop(stdout);
    let (status, _) = exits_within_10s(&mut ssoxy, "its reader stopping");
    assert_eq!(status.code(), Some(128 + libc::SIGPIPE));
}
