//! API tools (ADR 0076) through the real binary: `ssoxy mcp` serves a recipe of the user's
//! catalog, and a call starts `ssoxy request`, whose session is the test hook's seeded cookie,
//! against a local server that answers a recorded body. Nothing reaches a real site, a browser or
//! the user's folders.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");
/// A recorded answer of a home's graph: the values are invented.
const LIST: &str = include_str!("../../webtools/tests/fixtures/api/google-home-list_devices.json");

/// What the server was sent: the request line, the headers (lowercase names) and the body.
type Seen = Arc<Mutex<Vec<(String, Vec<(String, String)>, String)>>>;

/// One request as the server read it: the request line, the headers and the body.
type Request = (String, Vec<(String, String)>, String);

/// Reads a request from `reader`.
fn read_request(reader: &mut BufReader<std::net::TcpStream>) -> Option<Request> {
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return None;
    }
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).ok()?;
        let h = h.trim_end().to_owned();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.to_ascii_lowercase(), v.trim().to_owned()));
        }
    }
    let length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some((
        line.trim_end().to_owned(),
        headers,
        String::from_utf8_lossy(&body).into_owned(),
    ))
}

/// A local server that answers every request with `answer`, 200, and records it.
fn upstream(answer: &'static str) -> (u16, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                let Some(request) = read_request(&mut reader) else {
                    return;
                };
                log.lock().unwrap().push(request);
                let mut out = reader.into_inner();
                let _ = write!(
                    out,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            });
        }
    });
    (port, seen)
}

/// What a server that never finishes its answer tells the test: that it got the request, and that
/// whoever asked has gone (a write failed, or a read ended).
#[derive(Clone, Default)]
struct Watch {
    started: Arc<AtomicBool>,
    gone: Arc<AtomicBool>,
}

impl Watch {
    /// Waits until `flag` is set, for at most `secs`.
    fn wait(flag: &AtomicBool, secs: u64) -> bool {
        let until = std::time::Instant::now() + Duration::from_secs(secs);
        while std::time::Instant::now() < until {
            if flag.load(Ordering::SeqCst) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        flag.load(Ordering::SeqCst)
    }
}

/// A server whose answer never ends: it promises `promised` bytes, sends `at_once` of them, and then
/// a byte every 20 ms. It marks `gone` when a write fails, which is when nobody reads it any more:
/// the command that asked has been stopped.
fn endless(at_once: usize, promised: usize) -> (u16, Watch) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let watch = Watch::default();
    let mine = watch.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let watch = mine.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                if read_request(&mut reader).is_none() {
                    return;
                }
                watch.started.store(true, Ordering::SeqCst);
                let mut out = reader.into_inner();
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {promised}\r\n\r\n"
                );
                let chunk = vec![b'1'; 64 * 1024];
                let mut sent = 0;
                let mut ok = out.write_all(head.as_bytes()).is_ok();
                while ok && sent < at_once {
                    let n = chunk.len().min(at_once - sent);
                    ok = out.write_all(&chunk[..n]).is_ok();
                    sent += n;
                }
                // Then it trickles for minutes, so that a reader that is still there keeps it
                // going: `gone` is only ever set by a write that fails.
                while ok && sent < promised && sent < at_once + 15_000 {
                    std::thread::sleep(Duration::from_millis(20));
                    ok = out.write_all(b"1").is_ok();
                    sent += 1;
                }
                if !ok {
                    watch.gone.store(true, Ordering::SeqCst);
                }
            });
        }
    });
    (port, watch)
}

/// A server that reads the request and then says nothing, until whoever asked closes the
/// connection: `gone` is then set.
fn silent() -> (u16, Watch) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let watch = Watch::default();
    let mine = watch.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let watch = mine.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream);
                if read_request(&mut reader).is_none() {
                    return;
                }
                watch.started.store(true, Ordering::SeqCst);
                let stream = reader.into_inner();
                stream
                    .set_read_timeout(Some(Duration::from_millis(100)))
                    .unwrap();
                let mut one = [0u8; 1];
                let mut stream = stream;
                // Five minutes at most; `gone` is only set by the other side closing.
                for _ in 0..3000 {
                    match stream.read(&mut one) {
                        Ok(0) => {
                            watch.gone.store(true, Ordering::SeqCst);
                            break;
                        }
                        Ok(_) => {}
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        Err(_) => {
                            watch.gone.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            });
        }
    });
    (port, watch)
}

/// `ssoxy mcp` over a home of its own, with a recipe in its catalog, and its lines.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    id: u64,
}

impl Mcp {
    fn start(dir: &Path) -> Mcp {
        let mut child = Command::new(BIN)
            .args(["mcp", "--method", "cookies", "--browser", "chrome"])
            .env("SSOXY_HOME", dir.join("home"))
            .env("SSOXY_CONFIG", dir.join("config.jsonc"))
            .env("SSOXY_NO_OPEN", "1")
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_ASK", "never")
            // The session of every request the server makes: the test hook's, no browser's.
            .env("SSOXY_SEED_COOKIE", "s=1")
            .env("TMP", dir)
            .env("TEMP", dir)
            .env("TMPDIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut mcp = Mcp {
            child,
            stdin,
            lines,
            id: 0,
        };
        let init = json!({"protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}});
        mcp.ask("initialize", init);
        writeln!(
            mcp.stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        mcp
    }

    /// The result of request `method`.
    fn ask(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params});
        writeln!(self.stdin, "{request}").unwrap();
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(90))
                .expect("no answer from ssoxy mcp");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == self.id {
                return v["result"].clone();
            }
        }
    }

    /// Sends a call and does not wait for its answer: its request id.
    fn begin_call(&mut self, tool: &str, args: Value) -> u64 {
        self.id += 1;
        let request = json!({"jsonrpc": "2.0", "id": self.id, "method": "tools/call",
            "params": {"name": tool, "arguments": args}});
        writeln!(self.stdin, "{request}").unwrap();
        self.id
    }

    /// The host gives up on request `id`.
    fn cancel(&mut self, id: u64) {
        let note = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
            "params": {"requestId": id, "reason": "the user stopped it"}});
        writeln!(self.stdin, "{note}").unwrap();
    }

    fn call(&mut self, tool: &str, args: Value) -> Value {
        self.ask("tools/call", json!({"name": tool, "arguments": args}))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn recipe(port: u16) -> String {
    format!(
        r#"{{"entries": [{{
          "id": "fake",
          "name": "Fake Home",
          "official": {{"url": "https://example.test/official", "note": "the official one, paid"}},
          "settings": {{"key": {{"title": "The web app's key", "about": "Find it in the network tab."}}}},
          "tools": {{"list_things": {{
            "title": "List the things",
            "params": {{"ids": {{"title": "Some ids", "type": "list"}}}},
            "request": {{
              "url": "http://127.0.0.1:{port}/rpc/GetThings",
              "headers": {{"X-Api-Key": "{{key}}", "Content-Type": "application/json+protobuf"}},
              "json": [[]],
              "fill": [{{"at": "/0", "param": "ids", "each": ["{{item}}"]}}]
            }},
            "result": {{"list": "devices", "each": "/1/6",
              "fields": {{"id": "/0/0", "name": "/3", "maker": "/16/0"}}}}
          }}}}
        }}]}}"#
    )
}

#[test]
fn a_call_reaches_the_service_with_the_session_and_gives_back_only_the_mapped_fields() {
    let (port, seen) = upstream(LIST);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("catalog")).unwrap();
    std::fs::write(dir.path().join("catalog/fake.jsonc"), recipe(port)).unwrap();
    let config = dir.path().join("config.jsonc");
    // Allowed, so its tool is served; the key is not set yet.
    std::fs::write(&config, r#"{"allow": ["127.0.0.1"]}"#).unwrap();
    let mut mcp = Mcp::start(dir.path());
    let tools = mcp.ask("tools/list", json!({}));
    let tool = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "fake_list_things")
        .unwrap_or_else(|| panic!("the recipe's tool is served: {tools}"))
        .clone();
    let said = tool["description"].as_str().unwrap();
    assert!(
        said.contains("Unofficial") && said.contains("the official one, paid"),
        "{said}"
    );
    // `access: read` is a user file's own word: the host is not told that the tool only reads.
    let hints = &tool["annotations"];
    assert!(
        hints.get("readOnlyHint").is_none() && hints.get("destructiveHint").is_none(),
        "{tool}"
    );

    // Without the setting: a failure that says where to put it, and no request.
    let ids = json!({"ids": ["dev-001", "dev-002"]});
    let failed = mcp.call("fake_list_things", ids.clone());
    assert_eq!(failed["isError"], true, "{failed}");
    assert_eq!(
        failed["structuredContent"]["error"]["code"], "invalid_input",
        "{failed}"
    );
    assert!(
        failed["structuredContent"]["error"]["user"]
            .as_str()
            .unwrap()
            .contains("settings")
    );
    assert!(seen.lock().unwrap().is_empty());

    // The user sets it while the server runs: the next call has it.
    std::fs::write(
        &config,
        r#"{"allow": ["127.0.0.1"], "web": {"settings": {"fake": {"key": "AIzaInventedKey"}}}}"#,
    )
    .unwrap();
    let got = mcp.call("fake_list_things", ids);
    assert_eq!(got["isError"], false, "{got}");
    let v = &got["structuredContent"];
    assert_eq!(v["devices_total"], 3, "{got}");
    assert_eq!(
        v["devices"][0],
        json!({"id": "dev-001", "name": "Kitchen speaker", "maker": "Acme"})
    );
    // The answer held a token, an address and e-mails: none of them came back.
    let all = got.to_string();
    for secret in [
        "INVENTED-LOCAL-AUTH-TOKEN",
        "example.invalid",
        "Invented Road",
    ] {
        assert!(!all.contains(secret), "{secret} reached the agent: {all}");
    }

    // What the service was sent: the session, the key as a header, the body from the params.
    let sent = seen.lock().unwrap();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let (line, headers, body) = &sent[0];
    assert!(line.starts_with("POST /rpc/GetThings "), "{line}");
    let header = |n: &str| {
        headers
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(header("cookie"), Some("s=1"));
    assert_eq!(header("x-api-key"), Some("AIzaInventedKey"));
    assert_eq!(header("content-type"), Some("application/json+protobuf"));
    assert_eq!(body, r#"[[["dev-001"],["dev-002"]]]"#);
    // ssoxy's own token stays between the request and its proxy.
    assert!(header("authorization").is_none());
    drop(sent);

    // The local log says a tool ran, and none of what it was given or answered.
    let log = std::fs::read_dir(dir.path().join("home"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_name().is_some_and(|n| n == "log.jsonl"))
        .map(|p| std::fs::read_to_string(p).unwrap())
        .unwrap_or_default();
    assert!(log.contains("fake_list_things"), "{log}");
    for secret in [
        "AIzaInventedKey",
        "dev-001",
        "Kitchen speaker",
        "INVENTED-LOCAL-AUTH-TOKEN",
    ] {
        assert!(!log.contains(secret), "{secret} reached the log: {log}");
    }
}

#[test]
fn a_recipe_whose_host_is_not_allowed_is_not_served() {
    let (port, seen) = upstream(LIST);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("catalog")).unwrap();
    std::fs::write(dir.path().join("catalog/fake.jsonc"), recipe(port)).unwrap();
    std::fs::write(
        dir.path().join("config.jsonc"),
        r#"{"allow": ["example.org"]}"#,
    )
    .unwrap();
    let mut mcp = Mcp::start(dir.path());
    let tools = mcp.ask("tools/list", json!({}));
    assert!(
        !tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "fake_list_things"),
        "{tools}"
    );
    assert!(seen.lock().unwrap().is_empty());
}

/// The files of a run that has the recipe, the key and the host allowed.
fn ready(port: u16) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("catalog")).unwrap();
    std::fs::write(dir.path().join("catalog/fake.jsonc"), recipe(port)).unwrap();
    let config = dir.path().join("config.jsonc");
    std::fs::write(
        &config,
        r#"{"allow": ["127.0.0.1"], "web": {"settings": {"fake": {"key": "AIzaInventedKey"}}}}"#,
    )
    .unwrap();
    (dir, config)
}

#[test]
fn an_allow_taken_away_while_the_server_runs_stops_the_next_call() {
    let (port, seen) = upstream(LIST);
    let (dir, config) = ready(port);
    let mut mcp = Mcp::start(dir.path());
    let ids = json!({"ids": ["dev-001"]});
    assert_eq!(mcp.call("fake_list_things", ids.clone())["isError"], false);
    assert_eq!(seen.lock().unwrap().len(), 1);
    // The tool is still in the list the host read, but the user took the host out of `allow`.
    std::fs::write(
        &config,
        r#"{"allow": ["example.org"], "web": {"settings": {"fake": {"key": "AIzaInventedKey"}}}}"#,
    )
    .unwrap();
    let refused = mcp.call("fake_list_things", ids);
    assert_eq!(refused["isError"], true, "{refused}");
    assert_eq!(
        refused["structuredContent"]["error"]["code"], "site_not_allowed",
        "{refused}"
    );
    assert_eq!(seen.lock().unwrap().len(), 1, "no second request was made");
}

#[test]
fn an_answer_over_the_cap_ends_the_call_with_that_error_and_stops_the_command() {
    // 17 MiB at once, one over the 16 the tool reads, and then a byte every 20 ms: a command that
    // is left running keeps reading it, and the server never sees it go.
    let (port, watch) = endless(17 * 1024 * 1024, 64 * 1024 * 1024);
    let (dir, _) = ready(port);
    let mut mcp = Mcp::start(dir.path());
    let started = std::time::Instant::now();
    let got = mcp.call("fake_list_things", json!({"ids": ["dev-001"]}));
    assert_eq!(got["isError"], true, "{got}");
    let said = got["structuredContent"]["error"]["message"]
        .as_str()
        .unwrap();
    assert!(said.contains("16 MiB"), "{got}");
    // Far under the 330 s a call may take: it was cut at the cap, not at the end of the answer.
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "it took {:?}",
        started.elapsed()
    );
    assert!(
        Watch::wait(&watch.gone, 60),
        "the command is still reading the answer"
    );
}

#[test]
fn a_call_the_host_cancels_stops_its_command() {
    let (port, watch) = silent();
    let (dir, _) = ready(port);
    let mut mcp = Mcp::start(dir.path());
    let id = mcp.begin_call("fake_list_things", json!({"ids": ["dev-001"]}));
    assert!(
        Watch::wait(&watch.started, 60),
        "the request never reached the server"
    );
    assert!(!watch.gone.load(Ordering::SeqCst));
    mcp.cancel(id);
    assert!(
        Watch::wait(&watch.gone, 60),
        "the command is still waiting for the answer of a call nobody wants"
    );
}

#[test]
fn a_wildcard_allow_serves_the_tools_only_once_their_settings_are_set() {
    let (port, _) = upstream(LIST);
    let served = |config: &str| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("catalog")).unwrap();
        std::fs::write(dir.path().join("catalog/fake.jsonc"), recipe(port)).unwrap();
        std::fs::write(dir.path().join("config.jsonc"), config).unwrap();
        let mut mcp = Mcp::start(dir.path());
        let tools = mcp.ask("tools/list", json!({}));
        let names: Vec<String> = tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_owned())
            .collect();
        names.contains(&"fake_list_things".to_owned())
    };
    // `*` covers the host, and nobody asked for these tools: nothing is added to the list.
    assert!(!served(r#"{"allow": ["*"]}"#));
    // The same, with the setting the tools need: the user has set the entry up.
    assert!(served(
        r#"{"allow": ["*"], "web": {"settings": {"fake": {"key": "AIzaInventedKey"}}}}"#
    ));
    // Or the host named, as the docs say to: served, and a call says where the key goes.
    assert!(served(r#"{"allow": ["127.0.0.1"]}"#));
}

#[test]
fn a_half_edited_config_is_said_and_not_taken_for_a_missing_setting() {
    let (port, seen) = upstream(LIST);
    let (dir, config) = ready(port);
    let mut mcp = Mcp::start(dir.path());
    let ids = json!({"ids": ["dev-001"]});
    assert_eq!(mcp.call("fake_list_things", ids.clone())["isError"], false);
    // The user is in the middle of an edit: the file is not valid now.
    std::fs::write(
        &config,
        r#"{"allow": ["127.0.0.1"], "web": {"settings": {"fake": {"key": "AIzaHalf"#,
    )
    .unwrap();
    let got = mcp.call("fake_list_things", ids);
    assert_eq!(got["isError"], true, "{got}");
    let e = &got["structuredContent"]["error"];
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("could not read the config file"),
        "{got}"
    );
    assert!(!got.to_string().contains("is not set"), "{got}");
    // What the file holds is not quoted.
    assert!(!got.to_string().contains("AIzaHalf"), "{got}");
    assert_eq!(seen.lock().unwrap().len(), 1, "no second request was made");
}

/// `request` (ADR 0093) goes through `ssoxy request`, as the API tools do: the session goes with
/// it, and only to a host in `allow`.
#[test]
fn request_gets_an_allowed_host_with_the_session() {
    let (port, seen) = upstream(LIST);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.jsonc"),
        r#"{"allow": ["127.0.0.1"]}"#,
    )
    .unwrap();
    let mut mcp = Mcp::start(dir.path());
    let url = format!("http://127.0.0.1:{port}/rpc/Get");
    let got = mcp.call("request", json!({ "url": url, "max_length": 3 }));
    let v = &got["structuredContent"];
    assert_eq!(v["status"], 200, "{got}");
    assert_eq!(v["content"], LIST[..3], "{got}");
    assert_eq!(v["next_start_index"], 3, "{got}");
    {
        let seen = seen.lock().unwrap();
        let (line, headers, _) = &seen[0];
        assert!(line.starts_with("GET /rpc/Get "), "{line}");
        assert!(
            headers.contains(&("cookie".into(), "s=1".into())),
            "{headers:?}"
        );
    }
    let other = mcp.call("request", json!({ "url": "https://example.org/" }));
    let code = &other["structuredContent"]["error"]["code"];
    assert_eq!(code, "site_not_allowed", "{other}");
    assert_eq!(seen.lock().unwrap().len(), 1, "no second request was made");
}
