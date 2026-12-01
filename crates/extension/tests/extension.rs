//! End-to-end tests of the extension method, with no browser. The test process plays the
//! extension: it starts the native host the way the browser does and answers the host's requests
//! over the host's stdio, while `ssoxy-extension run` reaches the host over its local endpoint and
//! proxies to the fake upstream from core's test harness.
use serde_json::{Value, json};
use ssoxy_core::testkit as common;
use ssoxy_extension::{encode, read_frame};
use std::io::Write;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy-extension");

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
    /// Starts the host as the browser does: `<path> chrome-extension://<id>/`.
    fn connect(endpoint: &str) -> Self {
        let mut host = Command::new(BIN)
            .arg("chrome-extension://test/")
            .env("SSOXY_ENDPOINT", endpoint)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn the native host");
        Self {
            to_host: host.stdin.take().unwrap(),
            from_host: host.stdout.take().unwrap(),
            host,
        }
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

/// Starts `ssoxy-extension run <target> --token-env ... -- ssoxy-extension probe` without waiting.
fn spawn_run(target: &str, endpoint: &str, state: &tempfile::TempDir) -> Child {
    Command::new(BIN)
        .args(["run", target, "--no-open"])
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .args(["--token-env", "SSOXY_TOKEN"])
        .args(["--env", &format!("SSOXY_PROBE_URL={target}")])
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
        .env("SSOXY_STATE_DIR", state.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ssoxy-extension run")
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
    let mut ext = FakeExtension::connect(&ep);
    assert_eq!(ext.recv(), json!({ "ready": true }));

    let run = spawn_run(&up.origin(), &ep, &dir);
    let req = ext.recv();
    assert_eq!(req["url"], format!("{}/", up.origin()), "request: {req}");
    let cross_site = json!({ "topLevelSite": "https://other.test", "hasCrossSiteAncestor": false });
    ext.send(json!({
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

#[test]
fn run_stops_when_the_extension_may_not_read_the_site() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut ext = FakeExtension::connect(&ep);
    ext.recv(); // ready

    let run = spawn_run(&up.origin(), &ep, &dir);
    let req = ext.recv();
    ext.send(json!({
        "id": req["id"],
        "error": "the ssoxy extension is not allowed to read cookies for 127.0.0.1",
    }));

    let out = run.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(70));
    assert!(stderr(&out).contains("not allowed to read cookies for 127.0.0.1"));
    assert!(out.stdout.is_empty(), "the command must not start");
    ext.disconnect();
}

#[test]
fn run_fails_fast_when_no_host_is_listening() {
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let out = spawn_run(&up.origin(), &endpoint(&dir), &dir)
        .wait_with_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(70));
    assert!(
        stderr(&out).contains("ssoxy native messaging host is not installed")
            || stderr(&out).contains("could not reach the ssoxy browser extension"),
        "stderr: {}",
        stderr(&out)
    );
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_second_host_says_the_endpoint_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let ep = endpoint(&dir);
    let mut first = FakeExtension::connect(&ep);
    first.recv(); // ready

    let mut second = FakeExtension::connect(&ep);
    let msg = second.recv();
    assert!(
        msg["error"]
            .as_str()
            .is_some_and(|e| e.contains("already serving ssoxy")),
        "message: {msg}"
    );
    assert!(!second.host.wait().unwrap().success());
    first.disconnect();
}
