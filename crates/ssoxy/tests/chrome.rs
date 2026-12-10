//! End-to-end test of the extension method in a real browser: the extension that `install` writes,
//! loaded into Chrome on a throwaway profile, reached through the native messaging host `install`
//! registers, against the fake upstream from core's test harness. It needs Chrome and runs only when
//! `SSOXY_REQUIRE_BROWSER` is set (as it is in CI). It also checks that the extension reconnects by
//! itself once a missing host appears. On Windows the registration is the user's own
//! `HKCU` key and the extension goes to `%LOCALAPPDATA%\ssoxy`, so there the test refuses to run if
//! ssoxy is already set up for any browser, and removes both when it ends.
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_core::{config::BrowserKind, testkit as common};
use ssoxy_extension::EXTENSION_ID;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::mem::DropGuard;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_ssoxy");

/// `ssoxy <args>`, keeping what it writes in `home` where the OS allows it.
fn ssoxy(home: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .env("SSOXY_NOTIFY", "never") // no notifications on the developer's desktop
        .env("SSOXY_ASK", "never") // nor dialogs
        .env("SSOXY_STATE_DIR", home)
        .env("SSOXY_CONFIG", common::allow_hosts(home, &["127.0.0.1"])) // the fake site, not the test's subject
        .env("XDG_CONFIG_HOME", home) // Linux: the host manifest
        .env("XDG_DATA_HOME", home) // Linux: the extension
        .env("HOME", home) // macOS: both
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy")
}

/// The profile whose `NativeMessagingHosts` directory the browser reads, the host manifest that
/// `install` writes, and the extension's directory.
fn paths(home: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let manifest = Path::new("NativeMessagingHosts").join("io.github.felipecrs.ssoxy.json");
    #[cfg(target_os = "linux")]
    let (profile, extension) = (home.join("google-chrome"), home.join("ssoxy/extension"));
    #[cfg(target_os = "macos")]
    let (profile, extension) = {
        let support = home.join("Library/Application Support");
        (
            support.join("Google/Chrome"),
            support.join("ssoxy/extension"),
        )
    };
    #[cfg(unix)]
    let manifest = profile.join(manifest);
    #[cfg(windows)]
    let (profile, manifest, extension) = {
        let key = r"HKCU\Software\Google\Chrome\NativeMessagingHosts\io.github.felipecrs.ssoxy";
        let ssoxy =
            Path::new(&std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("ssoxy");
        let taken = Command::new("reg").args(["query", key]).output().unwrap();
        // Any browser's manifest would change what `run` says, and they all share the extension.
        let used = ["chrome", "edge", "brave", "chromium", "extension"].map(|d| ssoxy.join(d));
        assert!(
            !taken.status.success() && !used.iter().any(|d| d.exists()),
            "refusing to replace your own ssoxy setup ({key} or {}); run `ssoxy \
             uninstall --browser <browser>` for each browser first",
            ssoxy.display()
        );
        let manifest = ssoxy.join("chrome").join(manifest);
        (home.join("profile"), manifest, ssoxy.join("extension"))
    };
    (profile, manifest, extension)
}

/// A lab on 127.0.0.1 (the site the extension may read) and localhost (one it may not).
/// `/redir?to=` redirects; `/landing` beacons back every 100 ms while it is open; `/wait?<key>`
/// answers once the test puts `key` in `open`; `/login` sends itself to localhost once
/// `/wait?away` answers; `/trap` does the same on `/wait?trap`, and links to `/wait?snapshot`;
/// anything else is a plain page.
struct Lab {
    port: u16,
    /// Each request, as "host path".
    seen: Arc<Mutex<Vec<String>>>,
    open: Arc<Mutex<HashSet<String>>>,
}

fn lab() -> Lab {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let open = Arc::new(Mutex::new(HashSet::new()));
    let gates = open.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let log = log.clone();
            let gates = gates.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap_or_default();
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let mut host = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(h) = line.to_ascii_lowercase().strip_prefix("host:") {
                        host = h.trim().split(':').next().unwrap_or_default().to_owned();
                    }
                }
                log.lock().unwrap().push(format!("{host} {path}"));
                let body = match path.split('?').next().unwrap_or_default() {
                    "/redir" => {
                        let to = path.split_once("to=").map_or("/", |(_, t)| t);
                        let head = format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
                        let _ = (&conn).write_all(head.as_bytes());
                        return;
                    }
                    "/landing" => "<main>landing</main><script>setInterval(() => fetch('/beacon'), 100)</script>".to_owned(),
                    "/wait" => {
                        let key = path.split_once('?').map_or("", |(_, k)| k);
                        while !gates.lock().unwrap().contains(key) {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        "ok".to_owned()
                    }
                    "/login" => format!(
                        "<main>sign in</main><script>fetch('/wait?away').then(() => location = 'http://localhost:{port}/elsewhere')</script>"
                    ),
                    "/trap" => format!(
                        "<main>trap</main><a href='/wait?snapshot'>more</a><script>fetch('/wait?trap').then(() => location = 'http://localhost:{port}/elsewhere')</script>"
                    ),
                    _ => "<main>page</main>".to_owned(),
                };
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = (&conn).write_all(reply.as_bytes());
            });
        }
    });
    Lab { port, seen, open }
}

/// Waits up to 10 s for `done`.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
fn run_gets_the_cookies_from_the_extension_in_chrome() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let exe = cdp::executable(BrowserKind::Chrome).unwrap_or_else(|e| panic!("{e:#}"));
    let home = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let endpoint = home.path().join("host.sock").into_os_string();
    #[cfg(windows)]
    let endpoint = format!(
        r"\\.\pipe\ssoxy-test-{}",
        home.path().file_name().unwrap().to_string_lossy()
    );
    // A private endpoint, never a real host's. The browser hands its environment to the host.
    // SAFETY: the only test in this binary, before it starts any thread or process.
    unsafe { std::env::set_var("SSOXY_ENDPOINT", &endpoint) };

    let (profile, host_manifest, extension) = paths(home.path());
    let hidden = host_manifest.with_extension("hidden");
    let out = ssoxy(
        home.path(),
        &["install", "--browser", "chrome", "--unpacked"],
    );
    // Undoes `install` when the test ends, also when it fails: first the host manifest the test
    // hides at `hidden`, then the rest.
    let _uninstall = DropGuard::new((), |()| {
        let _ = std::fs::remove_file(&hidden);
        ssoxy(home.path(), &["uninstall", "--browser", "chrome"]);
    });
    assert!(out.status.success(), "install: {}", text(&out.stderr));
    // A user allows the site from the extension's popup, behind a browser prompt this test cannot
    // click. An unpacked extension gets the host permissions its manifest requires without one.
    let manifest = extension.join("manifest.json");
    let mut m: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    m["host_permissions"] = json!(["http://127.0.0.1/*"]);
    std::fs::write(&manifest, m.to_string()).unwrap();
    // The extension loads while its host is missing, as when an upgrade removed it.
    std::fs::rename(&host_manifest, &hidden).unwrap();

    let flags = ["--headless", "--enable-unsafe-extension-debugging"];
    let mut browser = cdp::Browser::launch(&exe, &profile, &flags).unwrap();
    let wait = Duration::from_secs(30);
    let loaded = browser
        .session
        .call(
            "Extensions.loadUnpacked",
            json!({ "path": extension }),
            wait,
        )
        .unwrap();
    assert_eq!(
        loaded["id"], EXTENSION_ID,
        "the manifest's key fixes the ID that the host manifest allows"
    );
    let up = common::start();
    let target = up.origin();
    let cookie = json!({ "name": "session", "value": "from-chrome", "url": target });
    browser
        .session
        .call("Storage.setCookies", json!({ "cookies": [cookie] }), wait)
        .unwrap();

    let env = "SSOXY_PROBE_URL={url}".to_owned();
    #[rustfmt::skip]
    let run = [
        "run", &target, "--method", "extension", "--no-open", "--env", "SSOXY_TOKEN={token}",
        "--env", &env,
        "--", BIN, "probe", "--bearer-env", "SSOXY_TOKEN", "--path", "/echo",
    ];
    let out = ssoxy(home.path(), &run);
    assert_eq!(out.status.code(), Some(70));
    assert!(
        text(&out.stderr).contains("host is not installed"),
        "{}",
        text(&out.stderr)
    );

    // Let the service worker start and fail to reach the missing host before it comes back.
    let started = Instant::now();
    while !browser
        .session
        .call("Target.getTargets", json!({}), wait)
        .unwrap()["targetInfos"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["type"] == "service_worker" && t["url"].as_str().unwrap().contains(EXTENSION_ID))
    {
        assert!(
            started.elapsed() < wait,
            "the extension's service worker never started"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    std::thread::sleep(Duration::from_secs(3));
    std::fs::rename(&hidden, &host_manifest).unwrap();
    let out = ssoxy(home.path(), &run);
    assert!(
        text(&out.stderr).contains("could not reach the ssoxy browser extension"),
        "nothing connects until the extension retries: {}",
        text(&out.stderr)
    );

    // The extension's alarm retries within a minute; until then the command gets a 401.
    let restored = Instant::now();
    let out = loop {
        let out = ssoxy(home.path(), &run);
        if text(&out.stdout).starts_with("STATUS 200")
            || restored.elapsed() > Duration::from_secs(90)
        {
            break out;
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(
        out.status.success(),
        "run: {}\nbrowser: {}",
        text(&out.stderr),
        browser.stderr_tail()
    );
    eprintln!(
        "reconnected {:?} after the host came back",
        restored.elapsed()
    );
    let stdout = text(&out.stdout);
    let body = stdout.split_once("\n\n").expect("probe output").1;
    let echo: Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(echo["cookie"], "session=from-chrome");

    // The extension said it runs in Chrome (its brands), so the host serves Chrome's endpoint:
    // --browser chrome reaches it, and --browser edge doesn't.
    let with = |b: &'static str| {
        let mut r = run.to_vec();
        r.splice(4..4, ["--browser", b]);
        r
    };
    let out = ssoxy(home.path(), &with("chrome"));
    assert!(
        out.status.success(),
        "--browser chrome: {}",
        text(&out.stderr)
    );
    let out = ssoxy(home.path(), &with("edge"));
    assert!(
        text(&out.stderr).contains("not connected in Edge, only in Chrome"),
        "--browser edge: {}",
        text(&out.stderr)
    );

    // ssoxy reads a page of an allowed site in a background tab, with the session, and
    // the tab closes. The tabs counted are web pages: the first read also opens the ssoxy group's
    // explainer tab (group.html), which stays.
    let pages = |browser: &mut cdp::Browser| {
        browser
            .session
            .call("Target.getTargets", json!({}), wait)
            .unwrap()["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| {
                t["type"] == "page"
                    && !t["url"]
                        .as_str()
                        .unwrap()
                        .starts_with(&format!("chrome-extension://{EXTENSION_ID}/"))
            })
            .count()
    };
    // Whether a page's address starts with `prefix`: where its navigation landed.
    let on = |browser: &mut cdp::Browser, prefix: &str| {
        browser
            .session
            .call("Target.getTargets", json!({}), wait)
            .unwrap()["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["type"] == "page" && t["url"].as_str().unwrap().starts_with(prefix))
    };
    let before = pages(&mut browser);
    let echo_url = url::Url::parse(&target).unwrap().join("/echo").unwrap();
    let page = ssoxy_extension::read_page(&echo_url, &json!({ "ready": "body" }))
        .unwrap_or_else(|e| panic!("{e:#}\nbrowser: {}", browser.stderr_tail()));
    assert_eq!(page["url"], echo_url.as_str());
    let html = page["html"].as_str().unwrap();
    assert!(html.contains("session=from-chrome"), "{html}");
    let closed = Instant::now();
    while pages(&mut browser) > before && closed.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(pages(&mut browser), before, "the background tab stays open");

    // A redirect to a site outside the read's scope is blocked before it goes out, and the tab
    // closes unread.
    let Lab { port, seen, open } = lab();
    let from = |path: &str| url::Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
    let scope = json!(["127.0.0.1"]);
    let started = Instant::now();
    let to = format!("http://localhost:{port}/landing");
    let page = ssoxy_extension::read_page(
        &from(&format!("/redir?to={to}")),
        &json!({ "ready": "main", "scope": scope }),
    )
    .unwrap_or_else(|e| panic!("{e:#}\nbrowser: {}", browser.stderr_tail()));
    assert_eq!(page["escaped"], true, "{page}");
    assert!(page.get("html").is_none(), "read anyway: {page}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    std::thread::sleep(Duration::from_secs(2));
    let beacons = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.as_str() == "localhost /beacon")
        .count();
    let landed = seen
        .lock()
        .unwrap()
        .iter()
        .any(|r| r.starts_with("localhost /landing"));
    assert!(!landed, "the redirect reached the other site");
    assert_eq!(beacons, 0, "the tab ran there: {beacons} beacons");
    assert_eq!(pages(&mut browser), before, "the escaped tab stays open");

    // A tab kept for the user stays while they go through pages the extension may not see.
    let login = from("/login");
    let read = json!({ "keep": true, "stop": ["/login"], "ready": "main", "scope": scope });
    let page = ssoxy_extension::read_page(&login, &read).unwrap();
    let tab = page["tab"].as_i64().expect("kept");
    open.lock().unwrap().insert("away".to_owned());
    until("the kept tab never got to localhost", || {
        on(&mut browser, "http://localhost:")
    });
    let busy =
        ssoxy_extension::read_page(&login, &json!({ "tab": tab, "op": "check", "marks": [] }));
    let e = format!("{:#}", busy.unwrap_err());
    assert!(e.contains("busy"), "{e}");
    assert_eq!(pages(&mut browser), before + 1, "the kept tab closed");
    ssoxy_extension::read_page(&login, &json!({ "tab": tab, "op": "close" })).unwrap();
    let closed = Instant::now();
    while pages(&mut browser) > before && closed.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(pages(&mut browser), before);

    // A tab that leaves the scope while its page is being read is not kept: the page goes
    // elsewhere while the snapshot waits on its link, so the snapshot's frame goes away and the
    // read ends through its catch.
    let read =
        json!({ "keep": true, "stop": ["/trap"], "ready": "main", "linked": "a", "scope": scope });
    let reading = {
        let trap = from("/trap");
        std::thread::spawn(move || ssoxy_extension::read_page(&trap, &read))
    };
    let held = || {
        seen.lock()
            .unwrap()
            .iter()
            .any(|r| r == "127.0.0.1 /wait?snapshot")
    };
    until("the read never fetched the link", held);
    open.lock().unwrap().insert("trap".to_owned());
    until("the guard never closed the tab", || {
        pages(&mut browser) == before
    });
    open.lock().unwrap().insert("snapshot".to_owned());
    let page = reading.join().unwrap().unwrap();
    assert_eq!(page["escaped"], true, "{page}");
    assert!(page.get("tab").is_none(), "kept: {page}");

    // A site the user did not allow: no tab, and the error says how to allow it.
    let other = url::Url::parse("http://localhost:9/").unwrap();
    let e = ssoxy_extension::read_page(&other, &json!({})).unwrap_err();
    assert!(format!("{e:#}").contains("not allowed"), "{e:#}");
    // ssoxy asks the user to allow the site only on this error.
    assert!(e.is::<ssoxy_extension::NotAllowed>(), "{e:#}");
    // It names the parent domain the site's session covers, as the popup offers it.
    let sub = url::Url::parse("http://a.b.localhost:9/").unwrap();
    let e = ssoxy_extension::read_page(&sub, &json!({"scope": ["*.b.localhost"]})).unwrap_err();
    assert!(
        format!("{e:#}").contains(r#""Allow *.b.localhost""#),
        "{e:#}"
    );
    browser.close();
}
