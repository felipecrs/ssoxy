//! ssoxy-webtools' own browser against a local cookie lab: a real headless Chrome over its pipe,
//! on a throwaway profile, never a window. It needs Chrome and runs only when
//! `SSOXY_REQUIRE_BROWSER` is set (as it is in CI), so a routine check never starts a browser.
//!
//! The lab answers on two hosts, `127.0.0.1` (the session's) and `localhost` (outside it), which
//! keep separate cookies. Each holds a `secret` cookie, and the lab records the cookies of every
//! request, so a test sees what each host was sent, not only what the page shows.
use ssoxy_core::config::BrowserKind;
use ssoxy_webtools::browser::{Browse, Browser, Gone, Load, Mode, Scope, SignedIn, Via};
use ssoxy_webtools::markdown::Extract;
use ssoxy_webtools::memory::Memory;
use ssoxy_webtools::sites::Sites;
use ssoxy_webtools::tools::Web;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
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
    /// `/slow` never answers, `/noperf` replaces `window.performance`, `/flip` is a captcha (by
    /// its HTML) that moves on by itself, `/stream` sends its second result 2 s after its first,
    /// and `/stall` sends its shell and its results 5 s later.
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

    /// How many requests for exactly `path` reached the lab, on any host.
    fn served(seen: &Seen, path: &str) -> usize {
        let seen = seen.lock().unwrap();
        seen.iter().filter(|(_, p, _)| p == path).count()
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
        // A check that passes on its own: the first answer reloads in 4 s, the next is the page.
        "/flip" if Lab::served(seen, "/flip") == 1 => page(
            "",
            "<title>check</title><meta http-equiv=\"refresh\" content=\"4\">\
             <form id=\"challenge-form\">Checking your browser</form>",
        ),
        "/flip" => page("", "<title>flip</title><main>past the check</main>"),
        // A site that wants a sign-in, which its sign-in page does by itself 3 s after it shows.
        "/gate" if cookie.contains("signed=1") => {
            page("", "<title>gate</title><main>signed in</main>")
        }
        "/gate" => "HTTP/1.1 302 Found
Location: /login
Connection: close
Content-Length: 0

"
        .to_owned(),
        "/login" => page(
            "",
            "<title>Sign in</title><p>Sign in</p><script>setTimeout(() => { \
             document.cookie = 'signed=1; path=/; max-age=600'; location = '/gate' }, 3000)\
             </script>",
        ),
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
        "/doc.pdf" => {
            let pdf = std::fs::read(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/bread.pdf"
            ));
            let pdf = pdf.unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n",
                pdf.len()
            );
            let _ = conn.write_all(&[head.as_bytes(), &pdf].concat());
            return;
        }
        _ => page("", "<title>none</title>"),
    };
    let _ = conn.write_all(reply.as_bytes());
}

/// A DevTools endpoint that hangs up on every connection, as Chrome does when the user clicks
/// Deny: written into `dir`'s `DevToolsActivePort`. Counts the connections.
fn denying_devtools(dir: &Path) -> Arc<AtomicUsize> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::fs::write(
        dir.join("DevToolsActivePort"),
        format!("{port}\n/devtools/browser/lab"),
    )
    .unwrap();
    let tries = Arc::new(AtomicUsize::new(0));
    let t = tries.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            t.fetch_add(1, Ordering::SeqCst);
            drop(conn);
        }
    });
    tries
}

fn load(via: Via, isolated: bool, scope: &[&str]) -> Load {
    Load {
        via,
        isolated,
        ready: Some("main".into()),
        scope: Scope::new(scope.iter().map(|s| s.to_string())),
        ..Load::default()
    }
}

/// The page targets of the browser behind `cdp`.
async fn pages(cdp: &ssoxy_cdp::mux::Mux) -> Vec<serde_json::Value> {
    let targets = cdp
        .call(
            "Target.getTargets",
            serde_json::json!({}),
            None,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    let all = targets["targetInfos"].as_array().unwrap().iter();
    all.filter(|t| t["type"] == "page").cloned().collect()
}

/// Closes the tab at `path` in the browser behind `cdp`, as the user would, once it is there,
/// and returns once the browser no longer lists it.
async fn close_tab(cdp: &ssoxy_cdp::mux::Mux, path: &str) {
    let start = Instant::now();
    let id = loop {
        assert!(start.elapsed() < Duration::from_secs(30), "no {path} tab");
        let tab = pages(cdp).await.into_iter().find(|t| {
            let url = t["url"].as_str().unwrap_or_default();
            url.contains(path)
        });
        if let Some(t) = tab {
            break t["targetId"].clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let close = serde_json::json!({ "targetId": id });
    cdp.call("Target.closeTarget", close, None, Duration::from_secs(5))
        .await
        .unwrap();
    // Chrome answers once the close starts: until the tab is gone, it can still be activated.
    while pages(cdp).await.iter().any(|t| t["targetId"] == id) {
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{path} tab stays"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// One test, as the environment it sets is the whole process's.
#[tokio::test(flavor = "multi_thread")]
async fn the_session_stays_on_its_hosts() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let profile = tempfile::tempdir().unwrap();
    // SAFETY: set before anything reads them, and this file holds a single test.
    unsafe {
        std::env::set_var("SSOXY_USER_DATA_DIR", profile.path());
        // No extension host: the user's browser is reached over DevTools only.
        #[cfg(windows)]
        std::env::set_var("SSOXY_ENDPOINT", r"\\.\pipe\ssoxy-webtools-test-none");
        #[cfg(unix)]
        std::env::set_var("SSOXY_ENDPOINT", profile.path().join("none.sock"));
    }
    let lab = Lab::start();
    let browser = Browser::new(BrowserKind::Chrome, None, false);

    // Denying the "Allow remote debugging?" dialog stands: two loads at once ask once, and
    // neither asks again.
    let tries = denying_devtools(profile.path());
    let url = lab.url("127.0.0.1", "/echo");
    let (a, b) = tokio::join!(
        browser.open(&url, load(Via::User, false, &["127.0.0.1"])),
        browser.open(&url, load(Via::User, false, &["127.0.0.1"])),
    );
    for e in [a.err().unwrap(), b.err().unwrap()] {
        assert!(format!("{e:#}").contains("won't ask again"), "{e:#}");
    }
    assert_eq!(tries.load(Ordering::SeqCst), 1);
    assert!(
        browser
            .unreachable(false)
            .await
            .unwrap()
            .contains("won't ask again")
    );
    std::fs::remove_file(profile.path().join("DevToolsActivePort")).unwrap();

    // Both hosts hold a cookie. Two loads at once start one browser on the profile: a second
    // would find it in use and fall back to a temporary one, with a notice.
    let (set_ip, set_name) = (lab.url("127.0.0.1", "/set"), lab.url("localhost", "/set"));
    let (a, b) = tokio::join!(
        browser.open(&set_ip, load(Via::Dedicated, false, &["127.0.0.1"])),
        browser.open(&set_name, load(Via::Dedicated, false, &["localhost"])),
    );
    a.unwrap();
    b.unwrap();
    assert!(!browser.on_temporary_profile());

    // The session's host gets its cookie.
    let page = browser
        .open(
            &lab.url("127.0.0.1", "/echo"),
            load(Via::Dedicated, false, &["127.0.0.1"]),
        )
        .await
        .unwrap();
    assert!(
        page.html.contains("cookie=[secret=127.0.0.1]"),
        "{}",
        page.html
    );

    // An isolated tab sends none, though the profile holds one for the host.
    let page = browser
        .open(
            &lab.url("localhost", "/echo"),
            load(Via::Dedicated, true, &["localhost"]),
        )
        .await
        .unwrap();
    assert!(page.html.contains("cookie=[]"), "{}", page.html);
    assert_eq!(lab.sent("localhost", "/echo"), [""]);

    // A PDF comes with its bytes, which the tab asks for with the session as it did the page.
    let page = browser
        .open(
            &lab.url("127.0.0.1", "/doc.pdf"),
            Load {
                ready: None,
                ..load(Via::Dedicated, false, &["127.0.0.1"])
            },
        )
        .await
        .unwrap();
    assert_eq!(page.content_type, "application/pdf");
    let want = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/bread.pdf"
    ));
    assert!(
        page.pdf == Some(want.unwrap()),
        "{:?}",
        page.pdf.map(|p| p.len())
    );
    let sent = lab.sent("127.0.0.1", "/doc.pdf");
    assert!(sent.iter().all(|c| c == "secret=127.0.0.1"), "{sent:?}");

    // A redirect from the session's host to another is stopped before it goes out, and the
    // target loads isolated: it never sees its cookie.
    let to = lab.url("localhost", "/echo?via=redirect");
    let page = browser
        .open(
            &lab.url("127.0.0.1", &format!("/redir?to={to}")),
            load(Via::Dedicated, false, &["127.0.0.1"]),
        )
        .await
        .unwrap();
    assert_eq!(page.url.host_str(), Some("localhost"));
    assert!(page.html.contains("cookie=[]"), "{}", page.html);
    assert_eq!(lab.sent("localhost", "/echo?via=redirect"), [""]);

    // A redirect path the site lists loads without the session from the first request, so not
    // even the session's host sees its cookie on it.
    let lab_site = format!(
        r#"{{"sites": [{{"id": "lab", "name": "Lab", "kind": "site", "items": "li",
            "url": "http://127.0.0.1:{}/echo?q={{query}}", "redirects": ["/redir"]}}]}}"#,
        lab.port
    );
    let web = Web::new(
        browser.clone(),
        Mode::Dedicated,
        Sites::parse(&lab_site).unwrap(),
        Memory::default(),
        &[],
    );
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
            load(Via::Dedicated, false, &["127.0.0.1"]),
        )
        .await
        .unwrap();
    assert!(page.html.contains("<h3>second</h3>"), "{}", page.html);

    // A shell whose results come 5 s later, its text still meanwhile, waits for them.
    let stall = Load {
        ready: Some("h3".into()),
        ..load(Via::Dedicated, false, &["127.0.0.1"])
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
            load(Via::Dedicated, false, &["127.0.0.1"]),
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
    let slow = browser.open(&slow, load(Via::Dedicated, false, &["127.0.0.1"]));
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

    // The server signs its own profile in, in a window (without one under SSOXY_NO_OPEN): no
    // second process on the profile, and its loads wait meanwhile, then go on headless.
    let dir = ssoxy_webtools::browser::profile_dir(BrowserKind::Chrome).unwrap();
    let me = Some(std::process::id());
    assert_eq!(ssoxy_webtools::browser::holder(&dir), me);
    let marks = Arc::new(Sites::built_in().unwrap().marks().clone());
    let gate = lab.url("127.0.0.1", "/gate");
    let walled = Load {
        marks: marks.clone(),
        ready: None,
        ..load(Via::Dedicated, false, &["127.0.0.1"])
    };
    let page = browser.open(&gate, walled.clone()).await.unwrap();
    assert_eq!(page.url.path(), "/login");
    let echo = lab.url("127.0.0.1", "/echo?while=signing-in");
    let (signed, during) = tokio::join!(
        tokio::time::timeout(
            Duration::from_secs(60),
            browser.sign_in(&gate, marks.clone())
        ),
        async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let started = Instant::now();
            let got = browser.open(&echo, load(Via::Dedicated, false, &["127.0.0.1"]));
            (got.await, started.elapsed())
        }
    );
    assert_eq!(
        signed.expect("the window never ended").unwrap(),
        SignedIn::Done
    );
    let (page, waited) = during;
    let page = page.unwrap();
    // It waited for the window, then had the profile's cookies: the same profile.
    assert!(waited > Duration::from_secs(2), "{waited:?}");
    assert!(page.html.contains("secret=127.0.0.1"), "{}", page.html);
    assert!(!browser.on_temporary_profile());
    let page = browser.open(&gate, walled).await.unwrap();
    assert!(page.html.contains("signed in"), "{}", page.html);
    assert_eq!(ssoxy_webtools::browser::holder(&dir), me);

    browser.shutdown().await;
    // The profile is free again: `login` would name no server.
    assert_eq!(ssoxy_webtools::browser::holder(&dir), None);

    // A tab held for the user in their browser, which they close: the wait ends at once. A
    // second headless Chrome stands for their browser, on its debugging port.
    let theirs = tempfile::tempdir().unwrap();
    let exe = ssoxy_cdp::executable(BrowserKind::Chrome).unwrap();
    let mut chrome = std::process::Command::new(exe)
        .args(["--headless", "--remote-debugging-port=0", "--no-first-run"])
        .arg(format!("--user-data-dir={}", theirs.path().display()))
        .arg("about:blank")
        .spawn()
        .unwrap();
    let _kill = std::mem::DropGuard::new((), |()| {
        let _ = chrome.kill();
        let _ = chrome.wait();
    });
    let port_file = theirs.path().join("DevToolsActivePort");
    let start = Instant::now();
    while !port_file.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "no debugging port"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    std::fs::copy(&port_file, profile.path().join("DevToolsActivePort")).unwrap();
    let user = Browser::new(BrowserKind::Chrome, None, false);
    let web = Web::new(
        user.clone(),
        Mode::Running,
        Sites::built_in().unwrap(),
        Memory::default(),
        &["127.0.0.1".to_owned()],
    )
    .showing_challenges(true);
    // A captcha the HTML tells, held in the user's tab, that passes: its looks (the real look
    // script) see it go, and the same tab is read.
    let flip = lab.url("127.0.0.1", "/flip");
    let start = Instant::now();
    let got = tokio::time::timeout(
        Duration::from_secs(30),
        web.fetch(flip.as_str(), Extract::Page, 0, 1000),
    )
    .await
    .expect("the look never saw the check pass")
    .unwrap();
    assert!(got.content.contains("past the check"), "{}", got.content);
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(Lab::served(&lab.seen, "/flip"), 2);

    let file = std::fs::read_to_string(&port_file).unwrap();
    let (port, path) = file.split_once('\n').unwrap();
    let theirs_cdp =
        ssoxy_cdp::mux::Mux::connect(port.parse().unwrap(), path.trim(), Duration::from_secs(10))
            .await
            .unwrap();

    // The user closes the captcha's tab before ssoxy brings it to the front: it is gone.
    let captcha = lab.url("127.0.0.1", "/captcha");
    let held = Load {
        hold: true,
        marks: Arc::new(Sites::built_in().unwrap().marks().clone()),
        ready: None,
        ..load(Via::User, false, &["127.0.0.1"])
    };
    let held = user.open(&captcha, held).await.unwrap().held.unwrap();
    close_tab(&theirs_cdp, "/captcha").await;
    let e = user.front(held).await.unwrap_err();
    assert!(e.is::<Gone>(), "{e:#}");
    user.release(held);

    // The user closes the captcha's tab once it shows: served, then past the first look.
    let before = Lab::served(&lab.seen, "/captcha");
    let seen = lab.seen.clone();
    let closer = tokio::spawn(async move {
        let start = Instant::now();
        while Lab::served(&seen, "/captcha") == before {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "/captcha never served"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
        close_tab(&theirs_cdp, "/captcha").await;
    });
    let start = Instant::now();
    let got = tokio::time::timeout(
        Duration::from_secs(60),
        web.fetch(captcha.as_str(), Extract::Page, 0, 1000),
    )
    .await
    .expect("the wait went on after the tab closed");
    closer.await.unwrap();
    let e = format!("{:#}", got.err().unwrap());
    assert!(e.contains("lost the tab"), "{e}");
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
    user.shutdown().await;
}
