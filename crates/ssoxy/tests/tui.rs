//! `ssoxy` with no command, and `ssoxy tui`, through the real binary with piped stdio, as a script
//! or an agent runs it: the dashboard never opens (ADR 0051), the help is what it was, and the
//! commands that keep running write the line the dashboard reads. Nothing here opens a terminal, a
//! browser or a window.
use serde_json::Value;
use ssoxy_core::testkit as common;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

fn ssoxy(home: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("SSOXY_HOME", home)
        .env("SSOXY_CONFIG", home.join("none.jsonc"))
        .env_remove("SSOXY_SHIM")
        .env("SSOXY_NO_OPEN", "1")
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never")
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

/// With no command and no terminal, `ssoxy` prints the help on stderr and exits 2, as it did before
/// the dashboard: the golden file is that help. The dashboard's own command is the one line added.
#[test]
fn no_command_in_a_pipe_prints_the_help_and_exits_2() {
    let home = tempfile::tempdir().unwrap();
    let out = ssoxy(home.path(), &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "{}", text(&out.stdout));
    // The program's name is `ssoxy.exe` on Windows.
    let help = text(&out.stderr).replace("ssoxy.exe", "ssoxy");
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/no_command_help.txt");
    if std::env::var_os("SSOXY_WRITE_GOLDEN").is_some() {
        std::fs::write(&file, &help).unwrap();
    }
    let want = std::fs::read_to_string(&file)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    assert!(
        want == help,
        "{} is out of date: run the tests with SSOXY_WRITE_GOLDEN=1 and look at the diff\n{help}",
        file.display()
    );
    // Nothing was written: the dashboard did not start, and a help is no command to log.
    assert!(!home.path().join("log.jsonl").exists());
}

/// `ssoxy tui` without a terminal is a usage error that says what to run instead, with the
/// envelope under `--json` (ADR 0038).
#[test]
fn tui_without_a_terminal_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    let out = ssoxy(home.path(), &["tui"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "{}", text(&out.stdout));
    let err = text(&out.stderr);
    assert!(
        err.contains("needs a terminal") && err.contains("ssoxy --help"),
        "{err}"
    );

    // `--json` is not a flag of a command that prints no data: a usage error, in the envelope.
    let out = ssoxy(home.path(), &["tui", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let envelope: Value = serde_json::from_slice(&out.stdout).expect("the envelope");
    assert_eq!(envelope["ok"], false);
    assert_eq!(envelope["error"]["code"], "invalid_input");
}

/// `ssoxy schema tui` is there for an agent that wants to know what it would do.
#[test]
fn schema_knows_the_command() {
    let home = tempfile::tempdir().unwrap();
    let out = ssoxy(home.path(), &["schema", "tui", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let envelope: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        envelope["data"]["commands"][0]["command"], "tui",
        "{envelope}"
    );
}

/// A command that keeps running writes a `running` line with its process id once it has begun, and
/// its ordinary line, with the same `at`, when it ends: what the dashboard's Services tab pairs.
#[test]
fn a_command_that_keeps_running_says_so_in_the_log() {
    let home = tempfile::tempdir().unwrap();
    let mcp = common::start_mcp();
    let url = format!("{}/mcp", mcp.origin());
    let mut child = Command::new(BIN)
        .args([
            "mcp",
            &url,
            "--method",
            "cookies",
            "--browser",
            "chrome",
            "--no-open",
        ])
        .args(["--seed-cookie", &format!("sid={}", common::SESSION_VALUE)])
        .env("SSOXY_HOME", home.path())
        .env("SSOXY_CONFIG", home.path().join("none.jsonc"))
        .env("SSOXY_NO_OPEN", "1")
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("spawn ssoxy mcp");
    let log = home.path().join("log.jsonl");
    let lines = |log: &Path| -> Vec<Value> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while lines(&log).is_empty() {
        assert!(Instant::now() < deadline, "no running line");
        std::thread::sleep(Duration::from_millis(50));
    }
    let running = lines(&log).remove(0);
    assert_eq!(running["event"], "mcp");
    assert_eq!(running["outcome"], "running");
    assert_eq!(running["command"], "mcp");
    assert_eq!(running["pid"], child.id());
    assert_eq!(
        running["host"].as_str().unwrap(),
        url::Url::parse(&url).unwrap().host_str().unwrap()
    );
    assert!(
        !std::fs::read_to_string(&log)
            .unwrap()
            .contains(common::SESSION_VALUE)
    );
    // The host closes stdin: the command ends, and writes its line.
    drop(child.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "did not exit");
        std::thread::sleep(Duration::from_millis(50));
    }
    let all = lines(&log);
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(all[1]["event"], "mcp");
    assert_eq!(all[1]["at"], running["at"]);
    assert_ne!(all[1]["outcome"], "running");
    assert!(all[1].get("pid").is_none());
}
