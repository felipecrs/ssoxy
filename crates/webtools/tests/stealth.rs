//! `ssoxy web`'s own browser against a local lab page that looks for the marks of an automated
//! browser, the ones open-source bot detectors read (docs/adr/0026-own-browser-looks-regular.md and
//! docs/adr/0056-own-browser-lab-and-leaks.md): a real headless Chrome over its pipe, on a
//! throwaway profile, never a window. Like `browser.rs`, it runs only when `SSOXY_REQUIRE_BROWSER`
//! is set. Never pointed at a real site's bot check: everything is served from this process.
//!
//! The page (`stealth/probe.html`) writes each check as `{ ok, seen, kind }`: `must` is asserted,
//! `host` depends on the machine (printed, not asserted), `limit` is a known mark ssoxy can't remove
//! without lying about the machine (printed; the test fails when one starts passing, so the ADR's
//! list stays true). `cargo test -p ssoxy-webtools --test stealth -- --nocapture` prints the table.
use serde_json::{Value, json};
use ssoxy_core::config::BrowserKind;
use ssoxy_webtools::browser::{Browse, Browser, Load, Scope, Via};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;
use url::Url;

const PROBE: &str = include_str!("stealth/probe.html");
const FRAME: &str = include_str!("stealth/frame.html");
const MID: &str = include_str!("stealth/mid.html");
const LEAF: &str = include_str!("stealth/leaf.html");
const SW: &str = include_str!("stealth/sw.js");
const CSP: &str = include_str!("stealth/csp.html");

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
            headers.insert(name.to_ascii_lowercase(), value.trim().into());
        }
    }
    let (mut kind, mut extra) = ("text/html", "");
    let body = match first.split(' ').nth(1) {
        Some("/frame") => FRAME.to_owned(),
        Some("/mid") => MID.replace("LEAF", &format!("http://localhost:{port}/leaf")),
        Some("/leaf") => LEAF.to_owned(),
        Some("/headers") => {
            kind = "application/json";
            Value::Object(headers).to_string()
        }
        Some("/sw.js") => {
            kind = "text/javascript";
            SW.to_owned()
        }
        Some("/csp") => {
            extra = "Content-Security-Policy: script-src 'unsafe-inline'\r\n";
            CSP.to_owned()
        }
        Some("/ran.js") => {
            kind = "text/javascript";
            "window.ran = true".to_owned()
        }
        _ => PROBE
            .replace("HEADERS", &Value::Object(headers).to_string())
            .replace("FRAME", &format!("'http://127.0.0.1:{port}/frame'"))
            .replace("MID", &format!("'http://127.0.0.1:{port}/mid'")),
    };
    // Asks for the high-entropy hints too, as a site that reads them would.
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{extra}Accept-CH: Sec-CH-UA-Full-Version-List, \
         Sec-CH-UA-Platform-Version\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = conn.write_all(reply.as_bytes());
}

/// One line of the table: what a detector asks, whether a regular browser passes it, what ssoxy's
/// browser showed, and how much the lab holds it to (`must`, `host` or `limit`).
struct Check {
    name: String,
    ok: bool,
    seen: String,
    kind: String,
}

/// The checks the page made, and the ones only this side can make: the headers its requests
/// carried and what a script in its world could tell about whoever read it.
fn checks(r: &Value, traps: &Value, csp: &Value) -> Vec<Check> {
    let mut all: Vec<Check> = (r["checks"].as_object().into_iter().flatten())
        .map(|(name, c)| Check {
            name: name.clone(),
            ok: c["ok"] == true,
            seen: c["seen"]
                .as_str()
                .map_or(c["seen"].to_string(), str::to_owned),
            kind: c["kind"].as_str().unwrap_or("must").to_owned(),
        })
        .collect();
    let mut add = |name: &str, ok: bool, seen: String, kind: &str| {
        all.push(Check {
            name: name.to_owned(),
            ok,
            seen,
            kind: kind.to_owned(),
        });
    };
    let h = |k: &str| r["headers"][k].as_str().unwrap_or("").to_owned();
    let ua = r["top"]["ua"].as_str().unwrap_or_default();
    add(
        "User-Agent header is navigator.userAgent",
        h("user-agent") == ua,
        h("user-agent"),
        "must",
    );
    let brands = h("sec-ch-ua");
    add(
        "Sec-CH-UA header: Google Chrome, no Headless",
        brands.contains("Google Chrome") && !brands.contains("Headless"),
        brands,
        "must",
    );
    let platform = r["high"]["platform"]
        .as_str()
        .or_else(|| {
            r["checks"]["platform: user agent, navigator.platform and client hints agree"]["seen"]
                .as_str()
        })
        .unwrap_or("");
    add(
        "Sec-CH-UA-Platform and -Mobile match the page's client hints",
        h("sec-ch-ua-mobile") == "?0"
            && !h("sec-ch-ua-platform").is_empty()
            && platform.to_ascii_lowercase().contains(
                &h("sec-ch-ua-platform")
                    .trim_matches('"')
                    .to_ascii_lowercase()
                    .replace("windows", "win"),
            ),
        format!("{} {}", h("sec-ch-ua-platform"), h("sec-ch-ua-mobile")),
        "must",
    );
    add(
        "Sec-CH-UA-Full-Version-List header (a later request, as Accept-CH asks) has the full versions",
        r["later"]["sec-ch-ua-full-version-list"]
            .as_str()
            .is_some_and(|l| l.contains("Google Chrome") && !l.contains("Headless")),
        r["later"]["sec-ch-ua-full-version-list"].to_string(),
        "must",
    );
    let seen = format!(
        "dest={} mode={} site={} user={} upgrade={}",
        h("sec-fetch-dest"),
        h("sec-fetch-mode"),
        h("sec-fetch-site"),
        h("sec-fetch-user"),
        h("upgrade-insecure-requests")
    );
    add(
        "Sec-Fetch headers as a typed address: document, navigate, none, ?1",
        h("sec-fetch-dest") == "document"
            && h("sec-fetch-mode") == "navigate"
            && h("sec-fetch-site") == "none"
            && h("sec-fetch-user") == "?1"
            && h("upgrade-insecure-requests") == "1",
        seen,
        "must",
    );
    let marks: Vec<&str> = r["headers"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(k, _)| k.as_str())
        .filter(|k| k.contains("devtools") || k.contains("automation") || *k == "purpose")
        .collect();
    add(
        "no DevTools or automation request headers",
        marks.is_empty(),
        marks.join(","),
        "must",
    );
    add(
        "service worker: User-Agent header is the page's",
        r["serviceWorker"]["header"] == r["top"]["ua"],
        r["serviceWorker"]["header"].to_string(),
        "must",
    );
    // Whoever reads the page by evaluating in its world calls what the page hooked.
    let calls: Vec<&Value> = (traps.as_array().into_iter().flatten())
        .filter(|t| t["auto"] == true)
        .collect();
    let apis: std::collections::BTreeSet<&str> =
        calls.iter().filter_map(|t| t["api"].as_str()).collect();
    add(
        "mainWorldExecution: nothing calls the page's hooked DOM from outside it",
        calls.is_empty(),
        format!(
            "{} calls: {}",
            calls.len(),
            apis.into_iter().collect::<Vec<_>>().join(",")
        ),
        "must",
    );
    let frames: Vec<String> = (calls.iter())
        .flat_map(|t| t["frames"].as_array().into_iter().flatten())
        .filter_map(|f| f.as_str().map(str::to_owned))
        .collect();
    // `at <anonymous>:1:9` is what an evaluation with no name looks like; a bare file name, a
    // `pptr:` or a `sourceURL` is a script the client named.
    let named: Vec<&String> = frames
        .iter()
        .filter(|f| {
            f.contains("pptr:")
                || f.contains("UtilityScript")
                || f.contains("sourceURL")
                || f.contains("__puppeteer")
                || names_a_bare_file(f)
        })
        .collect();
    add(
        "sourceUrlLeak: no named script in the stack of what evaluated in the page",
        named.is_empty(),
        named.first().map_or_else(
            || frames.first().map_or("no call".to_owned(), |f| f.clone()),
            |f| (*f).clone(),
        ),
        "must",
    );
    add(
        "bypassCSP: a policy that allows no external script is obeyed",
        csp["ran"] == false,
        csp.to_string(),
        "must",
    );
    all
}

/// Whether the frame `at name:line:col` names a file with no address, as `//# sourceURL=app.js`
/// does; `<anonymous>` is how an unnamed evaluation shows.
fn names_a_bare_file(frame: &str) -> bool {
    let at = frame.trim().trim_start_matches("at ");
    let place = at
        .rsplit(['(', ' '])
        .next()
        .unwrap_or(at)
        .trim_end_matches(')');
    let file = place.rsplitn(3, ':').nth(2).unwrap_or("");
    !file.is_empty() && file != "<anonymous>" && !file.contains("://") && !file.contains(':')
}

fn report(label: &str, all: &[Check]) {
    eprintln!(
        "\n### {label}\n\n| Check | Regular browser's answer | ssoxy's browser | Held to | Seen |\n|---|---|---|---|---|"
    );
    for c in all {
        eprintln!(
            "| {} | pass | {} | {} | {} |",
            c.name,
            if c.ok { "pass" } else { "MARK" },
            c.kind,
            c.seen.replace('|', "/")
        );
    }
}

/// Reads the lab page out of what the browser returned.
fn read(html: &str) -> (Value, Value) {
    let doc = dom_query::Document::from(html);
    let r: Value = serde_json::from_str(&doc.select("#done").text()).expect("#done holds JSON");
    let traps: Value = serde_json::from_str(&doc.select("#traps").text()).unwrap_or(json!([]));
    (r, traps)
}

/// The same lab page in a headless Chrome started with no flag of ssoxy's and a DevTools client that
/// enabled `Runtime`, as a driver does by default: the lab must see the marks. Without this the
/// lab could pass for lack of looking.
async fn control(url: &Url, csp: &Url) -> Vec<Check> {
    use ssoxy_cdp::mux::Mux;
    const T: Duration = Duration::from_secs(20);
    let exe = ssoxy_cdp::executable(BrowserKind::Chrome).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mux = Mux::launch(&exe, dir.path(), &["--headless"]).unwrap();
    let mut out = Vec::new();
    for (i, page) in [url, csp].into_iter().enumerate() {
        let t = mux
            .call(
                "Target.createTarget",
                json!({ "url": "about:blank" }),
                None,
                T,
            )
            .await
            .unwrap();
        let params = json!({ "targetId": t["targetId"], "flatten": true });
        let s = mux
            .call("Target.attachToTarget", params, None, T)
            .await
            .unwrap();
        let s = s["sessionId"].as_str().unwrap().to_owned();
        mux.call("Runtime.enable", json!({}), Some(&s), T)
            .await
            .unwrap();
        let nav = json!({ "url": page.as_str() });
        mux.call("Page.navigate", nav, Some(&s), T).await.unwrap();
        let mut html = String::new();
        // The page's own waits add up to 19 s at most; the loop gives it 30.
        for _ in 0..120 {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let eval = json!({ "expression": "document.querySelector('#done') ? document.documentElement.outerHTML : ''", "returnByValue": true });
            let v = mux
                .call("Runtime.evaluate", eval, Some(&s), T)
                .await
                .unwrap();
            if let Some(h) = v["result"]["value"].as_str().filter(|h| !h.is_empty()) {
                html = h.to_owned();
                break;
            }
        }
        assert!(!html.is_empty(), "the control page never finished");
        if i == 0 {
            let (r, traps) = read(&html);
            out = checks(&r, &traps, &json!({}));
        } else {
            let csp: Value = serde_json::from_str(
                &dom_query::Document::from(html.as_str())
                    .select("#done")
                    .text(),
            )
            .unwrap();
            out.retain(|c| !c.name.starts_with("bypassCSP"));
            out.extend(
                checks(&json!({}), &json!([]), &csp)
                    .into_iter()
                    .filter(|c| c.name.starts_with("bypassCSP")),
            );
        }
    }
    mux.close(Duration::from_secs(3)).await;
    out
}

/// Each mark, in both kinds of tab ssoxy's own browser opens, and the control that shows the lab sees them.
#[tokio::test(flavor = "multi_thread")]
async fn ssoxys_own_browser_shows_no_automation_marks() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || serve(listener));
    let url = Url::parse(&format!("http://localhost:{port}/probe")).unwrap();
    let csp_url = Url::parse(&format!("http://localhost:{port}/csp")).unwrap();

    // The control: the lab fails a browser that shows marks.
    let marks = control(&url, &csp_url).await;
    report(
        "Control: Chrome headless with no flag and Runtime.enable",
        &marks,
    );
    for must in [
        "navigator.webdriver",
        "user agent has no Headless",
        "Runtime.enable: nothing serializes the console",
        "mainWorldExecution: nothing calls the page's hooked DOM from outside it",
    ] {
        let c = marks.iter().find(|c| c.name == must).expect(must);
        assert!(!c.ok, "the lab missed a mark the control shows: {must}");
    }

    let browser = Browser::new(BrowserKind::Chrome, None, Via::Own);
    let mut failures = Vec::new();
    // Both kinds of tab: one with the cookies copied in, and an isolated one, as a link outside
    // the catalog gets.
    for isolated in [false, true] {
        let load = |ready: &str| Load {
            isolated,
            ready: Some(ready.into()),
            scope: Scope::new(["localhost".to_owned()]),
            ..Load::default()
        };
        let page = browser.open(&url, load("#done")).await.unwrap();
        let (r, traps) = read(&page.html);
        // The same page also holds a file for the browser to fetch, as ssoxy's `linked` reads: the
        // fetch runs in ssoxy's world, with the page's cookies and origin.
        let csp_load = Load {
            linked: Some("#ref".into()),
            ..load("#done")
        };
        let csp_page = browser.open(&csp_url, csp_load).await.unwrap();
        if !csp_page
            .linked
            .as_deref()
            .is_some_and(|l| l.contains("user-agent"))
        {
            failures.push(format!(
                "isolated={isolated}: the linked file wasn't fetched: {:?}",
                csp_page.linked
            ));
        }
        let csp: Value = serde_json::from_str(
            &dom_query::Document::from(csp_page.html.as_str())
                .select("#done")
                .text(),
        )
        .unwrap();
        let all = checks(&r, &traps, &csp);
        report(&format!("ssoxy's own browser, isolated={isolated}"), &all);
        let missed: Vec<String> = all
            .iter()
            .filter(|c| c.kind == "must" && !c.ok)
            .map(|c| format!("{}: {}", c.name, c.seen))
            .collect();
        failures.extend(
            missed
                .into_iter()
                .map(|m| format!("isolated={isolated}: {m}")),
        );
        let kept: Vec<&str> = all
            .iter()
            .filter(|c| c.kind == "limit" && c.ok)
            .map(|c| c.name.as_str())
            .collect();
        if !kept.is_empty() {
            failures.push(format!(
                "no longer a mark, take it out of the ADR's known limits: {kept:?}"
            ));
        }
    }
    browser.shutdown().await;
    assert!(failures.is_empty(), "marks:\n{}", failures.join("\n"));
}
