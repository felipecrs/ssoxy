//! `ssoxy web`'s own browser against a local cookie lab: a real headless Chrome over its pipe,
//! on its throwaway profile, never a window, and the refusal to start it under the extension. It
//! needs Chrome and runs only when `SSOXY_REQUIRE_BROWSER` is set (as it is in CI), so a routine
//! check never starts a browser.
//!
//! The lab answers on two hosts, `127.0.0.1` (the session's) and `localhost` (outside it), which
//! keep separate cookies. Each holds a `secret` cookie, and the lab records the cookies of every
//! request, so a test sees what each host was sent, not only what the page shows.
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::Cookie;
use ssoxy_core::settings::ExtensionFolder;
use ssoxy_webtools::browser::{Browse, Browser, Load, Scope, Via};
use ssoxy_webtools::markdown::Extract;
use ssoxy_webtools::sites::Sites;
use ssoxy_webtools::tools::Web;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

/// What reached the lab: (host, path, the `Cookie` header).
type Seen = Arc<Mutex<Vec<(String, String, String)>>>;

struct Lab {
    port: u16,
    seen: Seen,
    /// Set once the browser hung up on `/slow`.
    slow_closed: Arc<AtomicUsize>,
}

impl Lab {
    /// `/set` sets `secret=<host>`, `/echo` shows the request's cookies, `/redir?to=` redirects,
    /// `/slow` never answers, `/noperf` replaces `window.performance`, `/stream` sends its second
    /// result 2 s after its first, and `/stall` sends its shell and its results 5 s later.
    fn start() -> Lab {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, slow_closed) = (Seen::default(), Arc::new(AtomicUsize::new(0)));
        let (s, c) = (seen.clone(), slow_closed.clone());
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let (s, c) = (s.clone(), c.clone());
                std::thread::spawn(move || answer(conn, &s, &c));
            }
        });
        Lab {
            port,
            seen,
            slow_closed,
        }
    }

    fn url(&self, host: &str, path: &str) -> Url {
        Url::parse(&format!("http://{host}:{}{path}", self.port)).unwrap()
    }

    /// The cookies `host` was sent on `path`, request by request.
    fn sent(&self, host: &str, path: &str) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(h, p, _)| h == host && p.starts_with(path))
            .map(|(_, _, c)| c.clone())
            .collect()
    }
}

fn answer(mut conn: TcpStream, seen: &Seen, slow_closed: &AtomicUsize) {
    let mut reader = BufReader::new(conn.try_clone().unwrap());
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
    let (mut host, mut cookie) = (String::new(), String::new());
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap_or_default();
        match name.to_ascii_lowercase().as_str() {
            "host" => {
                host = value
                    .trim()
                    .split(':')
                    .next()
                    .unwrap_or_default()
                    .to_owned()
            }
            "cookie" => cookie = value.trim().to_owned(),
            _ => {}
        }
    }
    seen.lock()
        .unwrap()
        .push((host.clone(), path.clone(), cookie.clone()));
    let page = |head: &str, body: &str| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n{head}\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
    };
    let reply = match path.split('?').next().unwrap_or_default() {
        "/set" => page(
            &format!("Set-Cookie: secret={host}; Path=/; Max-Age=600\r\n"),
            "<title>set</title><main>set</main>",
        ),
        "/echo" => page(
            "",
            &format!("<title>echo</title><main>cookie=[{cookie}]</main>"),
        ),
        "/redir" => {
            let to = path.split_once("to=").map(|(_, t)| t).unwrap_or("/");
            format!(
                "HTTP/1.1 302 Found\r\nLocation: {to}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
            )
        }
        // A page that replaces `window.performance`, where ssoxy reads the answer's status.
        "/noperf" => page(
            "",
            "<title>noperf</title><script>window.performance = undefined</script><main>read without performance</main>",
        ),
        "/stream" => {
            // No length: the page ends when the connection does.
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n";
            let first = format!(
                "{head}<title>stream</title><main><h3>first</h3>{}",
                " ".repeat(4096)
            );
            let _ = conn.write_all(first.as_bytes()).and_then(|()| conn.flush());
            std::thread::sleep(Duration::from_secs(2));
            let _ = conn.write_all(b"<h3>second</h3></main>");
            return;
        }
        "/stall" => {
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n";
            let shell = format!(
                "{head}<title>stall</title><main>Search bar{}",
                " ".repeat(4096)
            );
            let _ = conn.write_all(shell.as_bytes()).and_then(|()| conn.flush());
            std::thread::sleep(Duration::from_secs(5));
            let _ = conn.write_all(b"<h3>result</h3></main>");
            return;
        }
        "/slow" => {
            // Wait for the browser to give up on the request: it hangs up.
            let _ = conn.set_read_timeout(Some(Duration::from_secs(60)));
            if matches!(reader.read(&mut [0; 1]), Ok(0) | Err(_)) {
                slow_closed.fetch_add(1, Ordering::SeqCst);
            }
            return;
        }
        _ => page("", "<title>none</title>"),
    };
    let _ = conn.write_all(reply.as_bytes());
}

fn load(isolated: bool, scope: &[&str]) -> Load {
    Load {
        isolated,
        ready: Some("main".into()),
        scope: Scope::new(scope.iter().map(|s| s.to_string())),
        ..Load::default()
    }
}

/// One test: the browser is slow to start, and each start would pay it again.
#[tokio::test(flavor = "multi_thread")]
async fn the_session_stays_on_its_hosts() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let lab = Lab::start();
    let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);

    // The user's session, copied in, goes to its host.
    let session = Cookie {
        name: "secret".into(),
        value: "copied".into(),
        domain: "127.0.0.1".into(),
        path: "/".into(),
        secure: false,
        http_only: true,
        expires: None,
        partition_key: None,
    };
    // One more on a path of its own, and a domain cookie for a host under it.
    let deep = Cookie {
        name: "deep".into(),
        path: "/echo".into(),
        ..session.clone()
    };
    let wide = Cookie {
        name: "wide".into(),
        domain: ".lab.localhost".into(),
        ..session.clone()
    };
    browser
        .seed("127.0.0.1", vec![session, deep])
        .await
        .unwrap();
    browser.seed("www.lab.localhost", vec![wide]).await.unwrap();
    let echo = async |host: &str, scope: &str| {
        let page = browser
            .open(&lab.url(host, "/echo"), load(false, &[scope]))
            .await
            .unwrap();
        let shown = page.html.split("cookie=[").nth(1).unwrap_or_default();
        shown.split(']').next().unwrap_or_default().to_owned()
    };
    // The longer path first, as browsers send them.
    assert_eq!(
        echo("127.0.0.1", "127.0.0.1").await,
        "deep=copied; secret=copied"
    );
    assert_eq!(
        echo("www.lab.localhost", "*.lab.localhost").await,
        "wide=copied"
    );

    // Forgotten, as a host let in once is after its call: the next load sends none.
    browser.forget("127.0.0.1").await.unwrap();
    browser.forget("www.lab.localhost").await.unwrap();
    assert_eq!(echo("127.0.0.1", "127.0.0.1").await, "");
    assert_eq!(echo("www.lab.localhost", "*.lab.localhost").await, "");

    // An isolated tab sends none, though the profile holds one for the host.
    let set_name = lab.url("localhost", "/set");
    browser
        .open(&set_name, load(false, &["localhost"]))
        .await
        .unwrap();
    let page = browser
        .open(&lab.url("localhost", "/echo"), load(true, &["localhost"]))
        .await
        .unwrap();
    assert!(page.html.contains("cookie=[]"), "{}", page.html);
    assert_eq!(lab.sent("localhost", "/echo"), [""]);

    // A redirect from the session's host to another is stopped before it goes out, and the
    // target loads isolated: it never sees its cookie.
    let to = lab.url("localhost", "/echo?via=redirect");
    let page = browser
        .open(
            &lab.url("127.0.0.1", &format!("/redir?to={to}")),
            load(false, &["127.0.0.1"]),
        )
        .await
        .unwrap();
    assert_eq!(page.url.host_str(), Some("localhost"));
    assert!(page.html.contains("cookie=[]"), "{}", page.html);
    assert_eq!(lab.sent("localhost", "/echo?via=redirect"), [""]);

    // A redirect path the site lists loads without the session from the first request, so not
    // even the session's host sees its cookie on it.
    let lab_site = format!(
        r#"{{"entries": [{{"id": "lab", "name": "Lab", "kind": "site", "each": "li",
            "url": "http://127.0.0.1:{}/echo?q={{query}}", "redirects": ["/redir"]}}]}}"#,
        lab.port
    );
    let web =
        Web::new(browser.clone(), Sites::parse(&lab_site).unwrap(), &[]).loading_this_machine();
    let to = lab.url("localhost", "/echo?via=listed");
    let listed = lab.url("127.0.0.1", &format!("/redir?via=listed&to={to}"));
    let got = web
        .fetch(listed.as_str(), Extract::Page, 0, 1000)
        .await
        .unwrap();
    assert_eq!(Url::parse(&got.url).unwrap().host_str(), Some("localhost"));
    assert_eq!(lab.sent("127.0.0.1", "/redir?via=listed"), [""]);
    assert_eq!(lab.sent("localhost", "/echo?via=listed"), [""]);

    // A page that streams in is read once it is parsed, not when its first result matches.
    let page = browser
        .open(
            &lab.url("127.0.0.1", "/stream"),
            load(false, &["127.0.0.1"]),
        )
        .await
        .unwrap();
    assert!(page.html.contains("<h3>second</h3>"), "{}", page.html);

    // A shell whose results come 5 s later, its text still meanwhile, waits for them.
    let stall = Load {
        ready: Some("h3".into()),
        ..load(false, &["127.0.0.1"])
    };
    let page = browser
        .open(&lab.url("127.0.0.1", "/stall"), stall)
        .await
        .unwrap();
    assert!(page.html.contains("<h3>result</h3>"), "{}", page.html);

    // A page that replaced `window.performance` still reads.
    let page = browser
        .open(
            &lab.url("127.0.0.1", "/noperf"),
            load(false, &["127.0.0.1"]),
        )
        .await
        .unwrap();
    assert!(
        page.html.contains("read without performance"),
        "{}",
        page.html
    );

    // A load given up on closes its tab: the browser hangs up on the request.
    let slow = lab.url("127.0.0.1", "/slow");
    let slow = browser.open(&slow, load(false, &["127.0.0.1"]));
    assert!(
        tokio::time::timeout(Duration::from_secs(5), slow)
            .await
            .is_err()
    );
    let start = Instant::now();
    while lab.slow_closed.load(Ordering::SeqCst) == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "the tab stayed open"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // The profile, which held the user's cookies, goes with the browser.
    let profile = browser
        .profile_dir()
        .expect("the profile ssoxy's browser ran on");
    assert!(profile.exists());
    browser.shutdown().await;
    assert!(!profile.exists(), "{} is still there", profile.display());

    // Stopped while a call starts the browser: its profile goes too, and no other starts after.
    let profiles = || -> Vec<std::path::PathBuf> {
        let all = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
        all.filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("ssoxy-webtools-")
        })
        .map(|e| e.path())
        .collect()
    };
    let before = profiles();
    let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
    let starting = tokio::spawn({
        let (browser, url) = (browser.clone(), lab.url("127.0.0.1", "/echo"));
        async move { browser.open(&url, load(false, &["127.0.0.1"])).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    browser.shutdown().await;
    let _ = starting.await;
    let echo = lab.url("127.0.0.1", "/echo");
    let late = browser.open(&echo, load(false, &["127.0.0.1"])).await;
    assert!(late.is_err());
    let left: Vec<_> = (profiles().into_iter())
        .filter(|p| !before.contains(p))
        .collect();
    assert!(left.is_empty(), "left behind: {left:?}");

    // Under the extension, ssoxy's own browser never starts: with no extension connected the page
    // fails, and nothing reaches the lab, however the page would have loaded.
    let theirs = Browser::new(BrowserKind::Chrome, None, Via::User);
    let url = lab.url("localhost", "/echo?via=extension");
    assert!(theirs.open(&url, load(true, &[])).await.is_err());
    assert!(lab.sent("localhost", "/echo?via=extension").is_empty());
}

/// What the fixture extension's content script writes into a page.
const MARK: &str = "the fixture extension ran";

/// A Manifest V3 manifest whose content script, `fixture.js`, runs on the lab's two hosts.
const WORKING: &str = r#"{"manifest_version": 3, "name": "ssoxy test fixture", "version": "1.0",
    "content_scripts": [{"matches": ["http://127.0.0.1/*", "http://localhost/*"],
                         "js": ["fixture.js"], "run_at": "document_start"}]}"#;

/// The folder `name` in `root`, with `manifest` and the fixture's content script.
fn fixture(root: &std::path::Path, name: &str, manifest: &str) -> std::path::PathBuf {
    let dir = root.join(name);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("manifest.json"), manifest).unwrap();
    std::fs::write(
        dir.join("fixture.js"),
        format!(
            "document.addEventListener('DOMContentLoaded', () => {{ \
             const p = document.createElement('p'); p.textContent = '{MARK}'; \
             (document.querySelector('main') || document.body).append(p); }});"
        ),
    )
    .unwrap();
    dir
}

/// `web.extensions` (ADR 0078): an unpacked extension of the user's runs in ssoxy's own browser, in
/// the tabs that carry the session and in the private ones, and a folder the browser can't use is a
/// warning in the answer, once, while the page loads. The fixture is a Manifest V3 extension whose
/// content script writes a line into the page, which the control browser, with no extension, lacks.
#[tokio::test(flavor = "multi_thread")]
async fn a_listed_extension_runs_in_ssoxys_own_browser_and_a_folder_it_cant_load_only_warns() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let folders = tempfile::tempdir().unwrap();
    let working = fixture(folders.path(), "working", WORKING);
    let broken = fixture(folders.path(), "broken", "this is not a manifest");
    let missing = folders.path().join("missing");
    let lab = Lab::start();
    let site = Sites::parse(r#"{"entries": []}"#).unwrap();

    // The control: with none listed, the page has none of the fixture's line.
    let plain = Browser::new(BrowserKind::Chrome, None, Via::Own);
    let page = plain
        .open(&lab.url("127.0.0.1", "/echo"), load(false, &["127.0.0.1"]))
        .await
        .unwrap();
    assert!(!page.html.contains(MARK), "{}", page.html);
    plain.shutdown().await;

    let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
    let listed = |p: &std::path::Path| ExtensionFolder {
        written: p.display().to_string(),
        path: Some(p.to_owned()),
    };
    browser.use_extensions(vec![
        listed(&working),
        listed(&missing),
        listed(&broken),
        listed(&working),
    ]);
    // `fetch` loads a host outside `allow` in a private context, and says what the browser
    // started with in its answer.
    let web = Web::new(browser.clone(), site, &[]).loading_this_machine();
    let url = lab.url("127.0.0.1", "/echo");
    let got = web
        .fetch(url.as_str(), Extract::Page, 0, 1000)
        .await
        .unwrap();
    assert!(
        got.content.contains(MARK),
        "private context: {}",
        got.content
    );
    let says = got.warnings.join("\n");
    assert_eq!(got.warnings.len(), 2, "{says}");
    for folder in [&missing, &broken] {
        assert!(says.contains(&folder.display().to_string()), "{says}");
    }
    assert!(says.contains("no folder at that path"), "{says}");
    assert!(says.contains("Chrome refused it"), "{says}");
    // Never what is in the extension, nor what the browser said of it.
    for inside in ["manifest", "fixture.js", "not a manifest", "Manifest file"] {
        assert!(!says.contains(inside), "{inside} in {says}");
    }
    // Said once: a second page, another address and so a load of its own, has the extension and
    // no warning.
    let second = lab.url("127.0.0.1", "/echo?second");
    let again = web
        .fetch(second.as_str(), Extract::Page, 0, 1000)
        .await
        .unwrap();
    assert_eq!(lab.sent("127.0.0.1", "/echo?second").len(), 1);
    assert!(again.content.contains(MARK) && again.warnings.is_empty());
    // A tab in the profile's own context, which carries the session, has it too.
    let page = browser
        .open(&url, load(false, &["127.0.0.1"]))
        .await
        .unwrap();
    assert!(page.html.contains(MARK), "profile context: {}", page.html);
    browser.shutdown().await;
}

/// A path written with forward slashes, as a config shared with other machines may write one
/// (`C:/Users/me/ext`): Chrome takes it from `Extensions.loadUnpacked` on Windows, and the answer
/// has no warning. Only Windows has such a path.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_windows_folder_written_with_forward_slashes_loads() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let folders = tempfile::tempdir().unwrap();
    let working = fixture(folders.path(), "working", WORKING);
    let written = working.display().to_string().replace('\\', "/");
    assert!(
        written.contains(":/") && !written.contains('\\'),
        "{written}"
    );
    let lab = Lab::start();
    let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
    browser.use_extensions(vec![ExtensionFolder {
        path: Some(std::path::PathBuf::from(&written)),
        written,
    }]);
    let web = Web::new(
        browser.clone(),
        Sites::parse(r#"{"entries": []}"#).unwrap(),
        &[],
    )
    .loading_this_machine();
    let url = lab.url("127.0.0.1", "/echo");
    let got = web
        .fetch(url.as_str(), Extract::Page, 0, 1000)
        .await
        .unwrap();
    assert!(got.content.contains(MARK), "{}", got.content);
    assert!(got.warnings.is_empty(), "{:?}", got.warnings);
    browser.shutdown().await;
}

/// ssoxy's own browser refuses to start, with a message naming `policy`.
async fn assert_policy_refuses(policy: &str) {
    let lab = Lab::start();
    let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
    let got = browser
        .open(&lab.url("127.0.0.1", "/echo"), load(true, &[]))
        .await;
    let e = format!("{:#}", got.expect_err("the policy let the page load"));
    assert!(e.contains(&format!("(the {policy} policy)")), "{e}");
    browser.shutdown().await;
}

/// CI runs this in a step of its own, with RemoteDebuggingAllowed set to false in Chrome's managed
/// policies (`.github/workflows/ci.yaml`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs RemoteDebuggingAllowed set to false"]
async fn policy_disallowing_remote_debugging_stops_ssoxys_own_browser() {
    assert_policy_refuses("RemoteDebuggingAllowed").await;
}

/// CI runs this in a step of its own, with DeveloperToolsAvailability set to 2 (disallowed) in
/// Chrome's managed policies (`.github/workflows/ci.yaml`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs DeveloperToolsAvailability set to 2"]
async fn policy_disallowing_devtools_stops_ssoxys_own_browser() {
    assert_policy_refuses("DeveloperToolsAvailability").await;
}
