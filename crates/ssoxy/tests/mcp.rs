//! End-to-end tests of `ssoxy mcp`: the real binary bridges stdio to the fake remote MCP
//! server in core's test harness, with the jar seeded by `--seed-cookie` instead of a browser.
use serde_json::{Value, json};
use ssoxy_core::testkit as common;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");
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
            .args([
                "mcp",
                url,
                "--method",
                "cookies",
                "--browser",
                "chrome",
                "--no-open",
            ])
            .args(["--seed-cookie", cookie])
            .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
            .env("SSOXY_ASK", "never") // nor dialogs
            .env("SSOXY_HOME", state.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn ssoxy mcp");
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

    /// Read up to the answers to all of `ids`, in any order. Returns them sorted by id.
    fn answers(&self, ids: &[i64]) -> Vec<Value> {
        let mut found = Vec::new();
        while found.len() < ids.len() {
            let msg = self.next();
            if msg.get("method").is_none() && ids.iter().any(|id| msg["id"] == json!(id)) {
                found.push(msg);
            }
        }
        found.sort_by_key(|m| m["id"].as_i64());
        found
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

/// How many times the fake server logged `line`.
fn count(mcp: &common::FakeMcp, line: &str) -> usize {
    mcp.log().iter().filter(|l| *l == line).count()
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

    // The stream ends before the answer; a GET with Last-Event-ID resumes it. Also when the
    // connection breaks, and for as long as each GET connects (a server that polls: more times
    // than the bridge lets attempts fail in a row, 3). Each resume waits the half second the
    // bridge keeps at least, whatever the `retry` the stream says.
    let (cut, _) = host.tool(6, "cut", json!({}));
    assert_eq!(text(&cut), "resumed");
    logged(&mcp, "resumed s1");
    let (cut, _) = host.tool(61, "cut", json!({"broken": true}));
    assert_eq!(text(&cut), "resumed", "{cut}");
    let (cut, _) = host.tool(62, "cut", json!({"times": 4}));
    assert_eq!(text(&cut), "resumed", "{cut}");
    assert_eq!(count(&mcp, "resumed s1"), 6);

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

/// ssoxy's placeholders are text in the server's URL: its query reaches the server as written.
#[test]
fn the_server_s_query_reaches_it_as_written() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let url = format!("{origin}/mcp?a={{url}}&b={{token}}&c={{proxy}}&d={{ca}}");
    let mut host = Host::start(&url, &cookie());
    host.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let (conn, _) = listener.accept().unwrap();
        let mut line = String::new();
        BufReader::new(conn).read_line(&mut line).unwrap();
        tx.send(line).unwrap();
    });
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(15))
            .expect("the server got no request"),
        "POST /mcp?a={url}&b={token}&c={proxy}&d={ca} HTTP/1.1\r\n"
    );
}

/// A stream that says `retry: 0` is not asked for again at once: the bridge waits at least half a
/// second, before it resumes a response and before it opens the GET stream again.
#[test]
fn a_retry_of_zero_still_waits_before_a_stream_is_opened_again() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), &cookie());
    host.initialize();
    host.next(); // the GET stream's notification
    let started = Instant::now();
    let (cut, _) = host.tool(2, "cut", json!({"retry": 0}));
    assert_eq!(text(&cut), "resumed", "{cut}");
    assert!(
        started.elapsed() >= Duration::from_millis(500),
        "resumed after {:?}",
        started.elapsed()
    );
    drop(host);

    // The GET stream of a server that closes it, saying `retry: 0`, every time it is opened.
    let mut host = Host::start(&format!("{}/retry-get/mcp", mcp.origin()), &cookie());
    host.initialize();
    logged(&mcp, "GET s2");
    std::thread::sleep(Duration::from_millis(1200));
    // The first, and one more every half second at most: 3 in 1.2 seconds, 4 with margin for a
    // loaded runner that reads the count late. Without the wait it is a loop, about 80.
    let gets = count(&mcp, "GET s2");
    assert!(gets <= 4, "{gets} GETs in 1.2 seconds");
}

/// The 2026-07-28 shape: no session, the request metadata headers, an `x-mcp-header` argument,
/// a server's HeaderMismatch error passed through, and cancelling by closing the stream.
#[test]
fn sends_modern_requests_with_their_headers() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), &cookie());
    let meta = json!({"io.modelcontextprotocol/protocolVersion": MODERN});

    // Called before the host listed the tools, the bridge does not know `where` mirrors `region`.
    // The server answers HeaderMismatch, and the bridge lists the tools itself and tries again.
    let where_ = json!({"name": "where", "arguments": {"region": "eu"}, "_meta": meta});
    let (here, _) = host.call(1, "tools/call", where_);
    assert_eq!(text(&here), "region=eu", "{here}");
    logged(&mcp, "listed tools");

    // `bad` puts `x-mcp-header` on a number, which the spec forbids: the host never sees it.
    let (list, _) = host.call(2, "tools/list", json!({"_meta": meta}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1, "{list}");
    assert_eq!(tools[0]["name"], "where", "{list}");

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

    // A stream that ends before its answer fails the request: 2026-07-28 has no resuming.
    let cut = json!({"name": "cut", "arguments": {}, "_meta": meta});
    let (cut, _) = host.call(41, "tools/call", cut);
    let message = cut["error"]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("closed the stream without answering"),
        "{cut}"
    );

    // Cancelling closes the request's stream, which is how 2026-07-28 cancels. A cancel need not
    // carry `_meta`, as in the spec's example, and one for a request that already finished goes
    // nowhere either.
    host.send(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call",
        "params": {"name": "wait", "arguments": {}, "_meta": meta}}));
    logged(&mcp, "started wait");
    for id in [5, 3] {
        host.send(
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": {"requestId": id}}),
        );
    }
    logged(&mcp, "closed wait");

    assert!(host.close().success());
    let log = mcp.log();
    assert!(!log.iter().any(|l| l.starts_with("notified")), "{log:?}");
    assert!(!log.iter().any(|l| l.starts_with("stray")), "{log:?}");
    assert!(!log.iter().any(|l| l.starts_with("initialize")), "{log:?}");
}

/// A session the browser renewed meanwhile: the proxy re-reads the cookies and retries, and the
/// host never sees the 401.
#[test]
fn retries_after_the_session_is_renewed() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/flaky/mcp", mcp.origin()), &cookie());
    // Past the 3 s after the startup read, within which core reuses that read instead of reading
    // again, and does not retry a request it failed.
    std::thread::sleep(Duration::from_millis(3500));
    host.initialize();
    let (echo, _) = host.tool(2, "echo", json!({"text": "hi"}));
    assert_eq!(text(&echo), "hi");
    assert!(host.close().success());
}

/// No session at all: ssoxy answers `initialize` itself, every other request gets `-32042` with
/// ssoxy's sign-in page, and the bridge keeps running so the next request can succeed once the
/// user has.
#[test]
fn says_to_log_in_when_logged_out() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), "other=1");
    let params = json!({"protocolVersion": LEGACY, "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}});
    let (init, _) = host.call(1, "initialize", params);
    assert_eq!(init["result"]["serverInfo"]["name"], "ssoxy", "{init}");
    assert_eq!(init["result"]["protocolVersion"], LEGACY, "{init}");
    for id in [2, 3] {
        let (list, _) = host.call(id, "tools/list", json!({}));
        // ssoxy's own words, whether the proxy answered in text or JSON, not the server's.
        let error = &list["error"];
        let message = error["message"].as_str().unwrap_or_default();
        let page = error["data"]["elicitations"][0]["url"]
            .as_str()
            .unwrap_or_default();
        // On the proxy's local address: a rewrite would make it the site's, dead.
        let origin = page.split("/.ssoxy/sign-in?id=").next().unwrap_or_default();
        assert_eq!(error["code"], -32042, "{list}");
        assert!(
            message.starts_with(&format!("ssoxy: Sign in to {}", mcp.origin()))
                && page.contains("/.ssoxy/sign-in?id=")
                && origin.starts_with("http://127.0.0.1:")
                && origin != mcp.origin()
                && message.ends_with(page),
            "{list}"
        );
    }
    assert!(host.close().success());
}

/// A stream resumed onto a login page instead of the rest of the stream: the request fails with
/// ssoxy's word to log in, instead of polling the page.
#[test]
fn says_to_log_in_when_resuming_finds_a_login_page() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/html-get/mcp", mcp.origin()), &cookie());
    host.initialize();
    let (cut, _) = host.tool(2, "cut", json!({}));
    let message = cut["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("expired; log in at"), "{cut}");
    assert!(host.close().success());
}

/// A session the server forgot: one new session serves every request that found it gone, and a
/// failed attempt keeps the old one, so the next request tries again.
#[test]
fn starts_one_new_session_when_the_server_forgets() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), &cookie());
    host.initialize();

    // The server refuses the first new session: that request fails, and the next one works.
    host.tool(2, "forget", json!({"refuse": 1}));
    let (failed, _) = host.tool(3, "echo", json!({"text": "a"}));
    let message = failed["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("HTTP 503"), "{failed}");
    assert!(
        !message.contains("try later"),
        "the server's body: {failed}"
    );
    logged(&mcp, "refused initialize");
    let (echo, _) = host.tool(4, "echo", json!({"text": "b"}));
    assert_eq!(text(&echo), "b", "{echo}");
    logged(&mcp, "initialize s2");

    // A request that comes while the new session starts waits for it.
    host.tool(5, "forget", json!({"slow": true}));
    host.send(json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call",
        "params": {"name": "echo", "arguments": {"text": "c"}}}));
    logged(&mcp, "404 s2");
    host.send(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": "echo", "arguments": {"text": "d"}}}));
    let answers = host.answers(&[6, 7]);
    assert_eq!(text(&answers[0]), "c", "{answers:?}");
    assert_eq!(text(&answers[1]), "d", "{answers:?}");
    assert!(host.close().success());
    let log = mcp.log();
    assert_eq!(count(&mcp, "initialize s3"), 1, "{log:?}");
    assert!(
        !log.iter().any(|l| l.starts_with("initialize s4")),
        "{log:?}"
    );
    assert!(!log.iter().any(|l| l.starts_with("early")), "{log:?}");
}

/// `notifications/initialized` reaches the server before the request the host sent right after it,
/// although the server takes its time to accept it (https://github.com/geelen/mcp-remote/issues/310).
#[test]
fn keeps_initialized_before_the_next_request() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), &cookie());
    let params = json!({"protocolVersion": LEGACY, "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}});
    host.call(1, "initialize", params);
    host.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    let (list, _) = host.call(2, "tools/list", json!({}));
    assert!(list["result"]["tools"].is_array(), "{list}");
    assert!(host.close().success());
    assert_eq!(count(&mcp, "early s1"), 0, "{:?}", mcp.log());
}

/// A 2025-era cancel goes to the server as `notifications/cancelled`, the request's stream closes,
/// and the host gets no answer to it.
#[test]
fn cancels_a_legacy_request() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), &cookie());
    host.initialize();
    host.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "wait", "arguments": {}}}));
    logged(&mcp, "started wait");
    host.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": 2}}),
    );
    logged(&mcp, "notified notifications/cancelled");
    logged(&mcp, "closed wait");
    let (echo, before) = host.tool(3, "echo", json!({"text": "after"}));
    assert_eq!(text(&echo), "after");
    assert!(!before.iter().any(|m| m["id"] == json!(2)), "{before:?}");
    assert!(host.close().success());
}

/// Closing stdin while a request still runs: the bridge gives it a moment, then ends the session
/// and exits instead of waiting for an answer that may never come.
#[test]
fn exits_soon_after_stdin_closes() {
    let mcp = common::start_mcp();
    let mut host = Host::start(&format!("{}/mcp", mcp.origin()), &cookie());
    host.initialize();
    host.send(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": {"name": "wait", "arguments": {}}}));
    logged(&mcp, "started wait");
    let start = Instant::now();
    assert!(host.close().success());
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    logged(&mcp, "closed wait");
    logged(&mcp, "DELETE s1");
}

/// The GET stream: never asked again after a 405 or a web page.
#[test]
fn opens_the_get_stream_only_where_it_works() {
    // The GETs while the host makes three calls, and then after a while with none.
    let gets = |path: &str| {
        let mcp = common::start_mcp();
        let mut host = Host::start(&format!("{}{path}", mcp.origin()), &cookie());
        host.initialize();
        for id in 2..5 {
            let (echo, _) = host.tool(id, "echo", json!({"text": "hi"}));
            assert_eq!(text(&echo), "hi");
        }
        std::thread::sleep(Duration::from_millis(500)); // for the last GET to arrive
        let busy = count(&mcp, "GET s1");
        std::thread::sleep(Duration::from_millis(2500)); // long enough for a poll or two
        assert!(host.close().success());
        (busy, count(&mcp, "GET s1"))
    };
    assert_eq!(gets("/no-get/mcp"), (1, 1));
    // Once: the GET takes an event stream alone, so the proxy passes the page on instead of
    // reading it as an expired session and asking again.
    assert_eq!(gets("/html-get/mcp"), (1, 1));
}
