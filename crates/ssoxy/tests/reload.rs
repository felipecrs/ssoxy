//! A running MCP server takes up a change of the config file, or of the program, without its host
//! restarting it (ADR 0084). These tests drive the real binary the way a host does, over pipes: it
//! starts as the relay with the server as its child, and the file changes under it.
//! Nothing here loads a page or reads a browser.
use serde_json::{Value, json};
use ssoxy_core::testkit as common;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

/// An MCP host on the other end of a server's stdio.
struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    /// What the server wrote on stderr, the host's log of it.
    stderr: Arc<Mutex<String>>,
    dir: PathBuf,
}

impl Host {
    /// Starts `exe` with `args`, a home of its own in `dir`, and `config` as its config file.
    fn start(exe: &Path, args: &[&str], dir: &Path, config: &str) -> Host {
        Host::start_with(exe, args, dir, config, &[])
    }

    /// [`Host::start`] with more environment: `SSOXY_WORKER=1` makes the server a worker, which
    /// is what the relay runs, and answers the relay's questions to a test.
    fn start_with(
        exe: &Path,
        args: &[&str],
        dir: &Path,
        config: &str,
        env: &[(&str, &str)],
    ) -> Host {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("config.jsonc"), config).unwrap();
        let mut child = Command::new(exe)
            .args(args)
            .envs(env.iter().copied())
            .env("SSOXY_HOME", dir.join("home"))
            .env("SSOXY_CONFIG", dir.join("config.jsonc"))
            .env("SSOXY_NO_OPEN", "1")
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_ASK", "never")
            .env("TMP", dir)
            .env("TEMP", dir)
            .env("TMPDIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ssoxy");
        let out = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr = Arc::new(Mutex::new(String::new()));
        let err = child.stderr.take().unwrap();
        let kept = stderr.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                let mut kept = kept.lock().unwrap();
                kept.push_str(&line);
                kept.push('\n');
            }
        });
        Host {
            stdin: child.stdin.take(),
            child,
            lines,
            stderr,
            dir: dir.to_owned(),
        }
    }

    /// `ssoxy mcp`, which starts no browser until a page is asked for.
    fn web_mcp(exe: &Path, dir: &Path) -> Host {
        let args = ["mcp", "--browser", "chrome"];
        Host::start(exe, &args, dir, r#"{ "method": "cookies" }"#)
    }

    fn config(&self, text: &str) {
        std::fs::write(self.dir.join("config.jsonc"), text).unwrap();
    }

    fn send(&mut self, msg: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
    }

    /// The next line the server wrote, which must be one JSON-RPC message.
    fn next(&self) -> Value {
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(60))
            .expect("the server wrote nothing");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not one JSON line ({e}): {line}"))
    }

    /// Sends request `id` and waits for its answer, skipping what the server says on its own.
    fn call(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let msg = self.next();
            if msg["id"] == json!(id) && msg.get("method").is_none() {
                return msg;
            }
        }
    }

    fn initialize(&mut self) {
        let params = json!({"protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}});
        let init = self.call(1, "initialize", params);
        assert!(init["result"]["serverInfo"].is_object(), "{init}");
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    /// Waits for `text` on the server's stderr, and returns it all.
    fn said(&self, text: &str) -> String {
        self.said_times(text, 1)
    }

    /// Waits for `text` to be on the server's stderr `times` times.
    fn said_times(&self, text: &str, times: usize) -> String {
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let said = self.stderr.lock().unwrap().clone();
            if said.matches(text).count() >= times {
                return said;
            }
            assert!(Instant::now() < deadline, "no {text:?} x{times} in {said}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Closes stdin as a host does, and waits for the exit.
    fn close(mut self) -> std::process::ExitStatus {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "the server did not exit");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn tools(answer: &Value) -> usize {
    answer["result"]["tools"].as_array().map_or(0, Vec::len)
}

/// The lines of the local log, by event.
fn logged(dir: &Path, event: &str) -> usize {
    let log = std::fs::read_to_string(dir.join("home").join("log.jsonl")).unwrap_or_default();
    let named = format!(r#""event":"{event}""#);
    log.lines().filter(|l| l.contains(&named)).count()
}

/// A change of the config file reaches a server that keeps running, one the file breaks keeps what
/// it had, and the host sees one server throughout: its `initialize` is answered once.
#[test]
fn a_changed_config_reaches_a_running_server_and_a_broken_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::web_mcp(Path::new(BIN), dir.path());
    host.initialize();
    let listed = host.call(2, "tools/list", json!({}));
    assert!(tools(&listed) > 5, "{listed}");

    host.config(r#"{ "method": "cookies", "allow": ["a.example"] }"#);
    host.said("reloaded: the server runs the new config now");
    // Same session: the host never said `initialize` again, and the new server answers.
    let again = host.call(3, "tools/list", json!({}));
    assert_eq!(tools(&again), tools(&listed), "{again}");
    assert_eq!(logged(dir.path(), "reload"), 1);

    // A file that does not parse is said, the server goes on, and a fixed file is taken up.
    host.config(r#"{ "method": "cookies", "allow": [ "#);
    host.said("the running server keeps what it started with");
    assert_eq!(
        tools(&host.call(4, "tools/list", json!({}))),
        tools(&listed)
    );
    host.config(r#"{ "method": "cookies", "lang": "pt-BR" }"#);
    host.said_times("runs the new config now", 2);
    assert_eq!(
        tools(&host.call(5, "tools/list", json!({}))),
        tools(&listed)
    );

    // Each answer to a request came once, and the relay's own words never reached the host.
    while let Ok(line) = host.lines.try_recv() {
        assert!(!line.contains("ssoxy:"), "{line}");
    }
    let status = host.close();
    assert!(status.success(), "{status}");
}

/// A host of MCP 2026-07-28 sends no `initialize`, and its server then refuses any request without
/// the per-request `_meta`: the relay's question too.
#[test]
fn a_server_whose_host_sends_no_initialize_is_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::web_mcp(Path::new(BIN), dir.path());
    let meta = json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}}});
    let found = host.call(1, "server/discover", meta.clone());
    assert!(found["result"].is_object(), "{found}");
    host.config(r#"{ "method": "cookies", "allow": ["a.example"] }"#);
    host.said("reloaded: the server runs the new config now");
    assert!(tools(&host.call(2, "tools/list", meta)) > 5);
    // Swapped again, and the host leaves before the new server hears from it: a clean end too.
    host.config(r#"{ "method": "cookies", "lang": "pt-BR" }"#);
    host.said_times("runs the new config now", 2);
    assert!(host.close().success());
}

/// A new program on disk is run: the file the host started is replaced, and the next worker is it.
#[test]
fn a_program_replaced_on_disk_is_run_by_the_server_that_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "ssoxy.exe" } else { "ssoxy" });
    std::fs::create_dir_all(dir.path()).unwrap();
    std::fs::copy(BIN, &exe).unwrap();
    let mut host = Host::web_mcp(&exe, dir.path());
    host.initialize();
    assert!(tools(&host.call(2, "tools/list", json!({}))) > 5);

    // As an install over the old one does: it moves aside, which Windows allows for a program
    // that runs, and the new file takes its name.
    let old = dir.path().join("ssoxy.old");
    std::fs::rename(&exe, &old).unwrap();
    std::fs::copy(BIN, &exe).unwrap();
    // A new version is a different file. (`copy` keeps the modified time, and the same bytes would
    // look like no change.) Bytes after a program's last section leave it running as it did.
    let mut new = std::fs::OpenOptions::new().append(true).open(&exe).unwrap();
    new.write_all(b"version two").unwrap();
    drop(new);
    host.said("reloaded: the server runs the new ssoxy now");
    assert!(tools(&host.call(3, "tools/list", json!({}))) > 5);
    assert!(host.close().success());
}

/// How many processes `pid` started that run now.
fn children(pid: u32) -> usize {
    #[cfg(unix)]
    let out = Command::new("pgrep")
        .args(["-P", &pid.to_string()])
        .output();
    #[cfg(windows)]
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command"])
        .arg(format!(
            "(Get-CimInstance Win32_Process -Filter 'ParentProcessId={pid}').ProcessId"
        ))
        .output();
    let out = out.expect("listing the processes");
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .count()
}

/// By default the process the host started is a relay with the server as its child; with
/// `"reload": false` in the file, or `SSOXY_RELOAD=0`, there is no relay, and a change of the file
/// changes nothing in the running server.
#[test]
fn reload_can_be_turned_off() {
    let args = ["mcp", "--browser", "chrome"];
    let on = r#"{ "method": "cookies" }"#;
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::start(Path::new(BIN), &args, dir.path(), on);
    host.initialize();
    assert_eq!(
        children(host.child.id()),
        1,
        "the server is the relay's child"
    );
    assert!(host.close().success());

    let off_in_the_file = (r#"{ "method": "cookies", "reload": false }"#, Vec::new());
    let off_in_the_environment = (on, vec![("SSOXY_RELOAD", "0")]);
    for (config, env) in [off_in_the_file, off_in_the_environment] {
        let dir = tempfile::tempdir().unwrap();
        let mut host = Host::start_with(Path::new(BIN), &args, dir.path(), config, &env);
        host.initialize();
        assert_eq!(children(host.child.id()), 0, "no relay: {config} {env:?}");
        host.config(&config.replace("}", r#", "allow": ["a.example"] }"#));
        std::thread::sleep(Duration::from_secs(6));
        let said = host.stderr.lock().unwrap().clone();
        assert!(!said.contains("config changed"), "{said}");
        assert!(tools(&host.call(2, "tools/list", json!({}))) > 5);
        assert!(host.close().success());
    }
}

/// The `running` lines of the log: each one's process id and `at`.
fn running_lines(log: &Path) -> Vec<(u64, String)> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok());
    lines
        .filter(|v| v["outcome"] == "running" && v["command"] == "mcp")
        .map(|v| {
            (
                v["pid"].as_u64().unwrap(),
                v["at"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// A server that swapped is one process in the log (ADR 0059, ADR 0084): the relay, which the host
/// started, writes the one `running` line and the line of the end, and a worker writes no
/// `running` line of its own. Its waits carry the relay's `pid` and `at`
/// (`ssoxy-core`'s `worker_log` test). Two lines, one for the relay and one for the worker, would
/// show twice in the dashboard's "In use now".
#[test]
fn a_server_that_swapped_is_one_process_in_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::web_mcp(Path::new(BIN), dir.path());
    host.initialize();
    let log = dir.path().join("home").join("log.jsonl");
    let deadline = Instant::now() + Duration::from_secs(30);
    while running_lines(&log).is_empty() {
        assert!(Instant::now() < deadline, "no running line");
        std::thread::sleep(Duration::from_millis(100));
    }
    host.config(r#"{ "method": "cookies", "lang": "pt-BR" }"#);
    host.said("reloaded: the server runs the new config now");
    // The second worker has lived longer than the second after which a command says it runs.
    std::thread::sleep(Duration::from_millis(2500));
    let lines = running_lines(&log);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].0, u64::from(host.child.id()));
    // The relay writes the end line, with the same `at`.
    assert!(host.close().success());
    let text = std::fs::read_to_string(&log).unwrap();
    let ends = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok());
    let ends: Vec<_> = ends
        .filter(|v| v["command"] == "mcp" && v["outcome"] == "done")
        .map(|v| v["at"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ends, [lines[0].1.clone()], "{text}");
}

/// A worker that is started by itself, as the relay starts it, writes no line about its own
/// running or its end: the relay's are the process's.
#[test]
fn a_worker_writes_no_running_or_end_line() {
    let dir = tempfile::tempdir().unwrap();
    let args = ["mcp", "--browser", "chrome"];
    let config = r#"{ "method": "cookies" }"#;
    let env = [
        ("SSOXY_WORKER", "1"),
        ("SSOXY_RELAY_PID", "4242421"),
        ("SSOXY_RELAY_AT", "2026-12-10T08:30:00Z"),
    ];
    let mut host = Host::start_with(Path::new(BIN), &args, dir.path(), config, &env);
    host.initialize();
    std::thread::sleep(Duration::from_millis(2500));
    assert!(host.close().success());
    let log = dir.path().join("home").join("log.jsonl");
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!text.contains(r#""mcp""#), "{text}");
}

/// The bridge too: the same session goes on with a new bridge, which starts a new session with the
/// remote server and ends the old one.
#[test]
fn a_bridge_to_a_remote_server_is_replaced_with_its_session_replayed() {
    let mcp = common::start_mcp();
    let dir = tempfile::tempdir().unwrap();
    let url = format!("{}/mcp", mcp.origin());
    let cookie = format!("sid={}", common::SESSION_VALUE);
    let args = [
        "mcp",
        &url,
        "--method",
        "cookies",
        "--browser",
        "chrome",
        "--no-open",
        "--seed-cookie",
        &cookie,
    ];
    let mut host = Host::start(Path::new(BIN), &args, dir.path(), "{}");
    host.initialize();
    let echo = |host: &mut Host, id, text| {
        let answer = host.call(
            id,
            "tools/call",
            json!({"name": "echo", "arguments": {"text": text}}),
        );
        answer["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(echo(&mut host, 2, "before"), "before");

    host.config(r#"{ "allow": ["a.example"] }"#);
    host.said("reloaded: the server runs the new config now");
    assert_eq!(echo(&mut host, 3, "after"), "after");

    let deadline = Instant::now() + Duration::from_secs(10);
    while !mcp.log().iter().any(|l| l == "DELETE s1") {
        assert!(
            Instant::now() < deadline,
            "the old session was never ended: {:?}",
            mcp.log()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let log = mcp.log();
    let initialized = |n| {
        log.iter()
            .filter(|l| l.as_str() == format!("initialize s{n}"))
            .count()
    };
    assert_eq!((initialized(1), initialized(2)), (1, 1), "{log:?}");
    assert!(host.close().success());
}

/// What a worker answers when the relay asks whether it can be replaced.
fn handover(host: &mut Host, id: u64) -> Value {
    host.call(id, "ssoxy/handover", json!({}))
}

/// The web server says yes when it is idle, and answers a custom request it does not know with
/// an error and no crash.
#[test]
fn a_web_worker_says_whether_it_can_be_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let args = ["mcp", "--browser", "chrome"];
    let config = r#"{ "method": "cookies" }"#;
    let mut host = Host::start_with(
        Path::new(BIN),
        &args,
        dir.path(),
        config,
        &[("SSOXY_WORKER", "1")],
    );
    host.initialize();
    assert_eq!(handover(&mut host, 2)["result"], json!({"handover": true}));
    let unknown = host.call(3, "ssoxy/not-a-method", json!({}));
    assert_eq!(unknown["error"]["code"], -32601, "{unknown}");
    assert!(tools(&host.call(4, "tools/list", json!({}))) > 5);
    assert!(host.close().success());
}

/// The bridge says no while a call is open, and yes once it is cancelled.
#[test]
fn a_bridge_worker_is_not_replaced_while_a_call_is_open() {
    let mcp = common::start_mcp();
    let dir = tempfile::tempdir().unwrap();
    let url = format!("{}/mcp", mcp.origin());
    let cookie = format!("sid={}", common::SESSION_VALUE);
    let args = [
        "mcp",
        &url,
        "--method",
        "cookies",
        "--browser",
        "chrome",
        "--no-open",
        "--seed-cookie",
        &cookie,
    ];
    let mut host = Host::start_with(
        Path::new(BIN),
        &args,
        dir.path(),
        "{}",
        &[("SSOXY_WORKER", "1")],
    );
    host.initialize();
    assert_eq!(handover(&mut host, 2)["result"], json!({"handover": true}));

    host.send(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
        "params": {"name": "wait", "arguments": {}}}));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !mcp.log().iter().any(|l| l == "started wait") {
        assert!(
            Instant::now() < deadline,
            "the call never reached the server"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        handover(&mut host, 4)["result"],
        json!({"handover": false, "busy": "a request open"})
    );
    host.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": 3}}),
    );
    assert_eq!(handover(&mut host, 5)["result"], json!({"handover": true}));
    assert!(host.close().success());
}
