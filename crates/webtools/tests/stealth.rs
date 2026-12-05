//! ssoxy-webtools' own browser against a local lab page that looks for the marks of an automated
//! browser, the ones bot checks read (docs/adr/0026-own-browser-looks-regular.md): a real headless
//! Chrome over its pipe, on a throwaway profile, never a window. Like `browser.rs`, it runs only
//! when `SSOXY_REQUIRE_BROWSER` is set. Never pointed at a real site's bot check.
use serde_json::Value;
use ssoxy_core::config::BrowserKind;
use ssoxy_webtools::browser::{Browse, Browser, Load, Scope, Via};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use url::Url;

/// What the page reads in the main frame, an iframe, another site's iframe and a worker, and the
/// headers its request carried.
const PROBE: &str = r#"<!doctype html><title>probe</title><body><script>
(async () => {
  const n = navigator, r = {};
  r.webdriver = n.webdriver;
  r.ua = n.userAgent;
  r.appVersion = n.appVersion;
  r.brands = n.userAgentData?.brands.map(b => b.brand) ?? null;
  r.platform = n.userAgentData?.platform ?? null;
  const high = await n.userAgentData?.getHighEntropyValues(['fullVersionList', 'platformVersion']);
  r.fullVersionList = high?.fullVersionList.map(b => b.brand) ?? null;
  r.languages = n.languages;
  r.navPlatform = n.platform;
  r.plugins = n.plugins.length;
  r.pdfViewer = n.pdfViewerEnabled;
  r.chrome = typeof window.chrome;
  r.notification = typeof Notification === 'undefined' ? null : Notification.permission;
  r.permission = (await n.permissions.query({ name: 'notifications' })).state;
  r.outer = [outerWidth, outerHeight];
  r.inner = [innerWidth, innerHeight];
  r.screen = [screen.width, screen.height];
  // A DevTools client with Runtime enabled reads what the console logs, getters included.
  let read = false;
  const e = new Error();
  Object.defineProperty(e, 'stack', { get() { read = true; return '' } });
  console.debug(e);
  r.consoleRead = read;
  const f = document.createElement('iframe');
  document.body.append(f);
  r.iframe = { webdriver: f.contentWindow.navigator.webdriver, ua: f.contentWindow.navigator.userAgent };
  // Another site's frame, as a captcha's is: it runs in a process of its own.
  const x = document.createElement('iframe');
  r.crossSite = await new Promise(ok => {
    addEventListener('message', m => m.data.frame && ok(m.data));
    setTimeout(() => ok(null), 3000);
    x.src = FRAME;
    document.body.append(x);
  });
  const src = "postMessage({webdriver: navigator.webdriver, ua: navigator.userAgent, brands: navigator.userAgentData?.brands.map(b => b.brand) ?? null})";
  const w = new Worker(URL.createObjectURL(new Blob([src])));
  r.worker = await new Promise(ok => { w.onmessage = m => ok(m.data); setTimeout(() => ok(null), 3000) });
  r.headers = HEADERS;
  const m = document.createElement('main');
  m.id = 'done';
  m.textContent = JSON.stringify(r);
  document.body.append(m);
})();
</script></body>"#;

/// The frame of another site, on `127.0.0.1` under the probe on `localhost`: what it reads, sent
/// to the page.
const FRAME: &str = r#"<!doctype html><script>
parent.postMessage({ frame: true, webdriver: navigator.webdriver, ua: navigator.userAgent,
  brands: navigator.userAgentData?.brands.map(b => b.brand) ?? null }, '*');
</script>"#;

fn serve(listener: TcpListener) {
    let port = listener.local_addr().unwrap().port();
    for conn in listener.incoming().flatten() {
        std::thread::spawn(move || answer(conn, port));
    }
}

fn answer(mut conn: TcpStream, port: u16) {
    let mut reader = BufReader::new(conn.try_clone().unwrap());
    let mut headers = serde_json::Map::new();
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.to_ascii_lowercase();
            if name == "user-agent" || name.starts_with("sec-ch-ua") || name == "accept-language" {
                headers.insert(name, value.trim().into());
            }
        }
    }
    let frame = format!("'http://127.0.0.1:{port}/frame'");
    let body = match first.split(' ').nth(1) {
        Some("/frame") => FRAME.to_owned(),
        _ => {
            (PROBE.replace("HEADERS", &Value::Object(headers).to_string())).replace("FRAME", &frame)
        }
    };
    // Asks for the high-entropy hints too, as a site that reads them would.
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nAccept-CH: Sec-CH-UA-Full-Version-List, \
         Sec-CH-UA-Platform-Version\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = conn.write_all(reply.as_bytes());
}

/// One test, as the environment it sets is the whole process's.
#[tokio::test(flavor = "multi_thread")]
async fn ssoxys_own_browser_shows_no_automation_marks() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let profile = tempfile::tempdir().unwrap();
    // SAFETY: set before anything reads them, and this file holds a single test.
    unsafe { std::env::set_var("SSOXY_USER_DATA_DIR", profile.path()) };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || serve(listener));
    let browser = Browser::new(BrowserKind::Chrome, None, false);
    let url = Url::parse(&format!("http://localhost:{port}/probe")).unwrap();
    // Both kinds of tab: the profile's own, and an isolated one, as a link outside the catalog
    // gets.
    for isolated in [false, true] {
        let load = Load {
            via: Via::Dedicated,
            isolated,
            ready: Some("#done".into()),
            scope: Scope::new(["localhost".to_owned()]),
            ..Load::default()
        };
        let page = browser.open(&url, load).await.unwrap();
        let doc = dom_query::Document::from(page.html.as_str());
        let r: Value = serde_json::from_str(&doc.select("#done").text()).unwrap();
        eprintln!("isolated={isolated}: {r:#}");
        let ua = r["ua"].as_str().unwrap();
        let brands = |v: &Value| v.to_string();
        assert_eq!(r["webdriver"], false, "{r}");
        assert_eq!(r["iframe"]["webdriver"], false, "{r}");
        assert_eq!(r["crossSite"]["webdriver"], false, "{r}");
        // Workers have no `navigator.webdriver` at all.
        assert_ne!(r["worker"]["webdriver"], true, "{r}");
        for (what, ua_seen) in [
            ("navigator", ua),
            ("header", r["headers"]["user-agent"].as_str().unwrap()),
            ("iframe", r["iframe"]["ua"].as_str().unwrap()),
            (
                "another site's iframe",
                r["crossSite"]["ua"].as_str().unwrap(),
            ),
            ("worker", r["worker"]["ua"].as_str().unwrap()),
        ] {
            assert!(!ua_seen.contains("Headless"), "{what}: {ua_seen}");
            assert_eq!(ua_seen, ua, "{what}");
        }
        assert!(!r["appVersion"].as_str().unwrap().contains("Headless"));
        for what in [
            brands(&r["brands"]),
            brands(&r["fullVersionList"]),
            brands(&r["worker"]["brands"]),
            brands(&r["crossSite"]["brands"]),
            r["headers"]["sec-ch-ua"].to_string(),
        ] {
            assert!(!what.contains("Headless"), "{what}");
            assert!(what.contains("Google Chrome"), "{what}");
        }
        assert_eq!(r["consoleRead"], false, "{r}");
        assert_eq!(r["chrome"], "object", "{r}");
        assert_ne!(r["plugins"], 0, "{r}");
        // Chrome answers `default` as `prompt`: a mismatch is headless's old tell.
        let notification = r["notification"].as_str().unwrap();
        let permission = r["permission"].as_str().unwrap();
        assert_eq!(notification.replace("default", "prompt"), permission, "{r}");
        // A desktop's screen and window, not headless mode's own.
        assert_eq!(r["screen"], serde_json::json!([1920, 1080]), "{r}");
        assert_eq!(r["outer"], serde_json::json!([1920, 1040]), "{r}");
    }
    browser.shutdown().await;
}
