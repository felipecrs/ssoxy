//! End-to-end tests of the extension method, with no browser. The test process plays the
//! extension: it starts the native host the way the browser does and answers the host's requests
//! over the host's stdio, while `ssoxy run` reaches the host over its local endpoint and
//! proxies to the fake upstream from core's test harness.
use serde_json::{Value, json};
use ssoxy_core::testkit as common;
use ssoxy_extension::{MIN_EXTENSION, PROTOCOL, encode, read_frame};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");
/// The version the host announces: the one of ssoxy, as this test is built with it.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the host sends once it listens for `browser`.
fn ready(browser: Value) -> Value {
    json!({ "type": "ready", "protocol": PROTOCOL, "version": VERSION, "browser": browser })
}

/// A private endpoint per test, so a test never meets a real host or another test's.
fn endpoint(dir: &tempfile::TempDir) -> String {
    #[cfg(unix)]
    return dir.path().join("host.sock").display().to_string();
    #[cfg(windows)]
    return format!(
        r"\\.\pipe\ssoxy-test-{}",
        dir.path().file_name().unwrap().to_string_lossy()
    );
}

/// The extension side of the host's stdio.
struct FakeExtension {
    host: Child,
    to_host: ChildStdin,
    from_host: ChildStdout,
}

impl FakeExtension {
    /// Starts the host as the browser does, `<path> chrome-extension://<id>/`, and says hello
    /// with the browser it runs in, as the extension does first.
    fn connect(endpoint: &str, browser: Option<&str>) -> Self {
        Self::start(
            endpoint,
            Some(json!({
                "type": "hello", "protocol": PROTOCOL, "version": MIN_EXTENSION, "browser": browser,
            })),
        )
    }

    /// Starts the host and says `first` to it, as an extension does. `None` says nothing, as the
    /// store's 0.4.0 does.
    fn start(endpoint: &str, first: Option<Value>) -> Self {
        let mut host = Command::new(BIN)
            .arg("chrome-extension://test/")
            .env("SSOXY_ENDPOINT", endpoint)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn the native host");
        let mut ext = Self {
            to_host: host.stdin.take().unwrap(),
            from_host: host.stdout.take().unwrap(),
            host,
        };
        if let Some(first) = first {
            ext.send(first);
        }
        ext
    }

    fn recv(&mut self) -> Value {
        let body = read_frame(&mut self.from_host)
            .unwrap()
            .expect("the host closed stdout");
        serde_json::from_slice(&body).unwrap()
    }

    fn send(&mut self, msg: Value) {
        self.to_host
            .write_all(&encode(msg.to_string().as_bytes()))
            .unwrap();
        self.to_host.flush().unwrap();
    }

    /// Closes stdin, as the browser does when the extension disconnects. The host must exit.
    fn disconnect(mut self) {
        drop(self.to_host);
        assert!(self.host.wait().unwrap().success());
    }
}

/// Starts `ssoxy run <target> --method extension <more> --env SSOXY_TOKEN={token} ... -- ssoxy
/// probe` without waiting.
fn spawn_run(target: &str, endpoint: &str, state: &tempfile::TempDir, more: &[&str]) -> Child {
    spawn_run_as(
        target,
        endpoint,
        state,
        &["--no-open"],
        &[("SSOXY_ASK", Some("never"))],
        more,
    )
}

/// [`spawn_run`] with `flags` in place of `--no-open` and `vars` set (`None` removes one) in place of
/// `SSOXY_ASK=never`. Notifications stay off. A caller keeps ssoxy from opening things in some other
/// way, as no test may open a window on a developer's desktop.
fn spawn_run_as(
    target: &str,
    endpoint: &str,
    state: &tempfile::TempDir,
    flags: &[&str],
    vars: &[(&str, Option<&str>)],
    more: &[&str],
) -> Child {
    let mut cmd = Command::new(BIN);
    for (name, value) in vars {
        match value {
            Some(v) => cmd.env(name, v),
            None => cmd.env_remove(name),
        };
    }
    cmd.args(["run", target, "--method", "extension"])
        .args(flags)
        .args(more)
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .args(["--env", "SSOXY_TOKEN={token}"])
        .args(["--env", "SSOXY_PROBE_URL={url}"])
        .args([
            "--",
            BIN,
            "probe",
            "--bearer-env",
            "SSOXY_TOKEN",
            "--path",
            "/echo",
        ])
        .env("SSOXY_ENDPOINT", endpoint)
        .env("SSOXY_HOME", state.path())
        .env(
            "SSOXY_CONFIG",
            common::allow_hosts(state.path(), &["127.0.0.1"]),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ssoxy run")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A cookie as `chrome.cookies.getAll` returns it.
fn chrome_cookie(name: &str, path: &str, partition: Option<Value>) -> Value {
    let mut c = json!({
        "name": name, "value": format!("{name}-value"), "domain": "127.0.0.1", "hostOnly": true,
        "path": path, "secure": false, "httpOnly": true, "sameSite": "lax", "session": true,
        "storeId": "0",
    });
    if let Some(p) = partition {
        c["partitionKey"] = p;
    }
    c
}

#[test]
fn run_sends_the_cookies_the_extension_answers_with() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("chrome"));
    assert_eq!(ext.recv(), ready(json!("chrome")));

    let run = spawn_run(&up.origin(), &ep, &dir, &[]);
    let req = ext.recv();
    assert_eq!(req["type"], "cookies", "request: {req}");
    assert_eq!(req["url"], format!("{}/", up.origin()), "request: {req}");
    let cross_site = json!({ "topLevelSite": "https://other.test", "hasCrossSiteAncestor": false });
    ext.send(json!({
        "type": "cookies",
        "id": req["id"],
        "cookies": [
            chrome_cookie("session", "/", None),
            chrome_cookie("elsewhere", "/other", None),
            chrome_cookie("embedded", "/", Some(cross_site)),
        ],
    }));

    let out = run.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let body = stdout.split_once("\n\n").expect("probe output").1;
    let echo: Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(
        echo["cookie"], "session=session-value",
        "only the cookie a top-level visit to / would send"
    );
    assert!(
        !stderr(&out).contains("session-value"),
        "cookie values never reach stderr"
    );
    ext.disconnect();
}

/// `web download` reads the session through the real native host, and saves what the site
/// answers with it.
#[test]
fn web_download_saves_a_file_with_the_cookies_the_extension_answers_with() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("chrome"));
    ext.recv(); // ready
    // No `--output`: the current folder, under the end of the address typed, not of the one it
    // redirects to (`/echo`).
    let file = dir.path().join("redirect");
    let download = Command::new(BIN)
        .args([
            "web",
            "download",
            &format!("{}/redirect?token=hunter2", up.origin()),
        ])
        .args([
            "--method",
            "extension",
            "--ask",
            "never",
            "--notify",
            "never",
            "--json",
        ])
        .current_dir(dir.path())
        .env("SSOXY_NO_OPEN", "1")
        .env("SSOXY_ENDPOINT", &ep)
        .env("SSOXY_HOME", dir.path())
        .env(
            "SSOXY_CONFIG",
            common::allow_hosts(dir.path(), &["127.0.0.1"]),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let req = ext.recv();
    assert_eq!(req["type"], "cookies", "request: {req}");
    ext.send(json!({
        "type": "cookies",
        "id": req["id"],
        "cookies": [chrome_cookie("session", "/", None)],
    }));
    let out = download.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let saved: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(saved["data"]["session"], true, "{saved}");
    assert_eq!(saved["data"]["type"], "application/json", "{saved}");
    let echo: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(echo["cookie"], "session=session-value");
    let log = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
    assert!(log.contains(r#""event":"download""#), "{log}");
    let said = format!("{log}{}{saved}", stderr(&out));
    assert!(
        !said.contains("session-value") && !said.contains("hunter2"),
        "{said}"
    );
    ext.disconnect();
}

#[test]
fn run_stops_when_the_extension_may_not_read_the_site() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    ext.recv(); // ready

    let run = spawn_run(&up.origin(), &ep, &dir, &[]);
    let req = ext.recv();
    // `--ask never` and `--no-open`: the extension is not asked to open its popup (ADR 0061). Each
    // alone is tried below for `--no-open` and for `SSOXY_NO_OPEN`; `--ask never` alone is not run
    // end to end, since with ssoxy free to open things it could open one on a developer's desktop
    // (`prompts` in the extension crate tests all four combinations).
    assert!(req.get("prompt").is_none(), "request: {req}");
    // Said by its code: the words are the extension's, and nothing here depends on them.
    ext.send(json!({
        "type": "error",
        "id": req["id"],
        "code": "site_not_allowed",
        "error": "allow 127.0.0.1 in the ssoxy extension, then try again",
    }));

    let out = run.wait_with_output().unwrap();
    // `site_not_allowed`: the user's to fix, so exit 1, with the extension's own words to say it.
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("allow 127.0.0.1 in the ssoxy extension, then try again"),
        "{}",
        stderr(&out)
    );
    assert!(out.stdout.is_empty(), "the command must not start");
    ext.disconnect();
}

/// What the extension really says for a site the user hasn't allowed (`background.js`).
const REAL_REFUSAL: &str = "the ssoxy extension is not allowed to read cookies for 127.0.0.1. \
    Click the ssoxy extension icon and click \"Allow 127.0.0.1\" under \"Requested by ssoxy\".";

/// The longest a waiting command may go without looking again (it looks every 2 s): a regression
/// that stops the wait fails the test within it, instead of hanging it.
const NEXT_LOOK: Duration = Duration::from_secs(15);

/// A fake extension and the command it serves, which both end with the test, passing or not.
struct Session {
    command: Option<Child>,
    host: Child,
    to_host: ChildStdin,
    looks: std::sync::mpsc::Receiver<Value>,
}

impl Session {
    fn start(ext: FakeExtension, command: Child) -> Self {
        let FakeExtension {
            host,
            to_host,
            mut from_host,
        } = ext;
        let (tx, looks) = std::sync::mpsc::channel();
        // Ends when the host's stdout closes, which dropping the session makes it do.
        std::thread::spawn(move || {
            while let Ok(Some(body)) = read_frame(&mut from_host) {
                if tx.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            command: Some(command),
            host,
            to_host,
            looks,
        }
    }

    /// The command's next request to the extension, or a failure when it ended or kept quiet.
    fn look(&mut self) -> Value {
        let until = Instant::now() + NEXT_LOOK;
        while Instant::now() < until {
            if let Ok(req) = self.looks.recv_timeout(Duration::from_millis(100)) {
                return req;
            }
            let ended = self.command.as_mut().unwrap().try_wait().unwrap();
            assert!(
                ended.is_none(),
                "the command ended ({ended:?}) instead of waiting"
            );
        }
        panic!("the command made no request within {NEXT_LOOK:?}: it is not waiting");
    }

    fn answer(&mut self, req: &Value, mut reply: Value) {
        reply["id"] = req["id"].clone();
        self.to_host
            .write_all(&encode(reply.to_string().as_bytes()))
            .unwrap();
        self.to_host.flush().unwrap();
    }

    fn refuse(&mut self, req: &Value, error: &str) {
        self.answer(
            req,
            json!({ "type": "error", "code": "site_not_allowed", "error": error }),
        );
    }

    /// What the command did once it was answered, within a bound.
    fn finish(&mut self) -> Output {
        let mut command = self.command.take().unwrap();
        let until = Instant::now() + NEXT_LOOK;
        while command.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "the command did not end");
            std::thread::sleep(Duration::from_millis(50));
        }
        command.wait_with_output().unwrap()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut command) = self.command.take() {
            let _ = command.kill();
            let _ = command.wait();
        }
        let _ = self.host.kill();
        let _ = self.host.wait();
    }
}

/// A `run` that somebody can be told about (`--notify always`, with `--no-open` and `SSOXY_NO_OPEN`
/// keeping the card and every window off the desktop), and its fake extension. `ask` is `SSOXY_ASK`.
fn attended_run(up: &common::FakeUpstream, dir: &tempfile::TempDir, ask: &str) -> Session {
    let ep = endpoint(dir);
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    ext.recv(); // ready
    let vars = [("SSOXY_ASK", Some(ask)), ("SSOXY_NO_OPEN", Some("1"))];
    let flags = ["--no-open", "--notify", "always"];
    Session::start(
        ext,
        spawn_run_as(&up.origin(), &ep, dir, &flags, &vars, &[]),
    )
}

/// Where somebody can be told, `run` waits for the Allow instead of stopping, looks every two
/// seconds, and goes on with the same call the moment the extension serves the site. With the
/// timing: refused at 0 s and at 2 s, served at 4 s.
#[test]
fn run_waits_for_the_allow_and_goes_on_with_the_same_call() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let mut session = attended_run(&up, &dir, "always");
    let started = Instant::now();
    for _ in 0..2 {
        let req = session.look();
        session.refuse(&req, REAL_REFUSAL);
    }
    let req = session.look();
    session.answer(
        &req,
        json!({ "type": "cookies", "cookies": [chrome_cookie("session", "/", None)] }),
    );
    let out = session.finish();
    let took = started.elapsed();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    // Two polls of 2 s; a loaded machine only makes it longer.
    assert!(took >= Duration::from_secs(4), "{took:?}");
    eprintln!("run waited {took:?} for the Allow, over 3 looks");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let body = stdout.split_once("\n\n").expect("probe output").1;
    let echo: Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(echo["cookie"], "session=session-value");
    // Said once, on stderr, in the extension's own words; never a value.
    let said = stderr(&out);
    assert_eq!(said.matches("ssoxy goes on by itself").count(), 1, "{said}");
    assert!(
        said.contains(&format!("ssoxy: {REAL_REFUSAL} ssoxy goes on")),
        "{said}"
    );
    assert!(!said.contains("session-value"), "{said}");
}

/// `ssoxy request` is the same read, so it waits too: refused at 0 s and 2 s, served at 4 s, and
/// its answer is the site's, on stdout.
#[test]
fn request_waits_for_the_allow_and_prints_the_sites_answer() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    ext.recv(); // ready
    let request = Command::new(BIN)
        .args(["request", &format!("{}/echo", up.origin())])
        .args(["--method", "extension", "--no-open", "--notify", "always"])
        .env("SSOXY_ASK", "always")
        .env("SSOXY_NO_OPEN", "1")
        .env("SSOXY_ENDPOINT", &ep)
        .env("SSOXY_HOME", dir.path())
        .env(
            "SSOXY_CONFIG",
            common::allow_hosts(dir.path(), &["127.0.0.1"]),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut session = Session::start(ext, request);
    let started = Instant::now();
    for _ in 0..2 {
        let req = session.look();
        session.refuse(&req, REAL_REFUSAL);
    }
    let req = session.look();
    session.answer(
        &req,
        json!({ "type": "cookies", "cookies": [chrome_cookie("session", "/", None)] }),
    );
    let out = session.finish();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(started.elapsed() >= Duration::from_secs(4));
    let echoed: Value = serde_json::from_slice(&out.stdout).expect("the site's answer");
    assert_eq!(echoed["cookie"], "session=session-value");
}

/// `--ask never` wins over everything that could tell the user: one look, and it stops.
#[test]
fn run_with_ask_never_does_not_wait_for_the_allow() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let mut session = attended_run(&up, &dir, "never");
    let req = session.look();
    session.refuse(&req, REAL_REFUSAL);
    let out = session.finish();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    assert!(out.stdout.is_empty(), "the command must not start");
    // Nothing else was asked of the extension: it did not wait.
    assert!(session.looks.try_recv().is_err(), "it looked again");
}

/// The first request of a run that the extension refuses, with dialogs on (`SSOXY_ASK=always`) and
/// ssoxy kept from opening anything by `flags` and the `SSOXY_NO_OPEN` variable (`None` removes it).
/// A refusal shows no dialog or page: only a missing login does either. Where a dialog could show
/// the run waits for the Allow (ADR 0049), so the run is stopped once it has made its request.
fn refused_run_request(flags: &[&str], no_open: Option<&str>) -> Value {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    ext.recv(); // ready
    let vars = [("SSOXY_ASK", Some("always")), ("SSOXY_NO_OPEN", no_open)];
    let mut run = spawn_run_as(&up.origin(), &ep, &dir, flags, &vars, &[]);
    let req = ext.recv();
    ext.send(json!({
        "type": "error",
        "id": req["id"],
        "code": "site_not_allowed",
        "error": "allow 127.0.0.1 in the ssoxy extension, then try again",
    }));
    run.kill().unwrap();
    run.wait().unwrap();
    ext.disconnect();
    req
}

/// `--no-open` alone keeps the extension from being asked to open its popup (ADR 0061).
#[test]
fn no_open_alone_keeps_the_popup_from_opening() {
    let req = refused_run_request(&["--no-open"], None);
    assert_eq!(req["type"], "cookies", "request: {req}");
    assert!(req.get("prompt").is_none(), "request: {req}");
}

/// So does `SSOXY_NO_OPEN` alone, which is how tests and agents say it.
#[test]
fn the_no_open_variable_alone_keeps_the_popup_from_opening() {
    let req = refused_run_request(&[], Some("1"));
    assert_eq!(req["type"], "cookies", "request: {req}");
    assert!(req.get("prompt").is_none(), "request: {req}");
}

/// An MCP server starts while the extension may not read the site, as one does when signed out
/// (ADR 0043): its host can't restart it after the user clicks Allow, and a server that exits is
/// shown as failed. The command runs, and its request is answered with the extension's own words.
#[test]
fn an_mcp_server_starts_while_the_extension_may_not_read_the_site() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    ext.recv(); // ready

    let run = spawn_run(&up.origin(), &ep, &dir, &["--mcp"]);
    let req = ext.recv();
    ext.send(json!({
        "type": "error",
        "id": req["id"],
        "code": "site_not_allowed",
        "error": "click Allow 127.0.0.1 in the ssoxy extension",
    }));

    let out = run.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("401"),
        "the site is never reached: {stdout}"
    );
    assert!(
        stderr(&out).contains("click Allow 127.0.0.1 in the ssoxy extension"),
        "{}",
        stderr(&out)
    );
    ext.disconnect();
}

/// An MCP server starts when no host listens, as when the browser isn't running yet or ssoxy isn't
/// set up in it (a plain command exits 70 for the second, as before), and its request gets a 401
/// that says what to do, and never the endpoint or the OS's words, which the child could print and
/// a notification would show: they are for stderr.
#[test]
fn an_mcp_server_starts_while_no_host_listens_and_its_401_holds_no_path() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let out = spawn_run(&up.origin(), &ep, &dir, &["--mcp"])
        .wait_with_output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("401"),
        "the site is never reached: {stdout}"
    );
    assert!(
        stdout.contains("extension_not_connected"),
        "the code is the one for an extension ssoxy can't use: {stdout}"
    );
    assert!(
        stdout.contains("Start the browser that has the ssoxy extension")
            || stdout.contains("ssoxy isn't set up in a browser yet"),
        "{stdout}"
    );
    assert!(
        !stdout.contains(&ep) && !stdout.contains("os error"),
        "the child is told no path: {stdout}"
    );
    // The source's own words, with the endpoint, are for stderr.
    assert!(
        stderr(&out).contains("native messaging host is not installed")
            || stderr(&out).contains("could not reach the ssoxy browser extension"),
        "{}",
        stderr(&out)
    );
}

/// The bridge of `ssoxy mcp` starts too, and answers its host's `initialize` itself, naming the
/// click: it stays up for the host to ask again once the user has allowed the site (ADR 0043).
#[test]
fn an_mcp_bridge_starts_while_the_extension_may_not_read_the_site() {
    use std::io::BufRead;
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    // The host listens only once it has said `ready`: a bridge started before that finds no host
    // and ends at once, with nothing on stdout.
    ext.recv();
    let FakeExtension {
        mut host,
        mut to_host,
        mut from_host,
    } = ext;
    // Whatever the bridge reads, the extension answers that the site isn't allowed.
    let answering = std::thread::spawn(move || {
        while let Ok(Some(body)) = read_frame(&mut from_host) {
            let req: Value = serde_json::from_slice(&body).unwrap();
            let said = json!({ "type": "error", "id": req["id"], "code": "site_not_allowed",
                "error": "click Allow 127.0.0.1 in the ssoxy extension" });
            let _ = to_host.write_all(&encode(said.to_string().as_bytes()));
            let _ = to_host.flush();
        }
    });
    let mut bridge = Command::new(BIN)
        .args(["mcp", &format!("{}/mcp", up.origin())])
        .args(["--method", "extension", "--no-open"])
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_ASK", "never")
        .env("SSOXY_ENDPOINT", &ep)
        .env("SSOXY_HOME", dir.path())
        .env(
            "SSOXY_CONFIG",
            common::allow_hosts(dir.path(), &["127.0.0.1"]),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ssoxy mcp");
    let mut stdin = bridge.stdin.take().unwrap();
    // Read, so that a full pipe never holds the bridge.
    let mut err = bridge.stderr.take().unwrap();
    let drain = std::thread::spawn(move || {
        let mut said = String::new();
        let _ = std::io::Read::read_to_string(&mut err, &mut said);
        said
    });
    let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}});
    writeln!(stdin, "{init}").unwrap();
    stdin.flush().unwrap();
    let mut out = std::io::BufReader::new(bridge.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    if line.is_empty() {
        // The bridge ended without answering: say how, or the failure explains nothing.
        let status = bridge.wait().unwrap();
        let _ = host.kill();
        panic!(
            "the bridge ended ({status}) before it answered: {}",
            drain.join().unwrap()
        );
    }
    let answer: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
    assert_eq!(answer["result"]["serverInfo"]["name"], "ssoxy", "{answer}");
    // Still running: the host would have shown a server that exited as failed.
    assert!(bridge.try_wait().unwrap().is_none());
    drop(stdin);
    // The bridge ends with its input, or the test stops here: a hang must not stall CI.
    let deadline = Instant::now() + Duration::from_secs(20);
    while bridge.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = bridge.kill();
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = host.kill();
    let _ = host.wait();
    answering.join().unwrap();
    // The extension's own words, with the detail, are for stderr.
    assert!(drain.join().unwrap().contains("click Allow 127.0.0.1"));
}

/// A running `ssoxy mcp` bridge, driven over its stdio as an MCP host would.
struct McpBridge {
    child: Child,
    stdin: Option<ChildStdin>,
    answers: std::sync::mpsc::Receiver<String>,
    stderr: std::thread::JoinHandle<String>,
    next_id: u64,
}

impl McpBridge {
    /// Starts it for `up` with the host(s) at `ep` (where they must have said `ready` already),
    /// with `more` flags, and has `initialize` answered.
    fn start(up: &common::FakeUpstream, dir: &tempfile::TempDir, ep: &str, more: &[&str]) -> Self {
        use std::io::BufRead;
        let mut child = Command::new(BIN)
            .args(["mcp", &format!("{}/mcp", up.origin())])
            .args(["--method", "extension", "--no-open"])
            .args(more)
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_ASK", "never")
            .env("SSOXY_ENDPOINT", ep)
            .env("SSOXY_HOME", dir.path())
            .env(
                "SSOXY_CONFIG",
                common::allow_hosts(dir.path(), &["127.0.0.1"]),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ssoxy mcp");
        let stdin = child.stdin.take();
        let mut err = child.stderr.take().unwrap();
        let stderr = std::thread::spawn(move || {
            let mut said = String::new();
            let _ = std::io::Read::read_to_string(&mut err, &mut said);
            said
        });
        // The bridge's answers, as they come: a read that waits for a line must not stall the test.
        let (lines, answers) = std::sync::mpsc::channel::<String>();
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                if lines.send(line).is_err() {
                    break;
                }
            }
        });
        let mut bridge = McpBridge {
            child,
            stdin,
            answers,
            stderr,
            next_id: 1,
        };
        let first = bridge.ask(
            "initialize",
            json!({"protocolVersion": "2025-11-25",
            "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}),
        );
        assert_eq!(first["result"]["serverInfo"]["name"], "ssoxy", "{first}");
        bridge
    }

    /// Sends a request and gives its answer.
    fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let stdin = self.stdin.as_mut().expect("the bridge's stdin is open");
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let line = self
                .answers
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no answer to {method}: the bridge ended or hung"));
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == id {
                return v;
            }
        }
    }

    /// A `tools/call` of a tool the fake upstream doesn't have: all that is asked is the answer's
    /// words, while the session can't be read.
    fn call(&mut self) -> Value {
        self.ask("tools/call", json!({"name": "echo", "arguments": {}}))
    }

    /// What the host is told of a refused call: the error's message.
    fn told(&mut self) -> String {
        let answer = self.call();
        answer["error"]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("the call was not refused: {answer}"))
            .to_owned()
    }

    fn running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// Ends it with its input, or kills it if it hangs, and gives what it wrote on stderr.
    fn finish(mut self) -> String {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                let _ = self.child.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        self.stderr.join().unwrap()
    }
}

/// A fake extension that answers each request with `site_not_allowed`, until it is dropped.
fn refusing(ext: FakeExtension) -> (Child, std::thread::JoinHandle<()>) {
    answering_with(ext, "site_not_allowed")
}

/// A fake extension that answers each request with the error `code`, until it is dropped.
fn answering_with(ext: FakeExtension, code: &'static str) -> (Child, std::thread::JoinHandle<()>) {
    let FakeExtension {
        host,
        mut to_host,
        mut from_host,
    } = ext;
    let answering = std::thread::spawn(move || {
        while let Ok(Some(body)) = read_frame(&mut from_host) {
            let req: Value = serde_json::from_slice(&body).unwrap();
            let said = json!({ "type": "error", "id": req["id"], "code": code,
                "error": "click Allow 127.0.0.1 in the ssoxy extension" });
            let _ = to_host.write_all(&encode(said.to_string().as_bytes()));
            let _ = to_host.flush();
        }
    });
    (host, answering)
}

/// The bridge of `ssoxy mcp` starts when no host listens, as when the browser isn't running yet or
/// the host isn't set up: its host would show an exited server as failed, and can't restart it. It
/// answers `initialize`, asks for the browser to be started when called (never telling the host the
/// endpoint or the OS's words), and asks again the next time, so the call after the browser is up
/// gets what it says then (ADR 0043).
#[test]
fn an_mcp_bridge_starts_while_no_host_listens_and_asks_again_on_each_call() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut bridge = McpBridge::start(&up, &dir, &ep, &[]);
    let said = bridge.told();
    // Which of the two words depends on whether a host is registered on the machine that runs
    // this: start the browser, or set ssoxy up.
    assert!(
        said.contains("Start the browser that has the ssoxy extension")
            || said.contains("ssoxy isn't set up in a browser yet"),
        "{said}"
    );
    assert!(
        !said.contains(&ep) && !said.contains("os error") && !said.contains("native messaging"),
        "the host is told only the fixed words: {said}"
    );
    assert!(bridge.running(), "the bridge ended");

    // The browser starts, and the extension says the site isn't allowed yet: the next calls say
    // that instead, with no restart of the server. (The read waits a few seconds between tries.)
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    ext.recv(); // ready
    let (mut host, answering) = refusing(ext);
    let until = Instant::now() + Duration::from_secs(60);
    let now_said = loop {
        let said = bridge.told();
        if said.contains("click its icon and click Allow") {
            break said;
        }
        assert!(
            Instant::now() < until,
            "still not reaching the host: {said}"
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(!now_said.contains("Start the browser"), "{now_said}");
    let stderr = bridge.finish();
    let _ = host.kill();
    let _ = host.wait();
    answering.join().unwrap();
    // What the source said, with the endpoint and the OS's words, is for stderr.
    // Which of the two depends on whether a host is registered on the machine that runs this.
    assert!(
        stderr.contains("native messaging host is not installed")
            || stderr.contains("could not reach the ssoxy browser extension"),
        "{stderr}"
    );
}

/// Two browsers with the extension connected and no `browser` chosen: ssoxy won't pick, which is
/// the user's to say. The bridge starts anyway and tells the host to pass `--browser`, with the
/// names, and not to start a browser or click Allow.
#[test]
fn an_mcp_bridge_starts_when_two_browsers_are_connected_and_says_to_choose() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut hosts = Vec::new();
    for browser in ["chrome", "edge"] {
        let mut ext = FakeExtension::connect(&ep, Some(browser));
        ext.recv(); // ready
        hosts.push(refusing(ext));
    }
    let mut bridge = McpBridge::start(&up, &dir, &ep, &[]);
    let said = bridge.told();
    assert!(said.contains("--browser chrome|edge"), "{said}");
    assert!(
        !said.contains("Start the browser") && !said.contains("click Allow"),
        "{said}"
    );
    assert!(bridge.running(), "the bridge ended");
    // Choosing one is what the words ask for: it then reads through that browser.
    bridge.finish();
    let mut chosen = McpBridge::start(&up, &dir, &ep, &["--browser", "edge"]);
    let said = chosen.told();
    assert!(said.contains("click its icon and click Allow"), "{said}");
    chosen.finish();
    for (mut host, answering) in hosts {
        let _ = host.kill();
        let _ = host.wait();
        answering.join().unwrap();
    }
}

/// An extension that never answers a read in time (the host's own `no_answer`, as for a browser
/// that is still starting) is the browser not answering. The bridge starts and stays, and says to
/// try again on every call, instead of exiting or telling the host to click Allow. The fake host
/// answers each read, so no call depends on how long a read is cached.
#[test]
fn an_mcp_bridge_says_the_browser_did_not_answer_and_stays() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    ext.recv(); // ready
    let (mut host, answering) = answering_with(ext, "no_answer");
    let mut bridge = McpBridge::start(&up, &dir, &ep, &[]);
    for _ in 0..2 {
        let said = bridge.told();
        assert!(said.contains("did not answer"), "{said}");
        assert!(
            !said.contains("click Allow") && !said.contains("Start the browser that has"),
            "{said}"
        );
        // Past the time a read is kept, so the next call reads again.
        std::thread::sleep(Duration::from_secs(4));
    }
    assert!(bridge.running(), "the bridge ended");
    let stderr = bridge.finish();
    let _ = host.kill();
    let _ = host.wait();
    answering.join().unwrap();
    // The extension's own words are for stderr.
    assert!(stderr.contains("could not read the cookies"), "{stderr}");
}

/// `ssoxy setup` asks the extension about a site only once the site is in `allow`: ssoxy would
/// not use its session otherwise, so "allowed in Chrome" would be no answer to "what is missing".
#[test]
fn setup_asks_the_extension_only_about_sites_in_allow() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let config = dir.path().join("setup.jsonc");
    let host = "127.0.0.1";
    std::fs::write(
        &config,
        json!({ "method": "extension", "sites": { "app": { "url": up.origin() } } }).to_string(),
    )
    .unwrap();
    let setup = |ep: &str, args: &[&str]| {
        Command::new(BIN)
            .arg("setup")
            .args(args)
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_ENDPOINT", ep)
            .env("SSOXY_HOME", dir.path())
            .env("SSOXY_CONFIG", &config)
            // Where the OS keeps a browser's files, so the check sees none of this machine's.
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path())
            .env("XDG_DATA_HOME", dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn ssoxy setup")
    };

    // Not in `allow`: said missing, with the fix, and the extension is never asked. Under `--json`
    // that is the contract's partial answer: `ok` false, `data.missing`, exit code 1 (ADR 0038).
    let mut ext = FakeExtension::connect(&ep, Some("chrome"));
    ext.recv(); // ready
    let out = setup(&ep, &["--json"]).wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let said: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(said["ok"], false, "{said}");
    let report = said["data"]["report"].as_str().unwrap();
    assert!(report.contains("app: not in `allow`"), "{said}");
    let missing = said["data"]["missing"].as_array().unwrap();
    assert!(
        missing.iter().any(|m| m
            .as_str()
            .unwrap()
            .contains(&format!("ssoxy allow add {host}"))),
        "{said}"
    );
    drop(ext.to_host);
    assert!(
        read_frame(&mut ext.from_host).unwrap().is_none(),
        "nothing was asked of the extension"
    );
    assert!(ext.host.wait().unwrap().success());

    // In `allow`: asked as `run` asks, and its answer is the line.
    let added = Command::new(BIN)
        .args(["allow", "add", host])
        .env("SSOXY_CONFIG", &config)
        .env("SSOXY_HOME", dir.path())
        .output()
        .unwrap();
    assert!(added.status.success(), "{}", stderr(&added));
    let mut ext = FakeExtension::connect(&ep, Some("chrome"));
    ext.recv(); // ready
    let child = setup(&ep, &[]);
    let req = ext.recv();
    assert_eq!(req["type"], "cookies", "{req}");
    ext.send(
        json!({ "type": "cookies", "id": req["id"], "cookies": [chrome_cookie("sid", "/", None)] }),
    );
    let out = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(said.contains("app: allowed in Chrome (1 cookie)"), "{said}");
    assert!(!said.contains("sid-value"), "no value is printed: {said}");
    ext.disconnect();
}

/// `ssoxy setup` counts `ssoxy web` as a user of the extension, in the browser `web` names: with
/// every site on the cookies method it still wants the host there, and with `web` on the cookies
/// method too it says the extension isn't needed (#247).
#[test]
fn setup_wants_the_extension_for_web_in_the_browser_it_names() {
    let dir = tempfile::tempdir().unwrap();
    let setup = |config: Value| {
        let file = dir.path().join("web.jsonc");
        std::fs::write(&file, config.to_string()).unwrap();
        let out = Command::new(BIN)
            .args(["setup", "--json"])
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_NO_OPEN", "1")
            .env("SSOXY_ENDPOINT", endpoint(&dir))
            .env("SSOXY_HOME", dir.path())
            .env("SSOXY_CONFIG", &file)
            .env("HOME", dir.path())
            .env("XDG_CONFIG_HOME", dir.path())
            .env("XDG_DATA_HOME", dir.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said: Value = serde_json::from_slice(&out.stdout).unwrap();
        (out.status.code(), said)
    };
    let sites =
        json!({ "app": { "url": "https://app.test", "method": "cookies", "browser": "chrome" } });
    let (code, said) = setup(json!({
        "web": { "method": "extension", "browser": "brave" }, "sites": sites }));
    let report = said["data"]["report"].as_str().unwrap();
    assert_eq!(code, Some(1), "{said}");
    assert!(
        report.contains("`ssoxy web` loads pages through the extension, in Brave."),
        "{report}"
    );
    assert!(!report.contains("None of your sites"), "{report}");
    let missing = said["data"]["missing"].to_string();
    assert!(missing.contains("ssoxy setup --browser brave"), "{missing}");
    let (code, said) = setup(json!({
        "web": { "method": "cookies" }, "sites": sites }));
    let report = said["data"]["report"].as_str().unwrap();
    assert_eq!(code, Some(0), "{said}");
    assert!(
        report.contains("not `ssoxy web`, uses the extension"),
        "{report}"
    );
    assert_eq!(said["data"]["missing"], json!([]), "{said}");
}

/// The dashboard's Health tab runs `ssoxy setup --json` and draws what it answers. The parser
/// quotes the value it refuses, here a command with a token in it (AGENTS.md).
#[test]
fn setup_answers_no_value_of_a_config_file_that_does_not_load() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("broken.jsonc");
    let config = json!({ "sites": {
        "app": { "url": "https://app.test", "command": "tool --token SECRET123" } } });
    std::fs::write(&file, config.to_string()).unwrap();
    let out = Command::new(BIN)
        .args(["setup", "--json"])
        .env("SSOXY_NOTIFY", "never")
        .env("SSOXY_NO_OPEN", "1")
        .env("SSOXY_ENDPOINT", endpoint(&dir))
        .env("SSOXY_HOME", dir.path())
        .env("SSOXY_CONFIG", &file)
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_DATA_HOME", dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("the config file can't be read"), "{said}");
    assert!(!said.contains("SECRET123"), "{said}");
}

#[test]
fn run_fails_fast_when_no_host_is_listening() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    for (more, start) in [
        (&[][..], "Start the browser that has the ssoxy extension"),
        (&["--browser", "brave"], "Start Brave"),
    ] {
        let started = Instant::now();
        let out = spawn_run(&up.origin(), &endpoint(&dir), &dir, more)
            .wait_with_output()
            .unwrap();
        let err = stderr(&out);
        if err.contains("could not reach the ssoxy browser extension") {
            // A working host is registered, as on a developer's machine: the browser is just
            // closed, so the command runs, and its request gets a 401 that says to start it.
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(stdout.starts_with("STATUS 401"), "stdout: {stdout}");
            assert!(stdout.contains(start), "stdout: {stdout}");
        } else {
            assert_eq!(out.status.code(), Some(70));
            assert!(
                (err.contains("ssoxy native messaging host is not installed")
                    && err.contains("--method cookies"))
                    || err.contains("which no longer exists"),
                "stderr: {err}"
            );
        }
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}

/// The request a fake extension gets, answered with one cookie, `browser=<its browser>`.
fn answer_as(ext: &mut FakeExtension, browser: &str) {
    let req = ext.recv();
    let mut cookie = chrome_cookie("browser", "/", None);
    cookie["value"] = json!(browser);
    ext.send(json!({ "type": "cookies", "id": req["id"], "cookies": [cookie] }));
}

/// The cookie header the upstream saw, from `ssoxy probe`'s output.
fn cookie_seen(out: &Output) -> Value {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let body = stdout.split_once("\n\n").expect("probe output").1;
    serde_json::from_str::<Value>(body.trim()).unwrap()["cookie"].clone()
}

#[test]
fn browser_picks_one_of_several_extensions_and_none_is_picked_alone() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut chrome = FakeExtension::connect(&ep, Some("chrome"));
    chrome.recv(); // ready
    let mut brave = FakeExtension::connect(&ep, Some("brave"));
    assert_eq!(brave.recv(), ready(json!("brave")));
    // Brave Origin has an endpoint of its own, though its extension says "brave" and the host
    // tells which it is by the browser that started it (docs/adr/0083-brave-origin.md).
    let mut origin = FakeExtension::connect(&ep, Some("brave-origin"));
    assert_eq!(origin.recv(), ready(json!("brave-origin")));

    // Without --browser, ssoxy says how to pick one, and asks neither.
    let out = spawn_run(&up.origin(), &ep, &dir, &[])
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(70), "{}", stderr(&out));
    assert!(
        stderr(&out).contains(
            "the ssoxy extension is connected in Chrome, Brave and Brave Origin: pick one with \
             --browser chrome|brave|brave-origin, or with \"browser\" in the config file"
        ),
        "{}",
        stderr(&out)
    );
    assert!(out.stdout.is_empty(), "the command must not start");

    for (name, ext) in [
        ("brave", &mut brave),
        ("brave-origin", &mut origin),
        ("chrome", &mut chrome),
    ] {
        let run = spawn_run(&up.origin(), &ep, &dir, &["--browser", name]);
        answer_as(ext, name);
        let out = run.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(cookie_seen(&out), format!("browser={name}"));
    }

    // One that isn't connected: the command runs, and its request gets a 401 that says so.
    let out = spawn_run(&up.origin(), &ep, &dir, &["--browser", "edge"])
        .wait_with_output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.starts_with("STATUS 401"), "stdout: {stdout}");
    assert!(
        stderr(&out).contains(
            "the ssoxy extension is not connected in Edge, only in Chrome, Brave and Brave Origin. \
             Start Edge if it has the extension, or pass --browser chrome|brave|brave-origin to use \
             another"
        ),
        "{}",
        stderr(&out)
    );
    // One the extension doesn't run in is a mistake in the arguments: exit code 2.
    let out = spawn_run(&up.origin(), &ep, &dir, &["--browser", "firefox"])
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        stderr(&out).contains("the ssoxy extension doesn't run in Firefox"),
        "{}",
        stderr(&out)
    );

    // With both Braves gone, Chrome is the only one: no --browser needed.
    brave.disconnect();
    origin.disconnect();
    let run = spawn_run(&up.origin(), &ep, &dir, &[]);
    answer_as(&mut chrome, "chrome");
    let out = run.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    chrome.disconnect();
}

#[test]
fn an_extension_in_a_browser_ssoxy_does_not_know_serves_only_without_browser() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    // A browser `browserId()` in background.js doesn't know says `"browser": null`.
    let mut other = FakeExtension::connect(&ep, None);
    assert_eq!(other.recv(), ready(json!(null)));

    let run = spawn_run(&up.origin(), &ep, &dir, &[]);
    answer_as(&mut other, "other");
    let out = run.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(cookie_seen(&out), "browser=other");

    let out = spawn_run(&up.origin(), &ep, &dir, &["--browser", "chrome"])
        .wait_with_output()
        .unwrap();
    assert!(
        stderr(&out).contains(
            "not connected in Chrome, only in a browser whose ssoxy extension doesn't say which"
        ),
        "{}",
        stderr(&out)
    );
    other.disconnect();
}

/// What `run` says when the extension in `browser` can't be served: the host told the extension
/// what to update, and tells `ssoxy` the same, naming the browser.
fn refused_run(
    up: &common::FakeUpstream,
    dir: &tempfile::TempDir,
    ext: &mut FakeExtension,
    more: &[&str],
) -> String {
    let first = ext.recv();
    assert_eq!(first["type"], "error", "{first}");
    assert_eq!(first["code"], "protocol_mismatch", "{first}");
    assert_eq!(first["protocol"], PROTOCOL, "the host's own: {first}");
    assert_eq!(first["version"], VERSION, "the host's own: {first}");
    // An extension older than 0.11 reads `error` and nothing else, and shows it.
    let said = first["error"].as_str().unwrap().to_owned();
    let out = spawn_run(&up.origin(), &endpoint(dir), dir, more)
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(70), "{}", stderr(&out));
    assert!(out.stdout.is_empty(), "the command must not start");
    assert!(stderr(&out).contains(&said), "{} / {said}", stderr(&out));
    said
}

#[test]
fn an_extension_from_before_protocol_2_is_told_to_update_by_the_host_and_by_run() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    // 0.10.0 says {browser} and no type.
    let mut old = FakeExtension::start(&endpoint(&dir), Some(json!({ "browser": "chrome" })));
    let said = refused_run(&up, &dir, &mut old, &["--browser", "chrome"]);
    assert!(
        said.starts_with("the ssoxy extension in Chrome is too old for ssoxy"),
        "{said}"
    );
    assert!(said.contains("`ssoxy setup --browser chrome`"), "{said}");
    old.disconnect();
}

#[test]
fn an_extension_that_says_nothing_is_the_stores_040_and_is_told_to_update() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    // 0.4.0 sends no message first: the host waits for it, then says so, with no browser to name.
    let started = Instant::now();
    let mut silent = FakeExtension::start(&endpoint(&dir), None);
    let said = refused_run(&up, &dir, &mut silent, &[]);
    assert!(
        started.elapsed() >= Duration::from_secs(2),
        "it waited for a hello"
    );
    assert!(
        said.starts_with(
            "the ssoxy extension (in a browser that doesn't say which it is) is too old for ssoxy"
        ),
        "{said}"
    );
    // With --browser chrome, ssoxy can't tell it is Chrome's, but says what it is: too old to say
    // its browser, which an update fixes.
    let out = spawn_run(
        &up.origin(),
        &endpoint(&dir),
        &dir,
        &["--browser", "chrome"],
    )
    .wait_with_output()
    .unwrap();
    let err = stderr(&out);
    assert!(
        err.contains("not connected in Chrome, only in a browser whose ssoxy extension")
            && err.contains("That extension is too old for ssoxy")
            && err.contains("if it is Chrome's, update it"),
        "{err}"
    );
    silent.disconnect();
}

/// ADR 0079: the host says in `ready` which version an older extension must update to.
#[test]
fn an_extension_older_than_ssoxy_needs_is_told_so_in_ready() {
    // (the version it says, what `ready` carries)
    for (version, update) in [
        (json!("0.0.2"), Some(MIN_EXTENSION)),
        (json!(MIN_EXTENSION), None),
        // A development build, and one with no version: no word.
        (json!("0.0.1"), None),
        (json!(null), None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut ext = FakeExtension::start(
            &endpoint(&dir),
            Some(json!({
                "type": "hello", "protocol": PROTOCOL, "version": version, "browser": "chrome",
            })),
        );
        let said = ext.recv();
        assert_eq!(said["type"], "ready", "{said}");
        assert_eq!(
            said.get("update_extension"),
            update.map(Value::from).as_ref(),
            "{version}: {said}"
        );
        ext.disconnect();
    }
}

#[test]
fn an_extension_that_speaks_a_newer_protocol_makes_ssoxy_the_one_to_update() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let mut newer = FakeExtension::start(
        &endpoint(&dir),
        Some(json!({
            "type": "hello", "protocol": PROTOCOL + 1, "version": "0.12.0", "browser": "edge",
        })),
    );
    let said = refused_run(&up, &dir, &mut newer, &["--browser", "edge"]);
    assert!(
        said.starts_with("the ssoxy extension 0.12.0 in Edge speaks protocol 3")
            && said.ends_with("Update ssoxy"),
        "{said}"
    );
    newer.disconnect();
}

#[test]
fn a_request_the_extension_does_not_know_asks_for_it_to_be_updated() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("edge"));
    ext.recv(); // ready
    let run = spawn_run(&up.origin(), &ep, &dir, &[]);
    let req = ext.recv();
    ext.send(json!({
        "type": "error", "id": req["id"], "code": "unsupported",
        "error": "this extension doesn't know requests of type cookies",
    }));
    let out = run.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(70));
    assert!(
        stderr(&out)
            .contains("the ssoxy extension in Edge is too old to read the cookies: update it"),
        "{}",
        stderr(&out)
    );
    ext.disconnect();
}

#[test]
fn a_second_host_of_the_same_browser_says_the_endpoint_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut first = FakeExtension::connect(&ep, Some("edge"));
    first.recv(); // ready
    // Another browser serves beside it.
    let mut other = FakeExtension::connect(&ep, Some("chromium"));
    assert_eq!(other.recv()["type"], "ready");

    let mut second = FakeExtension::connect(&ep, Some("edge"));
    let msg = second.recv();
    assert!(
        msg["error"].as_str().is_some_and(|e| e.starts_with(
            "another Edge profile or copy of the ssoxy extension in Edge is already serving ssoxy"
        )),
        "message: {msg}"
    );
    assert_eq!(msg["type"], "error");
    assert_eq!(msg["code"], "endpoint_taken");
    assert!(!second.host.wait().unwrap().success());
    first.disconnect();
    other.disconnect();
}

/// What `run` says for each state of the setup, and what `uninstall` leaves. Unix only: on Windows
/// `setup` writes the user's own `HKCU` keys.
#[cfg(unix)]
#[test]
fn run_names_the_broken_registration_and_uninstall_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let cli = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("HOME", home) // macOS
            .env("XDG_CONFIG_HOME", home.join(".config")) // Linux: the host manifests
            .env("XDG_DATA_HOME", home.join(".local/share")) // Linux: the extension
            .env("SSOXY_ENDPOINT", home.join("host.sock"))
            .env("SSOXY_HOME", home)
            .env("SSOXY_CONFIG", common::allow_hosts(home, &["example.test"]))
            .env("SSOXY_NOTIFY", "never")
            .env("SSOXY_ASK", "never") // nor dialogs
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let run = || {
        let target = "https://example.test/";
        let out = cli(&[
            "run",
            target,
            "--method",
            "extension",
            "--no-open",
            "--env",
            "T={token}",
            "--",
            "true",
            "{url}",
        ]);
        (out.status.code(), stderr(&out))
    };
    // `SSOXY_HOME` is `home`, so the extension is `home/extension` on every OS.
    let extension = home.join("extension");
    #[cfg(target_os = "linux")]
    let (chrome, chromium) = {
        let config = home.join(".config");
        (config.join("google-chrome"), config.join("chromium"))
    };
    #[cfg(target_os = "macos")]
    let (chrome, chromium) = {
        let support = home.join("Library/Application Support");
        (support.join("Google/Chrome"), support.join("Chromium"))
    };
    // Points the host manifest in `browser` at a program that no longer exists.
    let break_host = |browser: &std::path::Path| {
        let manifest = browser.join("NativeMessagingHosts/io.github.felipecrs.ssoxy.json");
        let mut m: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        m["path"] = json!(home.join("removed/ssoxy"));
        std::fs::write(&manifest, m.to_string()).unwrap();
    };

    let (code, said) = run();
    assert_eq!(code, Some(70), "{said}");
    assert!(said.contains("host is not installed"), "{said}");
    assert!(said.contains("--method cookies"), "{said}");
    // `ssoxy web` gets the same error, and takes its method only from the config file.
    let web = cli(&["web", "search", "rust"]);
    let said = stderr(&web);
    assert!(
        said.contains("host is not installed") && said.contains(r#""method": "cookies""#),
        "{said}"
    );
    for browser in ["chrome", "chromium"] {
        let out = cli(&["setup", "--browser", browser, "--unpacked"]);
        assert!(out.status.success(), "{}", stderr(&out));
    }
    let gone = "registered for chromium starts";
    break_host(&chromium);
    let (code, said) = run();
    assert_eq!(code, Some(0), "the command runs meanwhile: {said}");
    assert!(
        said.contains("could not reach") && said.contains(gone),
        "Chrome's host is fine, so its browser may just be closed: {said}"
    );
    break_host(&chrome);
    let (code, said) = run();
    assert_eq!(code, Some(70), "{said}");
    assert!(
        !said.contains("could not reach") && said.contains(gone) && said.contains("for chrome"),
        "every host is gone: {said}"
    );

    assert!(
        cli(&["uninstall", "--browser", "chromium"])
            .status
            .success()
    );
    assert!(
        !chromium.exists(),
        "the directories install made for Chromium"
    );
    assert!(
        extension.join("manifest.json").exists(),
        "Chrome still uses it"
    );
    std::fs::write(extension.join("notes.txt"), "the user's").unwrap();
    assert!(cli(&["uninstall", "--browser", "chrome"]).status.success());
    assert!(!extension.join("manifest.json").exists());
    assert!(
        extension.join("notes.txt").exists(),
        "only what install wrote goes"
    );
}

/// A web server that sends its sign-in page with a 401 to anyone who isn't sending the cookie
/// `session=session-value`, and a page of its own to anyone who is. Returns its port.
fn walled_server() -> u16 {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => request.extend_from_slice(&buf[..n]),
                }
            }
            let request = String::from_utf8_lossy(&request).to_lowercase();
            let (status, body) = match request.contains("session=session-value") {
                true => (
                    "200 OK",
                    "<!doctype html><title>Your page</title><main><h1>Your orders</h1><p>Two orders \
                     are waiting for you, and this text is only for a signed-in visitor.</p></main>",
                ),
                false => (
                    "401 Unauthorized",
                    "<!doctype html><title>Sign in</title><main><h1>Sign in</h1><form><input \
                     type=password name=p></form><p>Sign in to see your orders.</p></main>",
                ),
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    port
}

/// Starts `ssoxy web fetch <url> --method extension --render brave --json` with the extension at
/// `endpoint` and only `allowed` hosts allowed in its config. No notification, dialog or opened
/// page can come of it.
fn spawn_web_with_render(
    url: &str,
    endpoint: &str,
    dir: &tempfile::TempDir,
    allowed: &[&str],
) -> Child {
    Command::new(BIN)
        .args([
            "web",
            "fetch",
            url,
            "--method",
            "extension",
            "--render",
            "brave",
            "--json",
        ])
        .env("SSOXY_ENDPOINT", endpoint)
        .env("SSOXY_HOME", dir.path())
        .env("SSOXY_CONFIG", common::allow_hosts(dir.path(), allowed))
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .env("SSOXY_ASK", "never") // nor dialogs
        .env("SSOXY_NO_OPEN", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ssoxy web")
}

/// Ends this test binary if it is still running after `limit`: a read from the fake extension
/// blocks for good when `ssoxy` never asks it, and nothing else would fail the test.
fn watchdog(limit: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(limit);
        eprintln!("the test waited {limit:?} for the extension to be asked, and ssoxy never did");
        std::process::exit(101);
    });
}

/// What the extension was sent after `ssoxy` ended: the host closes when its stdin does.
fn sent_to_the_extension(mut ext: FakeExtension) -> Vec<Value> {
    drop(ext.to_host);
    let mut sent = Vec::new();
    while let Some(body) = read_frame(&mut ext.from_host).unwrap() {
        sent.push(serde_json::from_slice(&body).unwrap());
    }
    assert!(ext.host.wait().unwrap().success());
    sent
}

/// `--render` under the extension (ADR 0068): ssoxy's own browser loads the page, and the session
/// is the one the extension answers with, for the site it was asked about. The extension here is
/// the test process; the quiet fetch carries the page, so no browser has to be installed.
#[test]
fn web_reads_the_session_through_the_extension_for_a_browser_of_its_own() {
    // The quiet fetch is off where a proxy is set, and a browser would load the page.
    if ssoxy_core::proxy_in_use() {
        eprintln!("skipping: a proxy is set on this machine");
        return;
    }
    watchdog(Duration::from_secs(120));
    let port = walled_server();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("chrome"));
    assert_eq!(ext.recv(), ready(json!("chrome")));

    let url = format!("http://127.0.0.1:{port}/orders");
    let web = spawn_web_with_render(&url, &ep, &dir, &["127.0.0.1"]);
    // The page said sign in, and the session is what the extension says it is for this site.
    let req = ext.recv();
    assert_eq!(req["type"], "cookies", "request: {req}");
    assert_eq!(req["url"], url, "request: {req}");
    ext.send(json!({
        "type": "cookies",
        "id": req["id"],
        "cookies": [chrome_cookie("session", "/", None)],
    }));

    let out = web.wait_with_output().unwrap();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(
        !stderr(&out).contains("session-value"),
        "no cookie value in what it says"
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    let content = got["data"]["content"].as_str().unwrap_or_default();
    assert!(content.contains("Two orders are waiting"), "{got}");
    // The extension is the session's, and the browser that was named is the one that loads.
    assert_eq!(got["data"]["via"]["method"], "extension", "{got}");
    assert_eq!(got["data"]["via"]["browser"], "brave", "{got}");
    // Asked once, for the one site.
    assert_eq!(sent_to_the_extension(ext), Vec::<Value>::new());
}

/// The other gate of that pair: a host outside `allow` is never asked of the extension, whatever
/// the extension would answer. This one is also this machine, so its page doesn't load either
/// (ADR 0094).
#[test]
fn web_never_asks_the_extension_for_a_host_outside_allow_when_it_renders_in_its_own_browser() {
    if ssoxy_core::proxy_in_use() {
        eprintln!("skipping: a proxy is set on this machine");
        return;
    }
    let port = walled_server();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("chrome"));
    assert_eq!(ext.recv(), ready(json!("chrome")));

    let url = format!("http://127.0.0.1:{port}/orders");
    let web = spawn_web_with_render(&url, &ep, &dir, &["other.test"]);
    let out = web.wait_with_output().unwrap();
    assert!(
        !out.status.success(),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let got: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(got["error"]["code"], "site_not_allowed", "{got}");
    assert_eq!(got["error"]["host"], "127.0.0.1", "{got}");
    let sent = sent_to_the_extension(ext);
    assert!(
        sent.iter().all(|m| m["type"] != "cookies"),
        "sent: {sent:?}"
    );
}

/// The server says of each task whose result the host never read when it ends: `ssoxy mcp` holds
/// `until_end` while it serves. The task here is a call that waits on another call's load of the
/// same page, which the extension never answers.
#[test]
fn a_task_left_unread_when_the_server_ends_is_logged() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep, Some("chrome"));
    ext.recv(); // ready
    let config = dir.path().join("config.jsonc");
    std::fs::write(&config, "{}").unwrap();
    let mut server = Command::new(BIN)
        .args(["mcp", "--browser", "chrome"])
        .env("SSOXY_ENDPOINT", &ep)
        .env("SSOXY_HOME", dir.path())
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
    let mut stdin = server.stdin.take().unwrap();
    for id in [1, 2] {
        let call = json!({
            "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": {
                "name": "fetch",
                "arguments": { "url": "https://example.test/" },
                "_meta": {
                    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                    "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
                    "io.modelcontextprotocol/clientCapabilities": {
                        "extensions": { "io.modelcontextprotocol/tasks": {} },
                    },
                },
            },
        });
        writeln!(stdin, "{call}").unwrap();
    }
    // The call that joins the other's load turns into a task ten seconds later.
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let got: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(got["result"]["resultType"], "task", "{got}");
    drop(stdin);
    server.wait().unwrap();
    ext.disconnect();
    let log = std::fs::read_to_string(dir.path().join("log.jsonl")).unwrap();
    let lines = log
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap());
    let dropped: Vec<Value> = lines.filter(|l| l["event"] == "dropped").collect();
    assert_eq!(dropped.len(), 1, "{log}");
    assert_eq!(dropped[0]["task"], got["result"]["taskId"]);
    assert_eq!(
        dropped[0]["why"],
        "the server ended before the host read its result"
    );
}
