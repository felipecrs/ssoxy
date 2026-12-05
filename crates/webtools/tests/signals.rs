//! Ctrl-C or a SIGTERM ends `ssoxy-webtools mcp` at once, while its MCP host still holds stdin
//! open: the server's read of stdin must not keep the process alive.
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy-webtools");

/// `ssoxy-webtools mcp` on a run of its own (`dir` for its home, config, state and temporary
/// files), once it has answered `initialize`, so it listens for signals. Its stdin stays open
/// while the returned handle lives, as an MCP host's does.
fn mcp(dir: &Path, cmd: &mut Command) -> (Child, ChildStdin) {
    let config = dir.join("config.jsonc");
    // ssoxy's own browser, which starts only for a page: nothing reaches the extension.
    std::fs::write(&config, r#"{ "method": "cookies" }"#).unwrap();
    let mut child = cmd
        .args(["mcp", "--browser", "chrome"])
        .env("SSOXY_HOME", dir.join("home"))
        .env("SSOXY_CONFIG", &config)
        .env("SSOXY_STATE_DIR", dir.join("state"))
        .env("SSOXY_NO_OPEN", "1")
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never")
        .env("TMP", dir)
        .env("TEMP", dir)
        .env("TMPDIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18","capabilities":{{}},"clientInfo":{{"name":"test","version":"0"}}}}}}"#
    )
    .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert!(
        line.contains(r#""id":1"#),
        "no answer to initialize: {line:?}"
    );
    (child, stdin)
}

fn exits_within_5s(child: &mut Child, what: &str) -> ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if start.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            panic!("ssoxy-webtools mcp still ran 5 s after {what}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(unix)]
#[test]
fn a_signal_ends_the_mcp_server_with_stdin_open() {
    for signal in [libc::SIGINT, libc::SIGTERM] {
        let dir = tempfile::tempdir().unwrap();
        let (mut child, _stdin) = mcp(dir.path(), &mut Command::new(BIN));
        // SAFETY: a plain call with no pointers.
        unsafe { libc::kill(child.id() as i32, signal) };
        let status = exits_within_5s(&mut child, &format!("signal {signal}"));
        assert_eq!(status.code(), Some(128 + signal), "signal {signal}");
    }
}

#[cfg(windows)]
#[test]
fn ctrl_c_ends_the_mcp_server_with_stdin_open() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    // A process ignores Ctrl-C when its parent did, as a test runner may. One started from a
    // terminal does not, so neither does ssoxy-webtools here.
    // SAFETY: a plain call with no pointers.
    unsafe { windows::Win32::System::Console::SetConsoleCtrlHandler(None, false) }.unwrap();
    let dir = tempfile::tempdir().unwrap();
    // A console of its own, without a window, for the Ctrl-C.
    let mut cmd = Command::new(BIN);
    cmd.creation_flags(CREATE_NO_WINDOW);
    let (mut child, _stdin) = mcp(dir.path(), &mut cmd);
    let me = std::env::current_exe().unwrap();
    let typed = Command::new(me)
        .args(["--exact", "types_ctrl_c", "--ignored"])
        .env("SSOXY_TEST_CONSOLE_OF", child.id().to_string())
        .creation_flags(DETACHED_PROCESS)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(typed.success(), "could not type Ctrl-C: {typed}");
    let status = exits_within_5s(&mut child, "Ctrl-C");
    assert_eq!(status.code(), Some(130));
}

/// Types Ctrl-C into the console of the process `SSOXY_TEST_CONSOLE_OF` names, for
/// `ctrl_c_ends_the_mcp_server_with_stdin_open`. It starts with no console, to attach to that one.
#[cfg(windows)]
#[test]
#[ignore = "runs as a helper of ctrl_c_ends_the_mcp_server_with_stdin_open"]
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
