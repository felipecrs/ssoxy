//! End-to-end test of the extension method in a real browser: the extension that `setup` writes,
//! loaded into Chrome on a throwaway profile, reached through the native messaging host `setup`
//! registers, against the fake upstream from core's test harness. It needs Chrome and runs only when
//! `SSOXY_REQUIRE_BROWSER` is set (as it is in CI). It also checks that the extension reconnects by
//! itself once a missing host appears. On Windows the registration is the user's own
//! `HKCU` key, so there the test refuses to run if ssoxy is already set up for any browser, and
//! removes it when it ends. Everything else ssoxy writes goes under `SSOXY_HOME`, a temporary folder.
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
        .env("SSOXY_HOME", home)
        .env("SSOXY_CONFIG", common::allow_hosts(home, &["127.0.0.1"])) // the fake site, not the test's subject
        .env("XDG_CONFIG_HOME", home) // Linux: the host manifest
        .env("XDG_DATA_HOME", home) // Linux: the extension
        .env("HOME", home) // macOS: both
        .stdin(Stdio::null())
        .output()
        .expect("spawn ssoxy")
}

/// The profile whose `NativeMessagingHosts` directory the browser reads, the host manifest that
/// `setup` writes, and the extension's directory.
fn paths(home: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let manifest = Path::new("NativeMessagingHosts").join("io.github.felipecrs.ssoxy.json");
    // `SSOXY_HOME` is `home`: the extension, and on Windows the host manifest, are under it.
    let extension = home.join("extension");
    #[cfg(target_os = "linux")]
    let profile = home.join("google-chrome");
    #[cfg(target_os = "macos")]
    let profile = home.join("Library/Application Support/Google/Chrome");
    #[cfg(unix)]
    let manifest = profile.join(manifest);
    #[cfg(windows)]
    let (profile, manifest) = {
        // The registry is the user's own: any browser's key would change what `run` says.
        let keys = [
            r"Google\Chrome",
            r"Microsoft\Edge",
            r"BraveSoftware\Brave-Browser",
            "Chromium",
        ]
        .map(|vendor| {
            format!(r"HKCU\Software\{vendor}\NativeMessagingHosts\io.github.felipecrs.ssoxy")
        });
        for key in &keys {
            let taken = Command::new("reg").args(["query", key]).output().unwrap();
            assert!(
                !taken.status.success(),
                "refusing to replace your own ssoxy setup ({key}); run `ssoxy uninstall \
                 --browser <browser>` for each browser first"
            );
        }
        let manifest = home
            .join("hosts/chrome")
            .join(manifest.file_name().unwrap());
        (home.join("profile"), manifest)
    };
    (profile, manifest, extension)
}

/// A lab on 127.0.0.1 (the site the extension may read) and localhost (one it may not).
/// `/probe` is a page with a value of each kind a probe must never give back, and `/data.json` the
/// JSON it requests; `/redir?to=` redirects; `/landing` beacons back every 100 ms while it is open; `/wait?<key>`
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
                    "/probe" => "<main><ul><li class='row' data-key='SECRET-ATTRIBUTE'>SECRET-TEXT</li></ul></main>\
                        <script id='__NEXT_DATA__' type='application/json'>{\"items\":[{\"name\":\"SECRET-JSON\"}]}</script>\
                        <script>window.__STATE__ = {user: {email: 'SECRET-GLOBAL'}}; document.cookie = 'sid=SECRET-COOKIE; path=/'; \
                        fetch('/data.json?token=SECRET-QUERY')</script>".to_owned(),
                    "/data.json" => "{\"list\":[{\"title\":\"SECRET-ANSWER\",\"price\":7836000}]}".to_owned(),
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
    let out = ssoxy(home.path(), &["setup", "--browser", "chrome", "--unpacked"]);
    // Undoes `setup` when the test ends, also when it fails: first the host manifest the test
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

    // A probe (ADR 0052) tells the page's structure and no value of it: its fetch with the query's
    // names, its JSON by shape, the global's, the cookie's name, and the shape of what the request
    // answered. The page holds a secret of each kind; none comes back.
    let read =
        json!({ "ready": "main", "scope": scope, "probe": true, "probe_request": "/data.json" });
    let page = ssoxy_extension::read_page(&from("/probe?q=SECRET-ADDRESS"), &read)
        .unwrap_or_else(|e| panic!("{e:#}\nbrowser: {}", browser.stderr_tail()));
    let probe = &page["probe"];
    assert!(probe.is_object(), "no probe in {page}");
    let said = probe.to_string();
    assert!(!said.contains("SECRET"), "{said}");
    let requests = probe["resources"].as_array().unwrap();
    assert!(
        requests
            .iter()
            .any(|r| r["url"] == "/data.json?token=…" && r["kind"] == "fetch"),
        "{said}"
    );
    let named = |name: &str| {
        probe["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == name)
            .cloned()
    };
    let next = named("__NEXT_DATA__").unwrap_or_else(|| panic!("{said}"));
    assert_eq!(next["source"], "script");
    assert_eq!(next["shape"][2], "/items/0 object(1)", "{next}");
    let state = named("__STATE__").unwrap_or_else(|| panic!("{said}"));
    assert_eq!(state["source"], "global");
    assert_eq!(state["shape"][2], "/user/email string(13)", "{state}");
    let answer = named("/data.json").unwrap_or_else(|| panic!("{said}"));
    assert_eq!(answer["source"], "request");
    assert_eq!(answer["shape"][4], "/list/0/price number", "{answer}");
    // The page's own `sid`, and `session`, which this test set earlier on 127.0.0.1 with
    // `Storage.setCookies` (not HttpOnly; a cookie has no port, so the lab's page sees it, as it
    // sees the extension's). Their names, never their values.
    let mut cookies: Vec<&str> = probe["cookies"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    cookies.sort_unstable();
    assert_eq!(cookies, ["session", "sid"], "{said}");
    assert!(!said.contains("from-chrome"), "a cookie's value: {said}");
    // Not asked, not answered: an ordinary read has no `probe`.
    let page =
        ssoxy_extension::read_page(&from("/probe"), &json!({ "ready": "main", "scope": scope }))
            .unwrap();
    assert!(page.get("probe").is_none(), "{page}");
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
    let tab = page["tab"]
        .as_i64()
        .unwrap_or_else(|| panic!("no kept tab in {page}"));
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
