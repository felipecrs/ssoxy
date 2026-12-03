//! End-to-end tests for `ssoxy-browser` with a real browser on a temporary profile, against the
//! fake upstream from core's test harness. They need Chrome (or another Chromium build in
//! `SSOXY_BROWSER_PATH`) and run only when `SSOXY_REQUIRE_BROWSER` is set (as it is in CI), so a
//! routine `mise run check` never launches a browser on the developer's machine.
//!
//! The "Allow remote debugging?" dialog cannot be clicked here, so the browser starts with
//! `--remote-debugging-port=0` instead of the chrome://inspect toggle. Chromium announces that
//! server in the same `DevToolsActivePort` file and serves the same browser endpoint, minus the
//! dialog, so everything after the click is covered.
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_core::config::BrowserKind;
use ssoxy_core::testkit as common;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy-browser");

/// The real-browser tests run only when asked, so a routine check never spawns a browser.
fn browser() -> Option<PathBuf> {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return None;
    }
    match cdp::executable(BrowserKind::Chrome) {
        Ok(p) => Some(p),
        Err(e) => panic!("{e:#}"),
    }
}

/// `ssoxy-browser <args>`, using `exe` and the profile in `dir`.
fn ssoxy(exe: &Path, dir: &Path, args: &[&str]) -> Output {
    let state = tempfile::tempdir().unwrap();
    Command::new(BIN)
        .args(args)
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .env("SSOXY_ASK", "never") // nor dialogs
        .env(cdp::BROWSER_PATH_ENV, exe)
        .env("SSOXY_USER_DATA_DIR", dir)
        .env("SSOXY_STATE_DIR", state.path())
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy-browser")
}

/// `ssoxy-browser run <up> --browser chrome` around the probe, which echoes what reached upstream.
fn run_probe(up: &common::FakeUpstream, exe: &Path, dir: &Path, probe: &[&str]) -> Output {
    let target = up.origin();
    let env = "SSOXY_PROBE_URL={url}".to_owned();
    #[rustfmt::skip]
    let mut args = vec![
        "run", &target, "--browser", "chrome", "--env", "SSOXY_TOKEN={token}",
        "--no-open", "--env", &env, "--", BIN, "probe", "--bearer-env", "SSOXY_TOKEN",
    ];
    args.extend_from_slice(probe);
    ssoxy(exe, dir, &args)
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// What the fake upstream echoed back through the probe.
fn echoed(out: &Output) -> Value {
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "stderr: {}", text(&out.stderr));
    let body = stdout.split_once("\n\n").map_or("", |(_, b)| b);
    serde_json::from_str(body.trim()).expect(&stdout)
}

fn assert_session_reached_upstream(out: &Output) {
    let v = echoed(out);
    let stderr = text(&out.stderr);
    let cookie = v["cookie"].as_str().unwrap_or_default();
    for want in [
        format!("sid={}", common::SESSION_VALUE),
        format!("keep={}", common::PERSISTENT_VALUE),
    ] {
        assert!(cookie.contains(&want), "missing {want} in {cookie:?}");
    }
    for value in [common::SESSION_VALUE, common::PERSISTENT_VALUE] {
        assert!(
            !stderr.contains(value),
            "a cookie value reached stderr: {stderr}"
        );
    }
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A throwaway headless browser on `dir` at `url`, with a debugging port: it stands in for a
/// browser with remote debugging allowed at chrome://inspect, minus the dialog. Returns once it
/// has written `DevToolsActivePort`, with the test's own connection to it.
fn debuggable_browser(exe: &Path, dir: &Path, url: &str) -> (KillOnDrop, cdp::Session) {
    let browser = KillOnDrop(
        Command::new(exe)
            .arg(format!("--user-data-dir={}", dir.display()))
            .args([
                "--remote-debugging-port=0",
                "--headless",
                "--no-first-run",
                "--no-default-browser-check",
                cdp::UPDATER_OFF,
                url,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let port_file = dir.join("DevToolsActivePort");
    let (port, path) = loop {
        let lines = std::fs::read_to_string(&port_file).unwrap_or_default();
        let mut lines = lines.lines();
        if let (Some(Ok(port)), Some(path)) = (lines.next().map(str::parse), lines.next()) {
            break (port, path.to_owned());
        }
        assert!(Instant::now() < deadline, "no DevToolsActivePort");
        std::thread::sleep(Duration::from_millis(100));
    };
    let session = cdp::Session::connect(port, &path, Duration::from_secs(10)).unwrap();
    (browser, session)
}

/// Polls the browser until `/login` has set both cookies. A new profile answers its first
/// `Storage.getCookies` only once its cookie store has loaded, which takes 3 to 5 s on an idle
/// Windows runner and over 10 s beside the suite's other browsers, so each call gets the minute
/// ssoxy itself gives that call (`cdp::ANSWER`).
fn wait_for_login(session: &mut cdp::Session) {
    let deadline = Instant::now() + cdp::ANSWER;
    loop {
        let r = session
            .call("Storage.getCookies", json!({}), cdp::ANSWER)
            .unwrap();
        let names: Vec<&str> = r["cookies"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        if names.contains(&"sid") && names.contains(&"keep") {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "login never set cookies: {names:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Target ids of the pages open on `origin`.
fn pages_on(session: &mut cdp::Session, origin: &str) -> Vec<String> {
    let t = session
        .call("Target.getTargets", json!({}), Duration::from_secs(10))
        .unwrap();
    let pages = t["targetInfos"].as_array().unwrap().iter();
    pages
        .filter(|p| p["type"] == "page" && p["url"].as_str().unwrap().starts_with(origin))
        .map(|p| p["targetId"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn browser_makes_the_requests() {
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let login = format!("{}/login", up.origin());
    let (_browser, mut session) = debuggable_browser(&exe, dir.path(), &login);
    wait_for_login(&mut session);
    // A double-submit CSRF cookie, which a write copies into its header and a read does not.
    let xsrf =
        json!({ "cookies": [{ "name": "XSRF-TOKEN", "value": "x%3Dy", "url": up.origin() }] });
    let t = Duration::from_secs(10);
    session.call("Storage.setCookies", xsrf, t).unwrap();

    // Through the tab already on the site: the browser attaches its own cookies.
    let get = run_probe(&up, &exe, dir.path(), &[]);
    assert_session_reached_upstream(&get);
    assert_eq!(echoed(&get)["csrf"], json!({}));
    let rpc = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    let post = echoed(&run_probe(&up, &exe, dir.path(), &["--data", rpc]));
    assert_eq!(post["method"], "POST");
    assert_eq!(post["body"], rpc);
    let sid = format!("sid={}", common::SESSION_VALUE);
    assert!(post["cookie"].as_str().unwrap().contains(&sid), "{post}");
    assert_eq!(post["csrf"], json!({ "x-xsrf-token": "x=y" }), "{post}");

    // Requests in flight at the same time share the one connection, and each caller gets its own
    // answer back.
    let many = run_probe(&up, &exe, dir.path(), &["--concurrent", "12"]);
    let lines = text(&many.stdout);
    assert!(many.status.success(), "stderr: {}", text(&many.stderr));
    assert_eq!(
        lines.lines().filter(|l| *l == "STATUS 200 MATCH").count(),
        12,
        "{lines}"
    );

    // With no tab on the site, ssoxy opens one in the background and closes it afterwards.
    let blank = json!({ "url": "about:blank" });
    let t = Duration::from_secs(10);
    session.call("Target.createTarget", blank, t).unwrap();
    for id in pages_on(&mut session, &up.origin()) {
        session
            .call("Target.closeTarget", json!({ "targetId": id }), t)
            .unwrap();
    }
    assert_session_reached_upstream(&run_probe(&up, &exe, dir.path(), &[]));
    // Target.closeTarget answers before the tab is gone from the list.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let left = pages_on(&mut session, &up.origin());
        if left.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "ssoxy left its tab open: {left:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn a_redirect_to_a_login_site_reads_as_an_expired_session() {
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let login = format!("{}/login", up.origin());
    let (_browser, mut session) = debuggable_browser(&exe, dir.path(), &login);
    wait_for_login(&mut session);
    // `/sso` redirects to another origin with no CORS headers, which fetch reports as a network
    // error: without a second look that is a 502, and no login page opens.
    let out = run_probe(&up, &exe, dir.path(), &["--path", "/sso", "--accept-json"]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(
        stdout.contains("STATUS 401"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stderr.contains("expired"), "stderr: {stderr}");
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn a_redirect_the_page_s_csp_blocks_reads_as_an_expired_session() {
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    // The tab's page only lets it connect to its own origin, so the browser blocks the redirect
    // to the login site itself, for the second look's `no-cors` GET too.
    let login = format!("{}/csp-login", up.origin());
    let (_browser, mut session) = debuggable_browser(&exe, dir.path(), &login);
    wait_for_login(&mut session);
    let out = run_probe(&up, &exe, dir.path(), &["--path", "/sso", "--accept-json"]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(
        stdout.contains("STATUS 401"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stderr.contains("expired"), "stderr: {stderr}");
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn a_request_the_page_s_csp_blocks_outright_stays_a_502() {
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    // The page may connect nowhere, so CSP blocks `/sso` itself, and reports it under the same URL
    // as a blocked redirect hop.
    let login = format!("{}/csp-none-login", up.origin());
    let (_browser, mut session) = debuggable_browser(&exe, dir.path(), &login);
    wait_for_login(&mut session);
    let out = run_probe(&up, &exe, dir.path(), &["--path", "/sso"]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(
        stdout.contains("STATUS 502"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(!stderr.contains("expired"), "stderr: {stderr}");
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn a_sandboxed_tab_gives_way_to_one_ssoxy_opens() {
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    // The page has no origin to send the site's cookies from, though its URL is on the target.
    let login = format!("{}/sandboxed-login", up.origin());
    let (_browser, mut session) = debuggable_browser(&exe, dir.path(), &login);
    wait_for_login(&mut session);
    assert_session_reached_upstream(&run_probe(&up, &exe, dir.path(), &[]));
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn a_redirect_within_the_origin_to_a_failing_url_stays_a_502() {
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let login = format!("{}/login", up.origin());
    let (_browser, mut session) = debuggable_browser(&exe, dir.path(), &login);
    wait_for_login(&mut session);
    // `/inside-hangup` redirects to `/hangup`, which hangs up: a network error, not a login page.
    let out = run_probe(&up, &exe, dir.path(), &["--path", "/inside-hangup"]);
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert!(
        stdout.contains("STATUS 502"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(!stderr.contains("expired"), "stderr: {stderr}");
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn a_browser_that_quits_is_reported_once() {
    use std::io::{BufRead, BufReader, Read};
    let Some(exe) = browser() else { return };
    let up = common::start();
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let login = format!("{}/login", up.origin());
    let (browser, mut session) = debuggable_browser(&exe, dir.path(), &login);
    wait_for_login(&mut session);
    let target = up.origin();
    let env = "SSOXY_PROBE_URL={url}".to_owned();
    #[rustfmt::skip]
    let args = [
        "run", &target, "--browser", "chrome", "--env", "SSOXY_TOKEN={token}", "--no-open",
        "--env", &env, "--", BIN, "probe", "--bearer-env", "SSOXY_TOKEN", "--delay-secs", "3",
        "--concurrent", "3",
    ];
    let mut ssoxy = Command::new(BIN)
        .args(args)
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .env("SSOXY_ASK", "never") // nor dialogs
        .env(cdp::BROWSER_PATH_ENV, &exe)
        .env("SSOXY_USER_DATA_DIR", dir.path())
        .env("SSOXY_STATE_DIR", state.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ssoxy-browser");
    // The probe says it is waiting once ssoxy is connected and its proxy is up: quit the browser.
    let mut stdout = BufReader::new(ssoxy.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "WAITING");
    drop(session);
    drop(browser);

    let out = ssoxy.wait_with_output().unwrap();
    let mut probe = String::new();
    stdout.read_to_string(&mut probe).unwrap();
    let stderr = text(&out.stderr);
    assert_eq!(
        probe.matches("STATUS 502").count(),
        3,
        "{probe}\nstderr: {stderr}"
    );
    assert_eq!(
        stderr.matches("lost its connection to Chrome").count(),
        1,
        "three failed requests, one notice: {stderr}"
    );
}

/// `--browser chrome` refuses with a message naming `policy`. Needs a browser.
fn assert_policy_refuses(policy: &str) {
    let exe = browser().expect("a browser");
    let dir = tempfile::tempdir().unwrap();
    let up = common::start();
    let out = run_probe(&up, &exe, dir.path(), &[]);
    let stderr = text(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!("(the {policy} policy)")),
        "{stderr}"
    );
}

/// CI's Linux job runs this in a step of its own, with RemoteDebuggingAllowed set to false in
/// Chrome's managed policies (`.github/workflows/ci.yaml`).
#[test]
#[ignore = "needs RemoteDebuggingAllowed set to false"]
fn policy_disallowing_remote_debugging_stops_the_backend() {
    assert_policy_refuses("RemoteDebuggingAllowed");
}

/// CI's Linux job runs this in a step of its own, with DeveloperToolsAvailability set to 2
/// (disallowed) in Chrome's managed policies (`.github/workflows/ci.yaml`).
#[test]
#[ignore = "needs DeveloperToolsAvailability set to 2"]
fn policy_disallowing_devtools_stops_the_backend() {
    assert_policy_refuses("DeveloperToolsAvailability");
}

/// `serve`'s sign-in page in a real browser, signed in: Allow sends the host its code. The form's
/// POST must carry the page's own Origin, which Chromium sends as `null` from a page with
/// `Referrer-Policy: no-referrer`.
#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn serve_s_allow_button_sends_the_host_its_code() {
    use base64::Engine;
    use std::io::{Read, Write};
    use std::sync::{Arc, atomic::AtomicBool};
    let Some(exe) = browser() else { return };
    let up = common::start();

    // The host's redirect: records the first request it gets.
    let host = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let redirect = format!("http://{}/callback", host.local_addr().unwrap());
    let (got, arrived) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut conn, _) = host.accept().unwrap();
        let mut buf = [0; 4096];
        let n = conn.read(&mut buf).unwrap_or(0);
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\ndone");
        let line = text(&buf[..n]).lines().next().unwrap_or("").to_owned();
        let _ = got.send(line);
    });

    let state = tempfile::tempdir().unwrap();
    let args = ssoxy_core::serve::ServeArgs {
        url: format!("{}/mcp", up.origin()).parse().unwrap(),
        port: 0,
        login_url: None,
        state_dir: Some(state.path().to_owned()),
    };
    let signed_in = Arc::new(common::Login(AtomicBool::new(true), Default::default()));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            tx.send(ssoxy_core::serve::start(args, signed_in).await.unwrap())
                .unwrap();
            std::future::pending::<()>().await
        });
    });
    let base = format!("http://127.0.0.1:{}", rx.recv().unwrap());
    // A client_id as /register makes it: the registration itself.
    let registration = json!({ "name": "Test host", "redirect_uris": [&redirect] }).to_string();
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let client_id = format!("ssoxy-registered.{}", b64.encode(registration));
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("response_type", "code"),
            ("client_id", &client_id),
            ("redirect_uri", &redirect),
            (
                "code_challenge",
                "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            ),
            ("code_challenge_method", "S256"),
            ("state", "st-1"),
        ])
        .finish();

    let dir = tempfile::tempdir().unwrap();
    let (_browser, mut session) =
        debuggable_browser(&exe, dir.path(), &format!("{base}/authorize?{query}"));
    let port: u16 = std::fs::read_to_string(dir.path().join("DevToolsActivePort"))
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let page = pages_on(&mut session, &base)
        .pop()
        .expect("the sign-in page");
    let mut page =
        cdp::Session::connect(port, &format!("/devtools/page/{page}"), cdp::ANSWER).unwrap();
    let eval = |page: &mut cdp::Session, js: &str| {
        let r = page.call("Runtime.evaluate", json!({ "expression": js }), cdp::ANSWER);
        r.unwrap()["result"]["value"].clone()
    };
    // The page shows Allow once its check finds the session.
    let deadline = Instant::now() + Duration::from_secs(30);
    while eval(&mut page, r#"document.getElementById("in").hidden"#) != json!(false) {
        assert!(Instant::now() < deadline, "the page never showed Allow");
        std::thread::sleep(Duration::from_millis(200));
    }
    eval(
        &mut page,
        r#"document.querySelector("button[value=allow]").click()"#,
    );
    let line = arrived
        .recv_timeout(Duration::from_secs(30))
        .unwrap_or_else(|_| {
            let body = eval(&mut page, "document.body.innerText");
            panic!("Allow never reached the host; the page says: {body}")
        });
    assert!(
        line.starts_with("GET /callback?code=") && line.contains("state=st-1"),
        "{line}"
    );
}
