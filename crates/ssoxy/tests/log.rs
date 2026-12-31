//! `ssoxy log` and what commands write to the local log (ADR 0044), through the real binary with a
//! home of its own: nothing here starts a browser, asks anyone or opens a page.
use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        Home {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    fn ssoxy(&self, args: &[&str]) -> Output {
        Command::new(BIN)
            .args(args)
            .env("SSOXY_HOME", self.dir.path())
            .env_remove("SSOXY_CONFIG")
            .env_remove("SSOXY_SHIM")
            .env("SSOXY_NO_OPEN", "1")
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_ASK", "never")
            .stdin(Stdio::null())
            .output()
            .expect("spawn ssoxy")
    }

    fn log(&self) -> std::path::PathBuf {
        self.dir.path().join("log.jsonl")
    }

    /// The `data` of `ssoxy log --json args`.
    fn entries(&self, args: &[&str]) -> Value {
        let mut all = vec!["log", "--json"];
        all.extend(args);
        let out = self.ssoxy(&all);
        assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
        let got: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(got["ok"], true);
        got["data"].clone()
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn commands_write_one_line_each_and_the_reader_shows_them() {
    let home = Home::new();
    // An empty log is no error, and no log is written for reading it.
    assert_eq!(home.entries(&[])["entries"].as_array().unwrap().len(), 0);
    assert!(!home.log().exists());

    assert_eq!(
        home.ssoxy(&["allow", "add", "https://ok.example/p?token=SECRET"])
            .status
            .code(),
        Some(0)
    );
    // A site that isn't allowed: stopped at the gate, with a failure code, before any session.
    let run = home.ssoxy(&[
        "run",
        "https://nope.example/path?token=SECRET",
        "--no-open",
        "--",
        "ssoxy",
        "--version",
    ]);
    assert_eq!(run.status.code(), Some(1), "{}", text(&run.stderr));
    assert_eq!(home.ssoxy(&["allow", "list"]).status.code(), Some(0));
    assert_eq!(home.ssoxy(&["schema", "log"]).status.code(), Some(0));

    let file = std::fs::read_to_string(home.log()).unwrap();
    assert!(!file.contains("SECRET"), "{file}");
    let got = home.entries(&[]);
    let events: Vec<&str> = (got["entries"].as_array().unwrap().iter())
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    // `allow list`, `schema` and `log` read ssoxy's own state and write nothing.
    assert_eq!(events, ["allow", "run"], "{file}");
    let allow = &got["entries"][0];
    assert_eq!(allow["command"], "allow add");
    assert_eq!(allow["hosts"][0], "ok.example");
    assert_eq!(allow["outcome"], "done");
    let run = &got["entries"][1];
    assert_eq!(run["command"], "run");
    assert_eq!(run["host"], "nope.example");
    assert_eq!(run["outcome"], "needs_user");
    assert_eq!(run["error"], "site_not_allowed");
    assert_eq!(run["exit"], 1);
    assert!(run["duration_ms"].is_u64());
    assert_eq!(got["entries_total"], 2);
    assert_eq!(got["more"], false);

    // Filters and the table.
    let only = home.entries(&["--event", "run", "--host", "NOPE.example"]);
    assert_eq!(only["entries"].as_array().unwrap().len(), 1);
    assert_eq!(home.entries(&["--event", "tool"])["entries_total"], 0);
    assert_eq!(home.entries(&["--since", "1h"])["entries_total"], 2);
    assert_eq!(home.entries(&["--limit", "1"])["more"], true);
    let table = home.ssoxy(&["log"]);
    let table = text(&table.stdout);
    assert!(
        table.lines().next().unwrap().starts_with("AT (UTC)"),
        "{table}"
    );
    assert!(table.contains("needs_user (site_not_allowed)"), "{table}");
    assert!(!table.contains("SECRET"), "{table}");
}

#[test]
fn the_reader_tolerates_a_half_written_line_and_an_unknown_event() {
    let home = Home::new();
    std::fs::write(
        home.log(),
        concat!(
            r#"{"event":"from_a_newer_ssoxy","at":"2026-12-01T00:00:00Z","what":"?"}"#,
            "\n",
            r#"{"event":"run","at":"2026-12-02T0"#,
        ),
    )
    .unwrap();
    let out = home.ssoxy(&["log", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(got["data"]["entries"][0]["event"], "from_a_newer_ssoxy");
    assert_eq!(got["data"]["unreadable"], 1);
    assert_eq!(got["warnings"].as_array().unwrap().len(), 1);
    // A bad `--since` is a usage error.
    let out = home.ssoxy(&["log", "--since", "yesterday"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
}

#[test]
fn allow_logs_the_hosts_it_accepted_and_never_what_was_typed() {
    let home = Home::new();
    std::fs::write(
        home.dir.path().join("config.jsonc"),
        r#"{ "sites": { "mysite": { "url": "https://app.example.org/x" } } }"#,
    )
    .unwrap();
    // Refused arguments: a query, and a password. They fail, and the log never sees them.
    for typed in ["x.example/a?token=SECRET1", "user:SECRET2@x.example"] {
        let out = home.ssoxy(&["allow", "add", typed]);
        // A host that can't be added is a wrong argument: usage, exit code 2.
        assert_eq!(out.status.code(), Some(2), "{typed}: {}", text(&out.stderr));
    }
    // A site's name is logged as the host `allow` stored, so `--host` finds it.
    assert_eq!(
        home.ssoxy(&["allow", "add", "mysite"]).status.code(),
        Some(0)
    );
    let file = std::fs::read_to_string(home.log()).unwrap();
    assert!(!file.contains("SECRET"), "{file}");
    let got = home.entries(&["--event", "allow"]);
    let lines = got["entries"].as_array().unwrap();
    assert_eq!(lines.len(), 3, "{file}");
    assert_eq!(lines[0]["outcome"], "failed");
    assert!(lines[0].get("hosts").is_none() && lines[1].get("hosts").is_none());
    assert_eq!(lines[2]["hosts"][0], "app.example.org");
    assert_eq!(
        home.entries(&["--host", "app.example.org"])["entries_total"],
        1
    );
    // Taking out a host that isn't there logs no host either.
    let out = home.ssoxy(&["allow", "remove", "never-was.example/p?token=SECRET3"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        !std::fs::read_to_string(home.log())
            .unwrap()
            .contains("SECRET")
    );
}

#[test]
fn ssoxy_log_says_when_the_log_is_off() {
    let home = Home::new();
    std::fs::write(
        home.dir.path().join("config.jsonc"),
        r#"{ "log": { "enabled": false } }"#,
    )
    .unwrap();
    std::fs::write(
        home.log(),
        concat!(
            r#"{"event":"run","at":"2026-12-01T00:00:00Z","command":"run"}"#,
            "\n"
        ),
    )
    .unwrap();
    // The warning is in the envelope, and on stderr in text; the old line is still shown.
    let out = home.ssoxy(&["log", "--json"]);
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        got["warnings"][0]
            .as_str()
            .unwrap()
            .contains("The log is off"),
        "{got}"
    );
    assert_eq!(got["data"]["entries_total"], 1);
    let out = home.ssoxy(&["log"]);
    assert!(
        text(&out.stderr).contains("The log is off"),
        "{}",
        text(&out.stderr)
    );
    // And this very command wrote nothing new.
    assert_eq!(
        std::fs::read_to_string(home.log()).unwrap().lines().count(),
        1
    );
}

/// The server says of each task whose result the host never read when it ends: `ssoxy mcp` holds
/// `until_end` while it serves.
#[test]
fn a_task_left_unread_when_the_server_ends_is_logged() {
    let home = Home::new();
    let config = home.dir.path().join("config.jsonc");
    std::fs::write(&config, r#"{ "method": "cookies" }"#).unwrap();
    let mut server = Command::new(BIN)
        .args(["mcp", "--browser", "chrome"])
        .env("SSOXY_HOME", home.dir.path())
        .env("SSOXY_CONFIG", &config)
        .env_remove("SSOXY_SHIM")
        .env("SSOXY_NO_OPEN", "1")
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // The question goes to the host, through a task that waits for the answer.
    let call = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {
            "name": "request_access",
            "arguments": { "urls": ["https://new.example/"] },
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
                "io.modelcontextprotocol/clientCapabilities": {
                    "elicitation": { "form": {} },
                    "extensions": { "io.modelcontextprotocol/tasks": {} },
                },
            },
        },
    });
    let mut stdin = server.stdin.take().unwrap();
    writeln!(stdin, "{call}").unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let got: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(got["result"]["resultType"], "task", "{got}");
    drop(stdin);
    server.wait().unwrap();
    let dropped = home.entries(&["--event", "dropped", "--client", "test"]);
    let dropped = dropped["entries"].as_array().unwrap();
    assert_eq!(dropped.len(), 1, "{dropped:#?}");
    assert_eq!(dropped[0]["task"], got["result"]["taskId"]);
    assert_eq!(
        dropped[0]["why"],
        "the server ended before the host read its result"
    );
}
