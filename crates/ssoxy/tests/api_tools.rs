//! API tools (ADR 0076) through the real binary: `ssoxy web mcp` serves a recipe of the user's
//! catalog, and a call starts `ssoxy request`, whose session is the test hook's seeded cookie,
//! against a local server that answers a recorded body. Nothing reaches a real site, a browser or
//! the user's folders.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");
/// A recorded answer of a home's graph: the values are invented.
const LIST: &str = include_str!("../../webtools/tests/fixtures/api/google-home-list_devices.json");

/// What the server was sent: the request line, the headers (lowercase names) and the body.
type Seen = Arc<Mutex<Vec<(String, Vec<(String, String)>, String)>>>;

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
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut headers = Vec::new();
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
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
                reader.read_exact(&mut body).unwrap();
                log.lock().unwrap().push((
                    line.trim_end().to_owned(),
                    headers,
                    String::from_utf8_lossy(&body).into_owned(),
                ));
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

/// `ssoxy web mcp` over a home of its own, with a recipe in its catalog, and its lines.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    id: u64,
}

impl Mcp {
    fn start(dir: &Path) -> Mcp {
        let mut child = Command::new(BIN)
            .args(["web", "mcp", "--method", "cookies", "--browser", "chrome"])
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
                .expect("no answer from ssoxy web mcp");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == self.id {
                return v["result"].clone();
            }
        }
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
fn an_answer_over_the_cap_ends_the_call_with_that_error_and_does_not_hang() {
    // 17 MiB of answer, one over the 16 the tool reads: the command is stopped, not waited for.
    let big: &'static str =
        Box::leak(format!("[{}]", "1,".repeat(9 * 1024 * 1024)).into_boxed_str());
    let (port, _) = upstream(big);
    let (dir, _) = ready(port);
    let mut mcp = Mcp::start(dir.path());
    let started = std::time::Instant::now();
    let got = mcp.call("fake_list_things", json!({"ids": ["dev-001"]}));
    assert_eq!(got["isError"], true, "{got}");
    let said = got["structuredContent"]["error"]["message"]
        .as_str()
        .unwrap();
    assert!(said.contains("16 MiB"), "{got}");
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "it took {:?}",
        started.elapsed()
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
