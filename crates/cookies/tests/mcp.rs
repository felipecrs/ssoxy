//! End-to-end tests of `ssoxy-cookies mcp`: the real binary bridges stdio to the fake remote MCP
//! server in core's test harness, with the jar seeded by `--seed-cookie` instead of a browser.
use serde_json::{Value, json};
use ssoxy_core::testkit as common;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy-cookies");
const LEGACY: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";

/// An MCP host on the other end of the bridge's stdio.
struct Host {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    _state: tempfile::TempDir,
}

impl Host {
    fn start(url: &str, cookie: &str) -> Self {
        let state = tempfile::tempdir().unwrap();
        let mut child = Command::new(BIN)
            .args(["mcp", url, "--browser", "chrome", "--no-open"])
            .args(["--seed-cookie", cookie])
            .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
            .env("SSOXY_STATE_DIR", state.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn ssoxy-cookies mcp");
        let out = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Host {
            stdin: child.stdin.take(),
            child,
            lines,
            _state: state,
        }
    }

    fn send(&mut self, msg: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
    }

    /// The next line the bridge wrote, which must be one whole JSON-RPC message.
    fn next(&self) -> Value {
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(15))
            .expect("the bridge wrote nothing");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not one JSON line ({e}): {line}"))
    }

    /// Read up to the answer to `id`. Returns it and the messages that came before it.
    fn answer(&self, id: i64) -> (Value, Vec<Value>) {
        let mut before = Vec::new();
        loop {
            let msg = self.next();
            if msg["id"] == json!(id) && msg.get("method").is_none() {
                return (msg, before);
            }
            before.push(msg);
        }
    }

    /// Send request `id` and wait for its answer.
    fn call(&mut self, id: i64, method: &str, params: Value) -> (Value, Vec<Value>) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.answer(id)
    }

    fn tool(&mut self, id: i64, name: &str, args: Value) -> (Value, Vec<Value>) {
        self.call(id, "tools/call", json!({"name": name, "arguments": args}))
    }

    fn initialize(&mut self) {
        let params = json!({"protocolVersion": LEGACY, "capabilities": {"roots": {}},
            "clientInfo": {"name": "test", "version": "1"}});
        let (init, _) = self.call(1, "initialize", params);
        assert_eq!(init["result"]["protocolVersion"], LEGACY, "{init}");
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    /// Close stdin, as a host does when it shuts the server down, and wait for the exit.
    fn close(mut self) -> ExitStatus {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "the bridge did not exit");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn cookie() -> String {
    format!("sid={}", common::SESSION_VALUE)
}

fn text(answer: &Value) -> &str {
    answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("no text in {answer}"))
}

/// Wait until the fake server logged `line`.
fn logged(mcp: &common::FakeMcp, line: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !mcp.log().iter().any(|l| l == line) {
        assert!(Instant::now() < deadline, "no {line:?} in {:?}", mcp.log());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A 2025-11-25 session through the bridge: the session id, the GET stream, event streams, a
/// request from the server, a large answer, a resumed stream, a lost session and the DELETE.
#[test]
fn bridges_a_session() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), &cookie());
    host.initialize();

    // The GET stream opens after `initialized`, and its notification reaches the host.
    let note = host.next();
    assert_eq!(note["method"], "notifications/tools/list_changed", "{note}");
    logged(&mcp, "GET s1");
    logged(&mcp, "notified notifications/initialized");

    // A pretty-printed answer arrives as one line.
    let (list, _) = host.call(2, "tools/list", json!({}));
    assert_eq!(
        list["result"]["tools"].as_array().unwrap().len(),
        5,
        "{list}"
    );

    // An event stream: its notification comes first, then the answer.
    let (echo, before) = host.tool(3, "echo", json!({"text": "hi"}));
    assert_eq!(text(&echo), "hi");
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(before[0]["method"], "notifications/message");

    // The server asks the host something mid-call, and the host's answer goes back as a POST.
    host.send(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call",
        "params": {"name": "ask", "arguments": {}}}));
    let ask = host.next();
    assert_eq!(ask["method"], "roots/list", "{ask}");
    host.send(json!({"jsonrpc": "2.0", "id": ask["id"], "result": {"roots": []}}));
    let (asked, _) = host.answer(4);
    assert_eq!(text(&asked), r#"{"roots":[]}"#);
    logged(&mcp, r#"answered "srv-1""#);

    // 3 MB streamed in 64 KB pieces arrives whole.
    let (big, _) = host.tool(5, "big", json!({}));
    assert_eq!(text(&big).len(), 3 << 20);

    // The stream breaks off before the answer; a GET with Last-Event-ID resumes it.
    let (cut, _) = host.tool(6, "cut", json!({}));
    assert_eq!(text(&cut), "resumed");
    logged(&mcp, "resumed s1");

    // The server forgets the session: the next request gets a 404, and the bridge starts a new
    // session and sends it again, without the host seeing any of it.
    let (forgot, _) = host.tool(7, "forget", json!({}));
    assert_eq!(text(&forgot), "forgot");
    let (again, _) = host.tool(8, "echo", json!({"text": "again"}));
    assert_eq!(text(&again), "again");
    logged(&mcp, "404 s1");
    logged(&mcp, "initialize s2");

    // Closing stdin ends the session on the server, then the bridge and `run` exit cleanly.
    let status = host.close();
    assert!(status.success(), "{status}");
    logged(&mcp, "DELETE s2");
    let log = mcp.log();
    assert_eq!(
        log.iter().filter(|l| l.starts_with("initialize")).count(),
        2,
        "{log:?}"
    );
}

/// The 2026-07-28 shape: no session, the request metadata headers, an `x-mcp-header` argument,
/// a server's HeaderMismatch error passed through, and cancelling by closing the stream.
#[test]
fn sends_modern_requests_with_their_headers() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), &cookie());
    let meta = json!({"io.modelcontextprotocol/protocolVersion": MODERN});

    let (list, _) = host.call(1, "tools/list", json!({"_meta": meta}));
    assert_eq!(list["result"]["tools"][0]["name"], "where", "{list}");

    // The `region` argument goes into Mcp-Param-Region, as the tool's schema says.
    let (here, _) = host.call(
        3,
        "tools/call",
        json!({"name": "where", "arguments": {"region": "us-west1"}, "_meta": meta}),
    );
    assert_eq!(text(&here), "region=us-west1", "{here}");

    // A server's 400 with a JSON-RPC error body reaches the host as that error. This one wants a
    // string region and gets the number's header form, so it answers HeaderMismatch.
    let (bad, _) = host.call(
        4,
        "tools/call",
        json!({"name": "where", "arguments": {"region": 5}, "_meta": meta}),
    );
    assert_eq!(bad["error"]["code"], -32020, "{bad}");

    // Cancelling closes the request's stream, which is how 2026-07-28 cancels.
    host.send(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
        "params": {"name": "wait", "arguments": {}, "_meta": meta}}));
    std::thread::sleep(Duration::from_millis(300));
    host.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": 5, "_meta": meta}}),
    );
    logged(&mcp, "closed wait");

    assert!(host.close().success());
    let log = mcp.log();
    assert!(!log.iter().any(|l| l.starts_with("notified")), "{log:?}");
    assert!(!log.iter().any(|l| l.starts_with("initialize")), "{log:?}");
}

/// A session the browser renewed meanwhile: the proxy re-reads the cookies and retries, and the
/// host never sees the 401.
#[test]
fn retries_after_the_session_is_renewed() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/flaky/mcp", mcp.origin()), &cookie());
    host.initialize();
    let (echo, _) = host.tool(2, "echo", json!({"text": "hi"}));
    assert_eq!(text(&echo), "hi");
    assert!(host.close().success());
}

/// No session at all: every request gets a JSON-RPC error that says to log in, and the bridge
/// keeps running so the next request can succeed once the user has.
#[test]
fn says_to_log_in_when_logged_out() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), "other=1");
    for id in [1, 2] {
        let params = json!({"protocolVersion": LEGACY, "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}});
        let (init, _) = host.call(id, "initialize", params);
        let message = init["error"]["message"].as_str().unwrap_or_default();
        assert!(message.contains("log in"), "{init}");
    }
    assert!(host.close().success());
}
