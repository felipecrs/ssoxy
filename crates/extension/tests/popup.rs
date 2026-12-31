//! The extension's own pages (popup, options, welcome) in a real browser, with the chrome.* APIs
//! stubbed (`stub.js`): what each page shows for each state, what its buttons do, and that it
//! follows the system's dark setting. It needs Chrome and runs only when `SSOXY_REQUIRE_BROWSER`
//! is set (as it is in CI). The browser runs headless on a throwaway profile, and the pages are
//! served from a local port, so nothing opens on the desktop and nothing leaves the machine.
//!
//! `SSOXY_WRITE_SCREENSHOTS=1 cargo test -p ssoxy-extension --test popup -- --ignored` also draws
//! the Chrome Web Store screenshots (`docs/web-store/screenshot-*.png`) from the real pages.
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_cdp::mux::Mux;
use ssoxy_core::config::BrowserKind;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

fn extension_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("extension")
}

/// Serves the extension's files, so its pages load their module scripts (a file:// page can't).
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap_or_default();
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    line.clear();
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/");
                let name = path.trim_start_matches('/').split('?').next().unwrap();
                let file =
                    (!name.contains("..")).then(|| std::fs::read(extension_dir().join(name)));
                let (status, kind, body) = match file {
                    Some(Ok(body)) => {
                        let kind = match name.rsplit('.').next() {
                            Some("html") => "text/html",
                            Some("js") => "text/javascript",
                            Some("css") => "text/css",
                            Some("png") => "image/png",
                            _ => "application/octet-stream",
                        };
                        ("200 OK", kind, body)
                    }
                    _ => ("404 Not Found", "text/plain", b"not found".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = (&conn).write_all(head.as_bytes());
                let _ = (&conn).write_all(&body);
            });
        }
    });
    port
}

struct Chrome {
    mux: Mux,
    port: u16,
    _home: tempfile::TempDir,
}

struct Tab<'a> {
    mux: &'a Mux,
    session: String,
}

impl Chrome {
    async fn call(&self, method: &str, params: Value, session: Option<&str>) -> Value {
        self.mux
            .call(method, params, session, WAIT)
            .await
            .unwrap_or_else(|e| panic!("{method}: {e:#}"))
    }

    /// `None` when the test should skip.
    fn launch() -> Option<Chrome> {
        if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
            eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
            return None;
        }
        let exe = cdp::executable(BrowserKind::Chrome).unwrap_or_else(|e| panic!("{e:#}"));
        let home = tempfile::tempdir().unwrap();
        let mux = Mux::launch(&exe, &home.path().join("profile"), &["--headless"]).unwrap();
        Some(Chrome {
            mux,
            port: serve(),
            _home: home,
        })
    }

    /// Opens `url` in a tab of its own, `width` by `height` at `scale`, with the stub for `state`
    /// in place before the page's scripts run.
    async fn open(
        &self,
        url: &str,
        state: &Value,
        dark: bool,
        (width, height, scale): (u32, u32, u32),
    ) -> Tab<'_> {
        let target = self
            .call("Target.createTarget", json!({ "url": "about:blank" }), None)
            .await;
        let attach = json!({ "targetId": target["targetId"], "flatten": true });
        let session = self.call("Target.attachToTarget", attach, None).await["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();
        let s = Some(session.as_str());
        let source = format!(
            "window.__stub = {state};\n{}",
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/stub.js"))
                .unwrap()
        );
        self.call("Page.enable", json!({}), s).await;
        self.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({ "source": source }),
            s,
        )
        .await;
        // Less motion: a screenshot taken as soon as a page is drawn shows no color halfway.
        let scheme = json!({ "features": [{ "name": "prefers-color-scheme", "value": if dark { "dark" } else { "light" } }, { "name": "prefers-reduced-motion", "value": "reduce" }] });
        self.call("Emulation.setEmulatedMedia", scheme, s).await;
        let metrics = json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": false });
        self.call("Emulation.setDeviceMetricsOverride", metrics, s)
            .await;
        self.call(
            "Page.navigate",
            json!({ "url": format!("http://127.0.0.1:{}/{url}", self.port) }),
            s,
        )
        .await;
        let tab = Tab {
            mux: &self.mux,
            session,
        };
        tab.wait("document.readyState === 'complete'").await;
        tab
    }
}

impl Tab<'_> {
    async fn eval(&self, js: &str) -> Value {
        let params = json!({ "expression": js, "awaitPromise": true, "returnByValue": true });
        let r = self
            .mux
            .call("Runtime.evaluate", params, Some(&self.session), WAIT)
            .await
            .unwrap();
        assert!(r.get("exceptionDetails").is_none(), "{js} failed: {r}");
        r["result"]["value"].clone()
    }

    /// Waits up to `WAIT` for `js` to be true: a slow runner took over 10 s to draw the popup (a
    /// Windows run, with "Checking…" on the page), so a fixed 10 s was a coin flip (#213).
    async fn wait(&self, js: &str) {
        let start = std::time::Instant::now();
        while start.elapsed() < WAIT {
            if self.eval(&format!("!!({js})")).await == true {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let page = self.eval("document.body.innerText").await;
        // A page stuck on "Checking…" never ran its script: the stub was missing, or a script file
        // got no good answer (status 0 when the browser got none). This says which.
        let load = self
            .eval("({readyState: document.readyState, stub: typeof window.__stub, loaded: performance.getEntriesByType('resource').map((e) => `${e.name.split('/').pop()} ${e.responseStatus}`)})")
            .await;
        panic!("never true: {js}\npage: {page}\nload: {load}");
    }

    async fn text(&self, selector: &str) -> String {
        let js = format!("document.querySelector('{selector}')?.innerText ?? ''");
        self.eval(&js).await.as_str().unwrap().to_owned()
    }

    /// The labels of the buttons under `selector`.
    async fn buttons(&self, selector: &str) -> Vec<String> {
        let js = format!(
            "[...document.querySelectorAll('{selector} button')].map((b) => b.textContent)"
        );
        serde_json::from_value(self.eval(&js).await).unwrap()
    }

    /// Clicks the first button under `selector` whose label is `label`.
    async fn click(&self, selector: &str, label: &str) {
        let js = format!(
            "(() => {{ const b = [...document.querySelectorAll('{selector} button')].find((b) => b.textContent === {label:?}); b.click(); return true; }})()"
        );
        self.eval(&js).await;
    }

    async fn granted(&self) -> Vec<String> {
        serde_json::from_value(self.eval("window.__granted").await).unwrap()
    }

    async fn synced(&self) -> Vec<String> {
        serde_json::from_value(self.eval("Object.keys(window.__sync).sort()").await).unwrap()
    }

    /// The page as an image (PNG, base64) of the box at the top left, `height` CSS pixels tall.
    async fn shot(&self, width: u32, height: u32) -> String {
        let clip = json!({ "x": 0, "y": 0, "width": width, "height": height, "scale": 1 });
        let params = json!({ "format": "png", "clip": clip });
        let r = self
            .mux
            .call("Page.captureScreenshot", params, Some(&self.session), WAIT)
            .await
            .unwrap();
        r["data"].as_str().unwrap().to_owned()
    }

    async fn height(&self) -> u32 {
        self.eval("Math.ceil(document.body.getBoundingClientRect().height)")
            .await
            .as_u64()
            .unwrap() as u32
    }
}

fn ready(browser: &str) -> Value {
    json!({ "status": "ready", "browser": browser, "name": browser })
}

fn state(status: Value, tab: &str, granted: &[&str], synced: &[&str]) -> Value {
    json!({ "status": status, "tab": tab, "granted": granted, "synced": synced, "version": "0.10.0" })
}

const POPUP: (u32, u32, u32) = (340, 800, 2);
const PAGE: (u32, u32, u32) = (900, 700, 1);
const GRAFANA: &str = "https://grafana.example.org/dashboards";

/// The sites ssoxy asked for are listed at the top, newest first, each with Allow; a site leaves
/// the list once it is allowed.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_popup_lists_what_ssoxy_asked_for() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    // Nothing asked: no card.
    let s = state(ready("chrome"), GRAFANA, &[], &[]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert_eq!(
        tab.eval("document.querySelector('#requested').classList.contains('hidden')")
            .await,
        true
    );

    let mut s = state(ready("chrome"), GRAFANA, &[], &[]);
    s["requested"] = json!([
        { "host": "a.example.org", "allow": "*.example.org", "count": 1, "agoMin": 30 },
        { "host": "taskwarrior.org", "allow": "taskwarrior.org", "count": 3, "agoMin": 2 },
    ]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#requested li')").await;
    let heading = tab
        .eval("document.querySelector('#requested h2').textContent")
        .await;
    assert_eq!(heading, "Requested by ssoxy");
    // Newest first, with how often and when.
    let names = tab
        .eval("[...document.querySelectorAll('#requested .name')].map((n) => n.textContent)")
        .await;
    // A parent domain says so: the button allows that, not just the host.
    assert_eq!(
        names,
        json!([
            "taskwarrior.orgasked 3 times, 2 min ago",
            "a.example.orgasked once, 30 min agoAllows *.example.org"
        ])
    );
    // Two patterns listed: one button for both, after one for each. No stray text: a `false` put
    // into `replaceChildren` is drawn as the word.
    assert_eq!(
        tab.buttons("#requested").await,
        ["Allow", "Allow", "Allow all 2 sites"]
    );
    assert!(!tab.text("#requested").await.contains("false"));
    // Allow: granted for good, and the host leaves the list.
    tab.click("#requested", "Allow").await;
    tab.wait("document.querySelectorAll('#requested li').length === 1")
        .await;
    assert_eq!(tab.granted().await, ["*://taskwarrior.org/*"]);
    // One left: nothing to allow all of, and still no stray text.
    assert_eq!(tab.buttons("#requested").await, ["Allow"]);
    assert!(!tab.text("#requested").await.contains("false"));
    // The second, which names a parent domain, grants that.
    tab.click("#requested", "Allow").await;
    tab.wait("document.querySelector('#requested').classList.contains('hidden')")
        .await;
    assert_eq!(
        tab.granted().await,
        ["*://taskwarrior.org/*", "*://*.example.org/*"]
    );
}

/// With more than one site listed, one click allows exactly the patterns each row says it allows,
/// in one request of the browser.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_popup_allows_every_listed_pattern_with_one_click() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let mut s = state(ready("chrome"), GRAFANA, &[], &[]);
    s["requested"] = json!([
        { "host": "a.example.org", "allow": "*.example.org", "count": 1, "agoMin": 30 },
        { "host": "b.example.org", "allow": "*.example.org", "count": 1, "agoMin": 20 },
        { "host": "taskwarrior.org", "allow": "taskwarrior.org", "count": 3, "agoMin": 2 },
    ]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#requested li')").await;
    // Three rows, two patterns: the label counts what is allowed, not the rows.
    assert_eq!(
        tab.buttons("#requested").await,
        ["Allow", "Allow", "Allow", "Allow all 2 sites"]
    );
    tab.click("#requested", "Allow all 2 sites").await;
    tab.wait("document.querySelector('#requested').classList.contains('hidden')")
        .await;
    assert_eq!(
        tab.granted().await,
        ["*://taskwarrior.org/*", "*://*.example.org/*"]
    );
}

/// A popup that ssoxy opened by itself takes no click for a moment, so a key pressed as it appears
/// can't click Allow; one the user opened takes clicks at once.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_popup_takes_no_click_just_after_it_opened_by_itself() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let requested =
        json!([{ "host": "taskwarrior.org", "allow": "taskwarrior.org", "count": 1, "agoMin": 0 }]);
    // Opened by ssoxy a moment ago: inert for the hold, with the list drawn, then not.
    let mut s = state(ready("chrome"), GRAFANA, &[], &[]);
    s["requested"] = requested.clone();
    s["popupAgoMs"] = json!(100);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#requested li')").await;
    assert_eq!(tab.eval("document.body.inert").await, true);
    tab.wait("document.body.inert === false").await;
    // Opened from the icon: let go at once, not after the hold (the page itself starts inert).
    let mut s = state(ready("chrome"), GRAFANA, &[], &[]);
    s["requested"] = requested;
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#requested li') && document.body.inert === false")
        .await;
}

/// More than five patterns are not offered as one click: any process that runs ssoxy can add rows,
/// and a flood of them is not to be swept in at once. Five still are.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_popup_offers_allow_all_for_a_few_sites_only() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let hosts = |n: usize| -> Value {
        (0..n)
            .map(|i| json!({ "host": format!("h{i}.example"), "allow": format!("h{i}.example"), "count": 1, "agoMin": i }))
            .collect()
    };
    let mut s = state(ready("chrome"), GRAFANA, &[], &[]);
    s["requested"] = hosts(5);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#requested li')").await;
    assert_eq!(
        tab.buttons("#requested").await.last().unwrap(),
        "Allow all 5 sites"
    );
    s["requested"] = hosts(6);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#requested li')").await;
    let buttons = tab.buttons("#requested").await;
    assert_eq!(buttons.len(), 6, "{buttons:?}");
    assert!(buttons.iter().all(|b| b == "Allow"), "{buttons:?}");
}

/// What the worker decided about the popup is under Diagnostics, for a report, and the section is
/// not there when it decided nothing.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_popup_shows_what_the_worker_decided_about_opening_itself() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let s = state(ready("chrome"), GRAFANA, &[], &[]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert_eq!(
        tab.eval("document.querySelector('#diag').classList.contains('hidden')")
            .await,
        true
    );

    let mut s = state(ready("chrome"), GRAFANA, &[], &[]);
    s["diag"] = json!([
        { "text": "popup refused by the browser: Could not find an active browser window.", "n": 4, "agoMin": 1 },
        { "text": "popup opened", "n": 1, "agoMin": 0 },
    ]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("!document.querySelector('#diag').classList.contains('hidden')")
        .await;
    // `textContent`: the section is closed, and a closed one has no rendered text.
    let text = tab
        .eval("document.querySelector('#diag-text').textContent")
        .await
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        text.contains(
            "popup refused by the browser: Could not find an active browser window. (x4)"
        ) && text.trim_end().ends_with("popup opened"),
        "{text}"
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_popup_shows_the_connection_and_the_site() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };

    // Connected, a site that isn't allowed: one primary button, the parent domain beside it.
    let s = state(ready("chrome"), GRAFANA, &[], &[]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert!(
        tab.text("#status").await.starts_with("Connected"),
        "{}",
        tab.text("#status").await
    );
    assert!(tab.text("#status").await.contains("--browser chrome"));
    assert_eq!(
        tab.buttons("#site").await,
        ["Allow grafana.example.org", "Allow *.example.org instead"]
    );
    assert_eq!(
        tab.eval("document.querySelector('#site button').className")
            .await,
        "primary wide"
    );
    assert_eq!(tab.text("#sites").await, "None yet.");
    assert_eq!(tab.eval("document.documentElement.lang").await, "en");

    // Allowing it: the browser's answer is "granted", and the popup says so, offering to remove it.
    tab.click("#site", "Allow grafana.example.org").await;
    tab.wait("document.querySelector('#site').innerText.includes('Allowed')")
        .await;
    assert_eq!(tab.granted().await, ["*://grafana.example.org/*"]);
    assert_eq!(tab.synced().await, ["site:*://grafana.example.org/*"]);
    assert_eq!(
        tab.buttons("#site").await,
        ["Remove grafana.example.org", "Also allow *.example.org"]
    );
    assert_eq!(tab.text("#sites .name").await, "grafana.example.org");
    assert_eq!(tab.buttons("#sites").await, ["Remove"]);
    assert_eq!(
        tab.eval("document.querySelector('#sites button').getAttribute('aria-label')")
            .await,
        "Remove grafana.example.org"
    );

    // Removing it from the list: the site card goes back to offering it, and the sync list drops it.
    tab.click("#sites", "Remove").await;
    tab.wait("!document.querySelector('#sites li')").await;
    assert_eq!(tab.buttons("#site").await[0], "Allow grafana.example.org");
    assert!(tab.granted().await.is_empty() && tab.synced().await.is_empty());

    // A site under an allowed parent domain: allowed, with that domain to remove and none to add.
    let s = state(
        ready("brave"),
        GRAFANA,
        &["*://*.example.org/*"],
        &["*://*.example.org/*"],
    );
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert_eq!(tab.buttons("#site").await, ["Remove *.example.org"]);
    assert!(tab.text("#status").await.contains("Brave"));

    // An address with no parent domain: one button, and nothing else on the card.
    let s = state(ready("chrome"), "http://192.168.1.10:3000/login", &[], &[]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert_eq!(tab.buttons("#site").await, ["Allow 192.168.1.10"]);
    assert_eq!(
        tab.eval("document.querySelector('#site .card').children.length")
            .await,
        2
    );

    // The sync list refuses the removal (over its quota): the site still goes from this browser,
    // the popup draws again, and it says once that the other browsers still list it.
    let mut s = state(
        ready("chrome"),
        GRAFANA,
        &["*://grafana.example.org/*"],
        &["*://grafana.example.org/*"],
    );
    s["syncFails"] = json!(true);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#sites li')").await;
    assert!(tab.text("#note").await.is_empty());
    tab.click("#sites", "Remove").await;
    tab.wait("!document.querySelector('#sites li')").await;
    assert!(
        tab.text("#note").await.contains("sync storage refused"),
        "{}",
        tab.text("#note").await
    );
    assert!(tab.granted().await.is_empty());
    assert_eq!(tab.buttons("#site").await[0], "Allow grafana.example.org");
    // Allowing again clears the note.
    tab.click("#site", "Allow grafana.example.org").await;
    tab.wait("document.querySelector('#sites li')").await;
    assert!(tab.text("#note").await.is_empty());

    // A tab that is not a web page.
    let s = state(ready("chrome"), "chrome://extensions", &[], &[]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site p')").await;
    assert!(
        tab.text("#site")
            .await
            .starts_with("Open the site you want ssoxy to use")
    );
    assert!(tab.buttons("#site").await.is_empty());

    // Not connected: the reason and the command that fixes it.
    for (status, wants) in [
        (
            "Specified native messaging host not found.",
            "ssoxy setup --browser edge",
        ),
        ("Native host has exited.", "tries again every minute"),
    ] {
        let s = state(
            json!({ "status": status, "browser": null, "name": "edge" }),
            GRAFANA,
            &[],
            &[],
        );
        let tab = chrome.open("popup.html", &s, false, POPUP).await;
        tab.wait("document.querySelector('#status').innerText.includes('Not connected')")
            .await;
        assert!(
            tab.text("#status").await.contains(wants),
            "{}",
            tab.text("#status").await
        );
        // The browser's own words are shown, and for a host it can't find, where else to look.
        let shown = tab.text("#status").await;
        assert_eq!(
            shown.contains(&format!("The browser says: “{status}”")),
            status.contains("not found"),
            "{shown}"
        );
        assert_eq!(
            shown.contains("Already ran it?"),
            status.contains("not found"),
            "{shown}"
        );
    }
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_public_suffix_is_never_offered_nor_counted() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };

    // The registrable domain and the host, and nothing above them: not `*.com.br`.
    let shop = "https://shop.example.com.br/cart";
    let s = state(ready("brave"), shop, &[], &[]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert_eq!(
        tab.buttons("#site").await,
        [
            "Allow shop.example.com.br",
            "Allow *.example.com.br instead"
        ]
    );

    // A trailing dot is the same host: the offers carry none, and the browser grants the same.
    let s = state(
        ready("brave"),
        "https://shop.example.com.br./cart",
        &[],
        &[],
    );
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert_eq!(
        tab.buttons("#site").await,
        [
            "Allow shop.example.com.br",
            "Allow *.example.com.br instead"
        ]
    );

    // A parent with suffixes beneath it (`s3.amazonaws.com`) is offered as that host alone.
    let s = state(ready("chrome"), "https://a.b.amazonaws.com/", &[], &[]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert_eq!(
        tab.buttons("#site").await,
        [
            "Allow a.b.amazonaws.com",
            "Allow *.b.amazonaws.com instead",
            "Allow amazonaws.com instead"
        ]
    );

    // A page under a private suffix is its own site: the host only.
    let s = state(ready("chrome"), "https://alice.github.io/", &[], &[]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert_eq!(tab.buttons("#site").await, ["Allow alice.github.io"]);

    // A permission an older popup granted: the site is not allowed by it, the list says why and
    // still removes it, and no other browser is told to allow it again.
    let wide = "*://*.com.br/*";
    let s = state(ready("chrome"), shop, &[wide], &[wide]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#sites li')").await;
    assert_eq!(
        tab.buttons("#site").await,
        [
            "Allow shop.example.com.br",
            "Allow *.example.com.br instead"
        ]
    );
    assert!(tab.text("#sites").await.contains("public suffix"));
    let s = state(ready("chrome"), shop, &[], &[wide]);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("document.querySelector('#site button')").await;
    assert!(
        tab.eval("document.querySelector('#restore').classList.contains('hidden')")
            .await
            .as_bool()
            .unwrap()
    );
    tab.click("#site", "Allow *.example.com.br instead").await;
    tab.wait("document.querySelector('#site').innerText.includes('Allowed')")
        .await;
    assert_eq!(tab.granted().await, ["*://*.example.com.br/*"]);
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_popup_says_which_side_to_update_when_ssoxy_and_the_extension_differ() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    // The older side updates: ssoxy when its protocol is older than the extension's, or it
    // announced none, the extension when ssoxy's is newer.
    for (host, title, wants) in [
        (
            json!({ "protocol": null, "version": null }),
            "Update ssoxy",
            "Update ssoxy to 0.11.0 or later",
        ),
        (
            json!({ "protocol": 1, "version": "0.10.0" }),
            "Update ssoxy",
            "ssoxy 0.10.0 is older than this extension supports",
        ),
        (
            json!({ "protocol": 3, "version": "0.12.0" }),
            "Update the extension",
            "ssoxy 0.12.0 is newer than this extension supports",
        ),
    ] {
        let status = json!({
            "status": "ssoxy and this extension speak different protocols",
            "code": "protocol_mismatch", "host": host, "protocol": 2, "needs": "0.11.0",
            "browser": null, "name": "chrome",
        });
        let tab = chrome
            .open(
                "popup.html",
                &state(status, GRAFANA, &[], &[]),
                false,
                POPUP,
            )
            .await;
        tab.wait("document.querySelector('#status').innerText.includes('Update')")
            .await;
        let shown = tab.text("#status").await;
        assert!(shown.contains(title) && shown.contains(wants), "{shown}");
        assert!(!shown.contains("tries again every minute"), "{shown}");
    }
}

/// The status line names the ssoxy that answered and the footer the extension's own version; an
/// ssoxy that says the extension is old (ADR 0079) turns the status into an update notice.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_popup_names_ssoxy_and_says_when_the_extension_is_old() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    for (update, title, wants) in [
        (
            json!(null),
            "Connected to ssoxy v0.13.0",
            "ssoxy serves this browser as Chrome",
        ),
        (
            json!("0.13.0"),
            "Update the extension",
            "which needs extension 0.13.0 or later. This one is v0.10.0.",
        ),
    ] {
        let status = json!({
            "status": "ready", "browser": "chrome", "name": "chrome",
            "host": { "protocol": 2, "version": "0.13.0", "update": update },
        });
        let tab = chrome
            .open(
                "popup.html",
                &state(status, GRAFANA, &[], &[]),
                false,
                POPUP,
            )
            .await;
        tab.wait("document.querySelector('#status').innerText.includes('ssoxy v')")
            .await;
        let shown = tab.text("#status").await;
        assert!(shown.starts_with(title) && shown.contains(wants), "{shown}");
        assert!(tab.text("footer").await.contains("Extension v0.10.0"));
    }
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn sites_from_another_browser_are_offered_again() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let synced = [
        "*://a.example.org/*",
        "*://b.example.org/*",
        "*://*.corp.example.org/*",
    ];

    // A new browser: none of the three is allowed, so one button allows all of them.
    let s = state(ready("chrome"), GRAFANA, &[], &synced);
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("!document.querySelector('#restore').classList.contains('hidden')")
        .await;
    assert!(
        tab.text("#restore")
            .await
            .starts_with("3 sites you allowed aren't allowed in this browser")
    );
    assert!(
        tab.text("#restore")
            .await
            .contains("*.corp.example.org, a.example.org, b.example.org")
    );
    assert_eq!(tab.buttons("#restore").await, ["Allow these 3 sites again"]);
    tab.click("#restore", "Allow these 3 sites again").await;
    tab.wait("document.querySelector('#restore').classList.contains('hidden')")
        .await;
    let mut granted = tab.granted().await;
    granted.sort();
    assert_eq!(
        granted,
        [
            "*://*.corp.example.org/*",
            "*://a.example.org/*",
            "*://b.example.org/*"
        ]
    );
    assert_eq!(tab.synced().await.len(), 3);

    // A site under an allowed parent domain isn't missing; the other one is.
    let s = state(
        ready("chrome"),
        GRAFANA,
        &["*://*.example.org/*"],
        &["*://a.example.org/*", "*://other.test/*"],
    );
    let tab = chrome.open("popup.html", &s, false, POPUP).await;
    tab.wait("!document.querySelector('#restore').classList.contains('hidden')")
        .await;
    assert!(
        tab.text("#restore")
            .await
            .starts_with("1 site you allowed aren't allowed")
    );
    assert_eq!(tab.buttons("#restore").await, ["Allow this site again"]);

    // The options page lists the union, and removing a site drops it here and from the list.
    let tab = chrome.open("options.html", &s, false, PAGE).await;
    tab.wait("document.querySelector('#sites li')").await;
    let names = tab
        .eval("[...document.querySelectorAll('#sites .name')].map((n) => n.textContent)")
        .await;
    assert_eq!(
        names,
        json!(["*.example.org", "a.example.org", "other.test"])
    );
    tab.click("#restore", "Allow this site again").await;
    tab.wait("document.querySelector('#restore').classList.contains('hidden')")
        .await;
    assert!(tab.granted().await.contains(&"*://other.test/*".to_owned()));
    tab.click("#sites", "Remove").await; // *.example.org
    tab.wait("document.querySelectorAll('#sites li').length === 2")
        .await;
    assert_eq!(
        tab.synced().await,
        ["site:*://a.example.org/*", "site:*://other.test/*"]
    );

    // The welcome page: the same offer, and the command when ssoxy isn't set up for this browser.
    let s = state(
        json!({ "status": "Specified native messaging host not found.", "name": "chrome" }),
        GRAFANA,
        &[],
        &synced,
    );
    let tab = chrome.open("welcome.html", &s, false, PAGE).await;
    tab.wait("document.querySelector('#status code')").await;
    assert_eq!(
        tab.text("#status code").await,
        "ssoxy setup --browser chrome"
    );
    tab.wait("!document.querySelector('#restore').classList.contains('hidden')")
        .await;
    tab.click("#restore", "Allow these sites again").await;
    tab.wait("document.querySelector('#restore').classList.contains('hidden')")
        .await;
    let s = state(ready("chrome"), GRAFANA, &[], &[]);
    let tab = chrome.open("welcome.html", &s, false, PAGE).await;
    tab.wait("document.querySelector('#status').innerText.startsWith('Connected')")
        .await;
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_welcome_page_stops_asking_after_a_while() {
    // Each ask makes the extension start ssoxy's host, so a page left open must not ask for ever.
    // The stub's clock jumps a minute per reading, so the two minutes pass in a few polls.
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let down = json!({ "status": "Specified native messaging host not found.", "name": "chrome" });
    let mut s = state(down, GRAFANA, &[], &[]);
    s["fastClock"] = json!(true);
    let tab = chrome.open("welcome.html", &s, false, PAGE).await;
    tab.wait("document.querySelector('#status button')").await;
    assert!(
        tab.text("#status").await.contains("Then check again."),
        "{}",
        tab.text("#status").await
    );
    let asked = tab.eval("window.__asked").await.as_u64().unwrap();
    assert!(asked >= 2, "it asked more than once before giving up");
    tokio::time::sleep(Duration::from_millis(7000)).await;
    assert_eq!(
        tab.eval("window.__asked").await.as_u64().unwrap(),
        asked,
        "it kept asking"
    );
    // The button asks again, and it gives up again.
    tab.click("#status", "Check again").await;
    tab.wait(&format!("window.__asked > {asked}")).await;
    tab.wait("document.querySelector('#status button')").await;
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_welcome_page_leaves_a_status_that_did_not_change_alone() {
    // #status is a live region: a screen reader reads out each rewrite of it again, and the
    // browser repaints it, every few seconds for as long as the page waits for ssoxy.
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let down = json!({ "status": "Specified native messaging host not found.", "name": "chrome" });
    let s = state(down, GRAFANA, &[], &[]);
    let tab = chrome.open("welcome.html", &s, false, PAGE).await;
    tab.wait("document.querySelector('#status code')").await;
    tab.eval("(window.__line = document.querySelector('#status .status'), true)")
        .await;
    tab.wait("window.__asked >= 3").await;
    assert_eq!(
        tab.eval("document.querySelector('#status .status') === window.__line")
            .await,
        true,
        "the same status was written again"
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_pages_follow_the_system_theme() {
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let s = state(ready("chrome"), GRAFANA, &[], &[]);
    for page in ["popup.html", "options.html", "welcome.html", "group.html"] {
        for (dark, bg, fg) in [
            (false, "rgb(255, 255, 255)", "rgb(31, 35, 40)"),
            (true, "rgb(13, 17, 23)", "rgb(230, 237, 243)"),
        ] {
            let tab = chrome.open(page, &s, dark, PAGE).await;
            let css = "(() => { const c = getComputedStyle(document.body); return [c.backgroundColor, c.color, getComputedStyle(document.documentElement).colorScheme].join('|'); })()";
            let got = tab.eval(css).await;
            assert_eq!(got, format!("{bg}|{fg}|light dark"), "{page}, dark: {dark}");
        }
    }
}

/// Standard base64 to bytes.
fn unbase64(s: &str) -> Vec<u8> {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.bytes().filter(|c| *c != b'=') {
        acc = acc << 6 | T.iter().position(|t| *t == c).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

impl Chrome {
    /// The popup for `state` as a PNG (base64) at twice its size, and its height in CSS pixels.
    async fn popup(&self, state: &Value, dark: bool) -> (String, u32) {
        let tab = self.open("popup.html", state, dark, POPUP).await;
        tab.wait("!document.querySelector('#status').innerText.includes('Checking') && document.querySelector('#sites').children.length").await;
        let height = tab.height().await;
        (tab.shot(340, height).await, height)
    }

    /// `html` as a 1280 by 800 PNG, written to `path`.
    async fn draw(&self, html: &str, path: &Path) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::copy(
            extension_dir().join("icon-32.png"),
            dir.path().join("icon.png"),
        )
        .unwrap();
        std::fs::write(dir.path().join("frame.html"), html).unwrap();
        let url = format!(
            "file:///{}",
            dir.path()
                .join("frame.html")
                .display()
                .to_string()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        let target = self
            .call("Target.createTarget", json!({ "url": "about:blank" }), None)
            .await;
        let attach = json!({ "targetId": target["targetId"], "flatten": true });
        let session = self.call("Target.attachToTarget", attach, None).await["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();
        let s = Some(session.as_str());
        let metrics =
            json!({ "width": 1280, "height": 800, "deviceScaleFactor": 1, "mobile": false });
        self.call("Emulation.setDeviceMetricsOverride", metrics, s)
            .await;
        self.call("Page.navigate", json!({ "url": url }), s).await;
        let tab = Tab {
            mux: &self.mux,
            session: session.clone(),
        };
        tab.wait(
            "document.readyState === 'complete' && [...document.images].every((i) => i.complete)",
        )
        .await;
        std::fs::write(path, unbase64(&tab.shot(1280, 800).await)).unwrap();
    }
}

const FRAME_CSS: &str = "body{margin:0;width:1280px;height:800px;background:#e8eef8;font:16px system-ui,'Segoe UI',sans-serif;position:relative;overflow:hidden}
h1{position:absolute;left:64px;top:44px;margin:0;font-size:40px;color:#0f172a}
.sub{position:absolute;left:64px;top:104px;margin:0;font-size:20px;color:#334155;width:1150px}
.win{position:absolute;left:64px;top:196px;width:1152px;height:640px;background:#fff;border-radius:12px 12px 0 0;box-shadow:0 10px 40px rgba(15,23,42,.14);overflow:hidden}
.bar{height:56px;background:#eef2f8;display:flex;align-items:center;gap:10px;padding:0 18px;border-bottom:1px solid #dbe2ec}
.dot{width:12px;height:12px;border-radius:50%;background:#cbd5e1}
.url{flex:1;margin-left:14px;background:#fff;border-radius:20px;padding:9px 16px;font-size:16px;color:#1e293b}
.skel{position:absolute;background:#e2e8f0;border-radius:10px}
.card{position:absolute;background:#f1f5f9;border-radius:14px}
.pop{position:absolute;width:380px;border-radius:12px;box-shadow:0 12px 40px rgba(15,23,42,.28),0 0 0 1px rgba(15,23,42,.08);overflow:hidden}
.pop img{display:block;width:100%}
.ext{position:absolute;width:30px;height:30px;border-radius:6px}
.term{position:absolute;left:64px;top:200px;width:700px;box-sizing:border-box;padding:30px 32px;background:#0f172a;border-radius:16px;color:#e2e8f0;font:19px/1.6 ui-monospace,Consolas,Menlo,monospace;white-space:pre-wrap;overflow-wrap:anywhere}
.term b{color:#7dd3fc;font-weight:400}";

fn page(heading: &str, sub: &str, body: &str) -> String {
    format!(
        "<!doctype html><meta charset=utf-8><style>{FRAME_CSS}</style><h1>{heading}</h1><p class=sub>{sub}</p>{body}"
    )
}

#[tokio::test]
#[ignore = "draws the Chrome Web Store screenshots; set SSOXY_WRITE_SCREENSHOTS=1 and SSOXY_REQUIRE_BROWSER=1"]
async fn screenshots() {
    if std::env::var_os("SSOXY_WRITE_SCREENSHOTS").is_none() {
        return;
    }
    let Some(chrome) = Chrome::launch() else {
        return;
    };
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/web-store");
    let others = ["*://github.com/*", "*://wiki.example.com/*"];

    let state1 = state(ready("chrome"), GRAFANA, &others, &others);
    let (popup, h) = chrome.popup(&state1, false).await;
    let body = format!(
        "<div class=win><div class=bar><i class=dot></i><i class=dot></i><i class=dot></i><span class=url>grafana.example.org/dashboards</span><img src=icon.png style='width:26px;height:26px;border-radius:6px'></div>\
         <i class=skel style='left:40px;top:92px;width:640px;height:26px'></i><i class=skel style='left:40px;top:134px;width:360px;height:18px'></i>\
         <i class=card style='left:40px;top:222px;width:340px;height:220px'></i><i class=card style='left:405px;top:222px;width:340px;height:220px'></i><i class=card style='left:770px;top:222px;width:340px;height:220px'></i>\
         <div class=pop style='right:22px;top:56px'><img src='data:image/png;base64,{popup}' style='height:{}px'></div></div>",
        h * 380 / 340
    );
    let html = page(
        "Allow ssoxy one site at a time",
        "Open the site, click the ssoxy icon and allow it, or its parent domain if the site keeps its session there.",
        &body,
    );
    chrome.draw(&html, &docs.join("screenshot-1.png")).await;

    let granted = ["*://grafana.example.org/*", others[0], others[1]];
    let state2 = state(ready("chrome"), GRAFANA, &granted, &granted);
    let (popup, h) = chrome.popup(&state2, false).await;
    let body = format!(
        "<div class=term><b>$</b> ssoxy run https://grafana.example.org --mcp \\\n    --env 'GRAFANA_URL={{url}}' \\\n    --env 'GRAFANA_SERVICE_ACCOUNT_TOKEN={{token}}' \\\n    -- mcp-grafana\nssoxy: sending 1 cookie(s) from the ssoxy browser extension to https://grafana.example.org: grafana_session</div>\
         <img class=ext src=icon.png style='right:64px;top:196px'>\
         <div class=pop style='right:64px;top:236px'><img src='data:image/png;base64,{popup}' style='height:{}px'></div>",
        h * 380 / 340
    );
    let html = page(
        "Your local tools use the session you already have",
        "ssoxy runs the tool behind a proxy on 127.0.0.1 and adds the site's cookies, read through this extension.",
        &body,
    );
    chrome.draw(&html, &docs.join("screenshot-2.png")).await;

    // Extra views for a look at the other states, when a folder is named.
    if let Some(dir) = std::env::var_os("SSOXY_SHOTS_DIR") {
        let dir = PathBuf::from(dir);
        let down = state(
            json!({ "status": "Specified native messaging host not found.", "name": "chrome" }),
            GRAFANA,
            &[],
            &[],
        );
        let restore = state(
            ready("edge"),
            GRAFANA,
            &[],
            &[
                "*://a.example.org/*",
                "*://b.example.org/*",
                "*://*.corp.example.org/*",
            ],
        );
        for (name, state, dark) in [
            ("popup-dark", &state2, true),
            ("popup-down", &down, false),
            ("popup-down-dark", &down, true),
            ("popup-restore", &restore, false),
            ("popup-restore-dark", &restore, true),
        ] {
            let (png, _) = chrome.popup(state, dark).await;
            std::fs::write(dir.join(format!("{name}.png")), unbase64(&png)).unwrap();
        }
        for (name, page, state, dark) in [
            ("options", "options.html", &restore, false),
            ("options-dark", "options.html", &state2, true),
            ("welcome", "welcome.html", &down, false),
            ("welcome-dark", "welcome.html", &restore, true),
            ("group", "group.html", &restore, false),
        ] {
            let tab = chrome.open(page, state, dark, (900, 640, 1)).await;
            tab.wait("document.querySelector('#status, #sites, h1')")
                .await;
            tokio::time::sleep(Duration::from_millis(600)).await;
            std::fs::write(
                dir.join(format!("{name}.png")),
                unbase64(&tab.shot(900, 640).await),
            )
            .unwrap();
        }
    }
}
