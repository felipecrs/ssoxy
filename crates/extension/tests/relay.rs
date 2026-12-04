//! The DevTools relay of "ssoxy actions" (extension/relay.js) in a real browser: whatever its
//! client sends, the extension keeps it to its own tabs, on the sites the user allowed, and to the
//! methods actions use. Chrome's `debugger` permission reaches every site's cookies, so the relay
//! is the bound (docs/adr/0020-extension-debugger.md). It needs Chrome and runs only when
//! `SSOXY_REQUIRE_BROWSER` is set (as it is in CI). The browser runs headless on a throwaway
//! profile, and the extension names a native host that doesn't exist, so no host starts: the
//! test calls the relay in the extension's service worker, as the host's messages would.
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_core::config::BrowserKind;
use ssoxy_extension::{ACTIONS_EXTENSION_ID, HOST_NAME, actions_manifest};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

/// Pages on 127.0.0.1 (the site the extension may drive) and localhost (one it may not): `/frame`
/// embeds a localhost page, which runs in a process of its own; anything else is a plain page.
fn lab() -> u16 {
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
                let body = match first.split_whitespace().nth(1) {
                    Some("/frame") => {
                        format!("<main>outer</main><iframe src='http://localhost:{port}/inner'>")
                    }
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
    port
}

/// Runs in the service worker: opens a relay connection as the host would, drives a tab of the
/// allowed site through it, and tries every way it knows to the other site's cookie. Returns each
/// attempt's reply.
const SCENARIO: &str = r#"(async () => {
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));
  const replies = new Map();
  const events = [];
  const post = (m) => (m.msg?.id != null ? replies.get(m.msg.id)(m.msg) : events.push(m.msg ?? m));
  let n = 0;
  const cdp = (method, params = {}, sessionId) => new Promise((ok) => {
    replies.set(++n, ok);
    relay({ cdp: 1, msg: { id: n, method, params, sessionId } }, post);
  });
  const user = await chrome.tabs.create({ url: "OTHER/user", active: true });
  await pause(500);
  const userTarget = (await chrome.debugger.getTargets()).find((t) => t.tabId === user.id).id;
  relay({ cdp: 1, open: true }, post);
  const out = { opened: events.shift() };
  const { targetId } = (await cdp("Target.createTarget", { url: "BASE/frame", background: true })).result;
  const s = (await cdp("Target.attachToTarget", { targetId, flatten: true })).result.sessionId;
  await pause(1500);
  const ev = (expression, session) => cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, session);
  out.allowed = await ev("document.querySelector('main').textContent", s);
  for (const [m, p] of [
    ["Network.getAllCookies", {}],
    ["Network.getCookies", { urls: ["OTHER/"] }],
    ["Storage.getCookies", {}],
    ["Network.enable", {}],
    ["Target.createBrowserContext", {}],
    ["Target.getTargets", {}],
  ]) {
    out[`browser ${m}`] = await cdp(m, p);
    out[`tab ${m}`] = await cdp(m, p, s);
  }
  out.fetchOther = await ev("fetch('OTHER/', { credentials: 'include' }).then((r) => r.text(), String)", s);
  const child = events.find((e) => e.method === "Target.attachedToTarget");
  out.childOther = child ? await ev("document.cookie", child.params.sessionId) : "no child session";
  out.navigateOther = await cdp("Page.navigate", { url: "OTHER/x" }, s);
  out.attachUserTab = await cdp("Target.attachToTarget", { targetId: userTarget, flatten: true });
  out.guessedSession = await ev("document.cookie", `tab-${user.id}`);
  relay({ cdp: 1, close: true }, post);
  return out;
})()"#;

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_relay_keeps_the_debugger_off_other_sites_cookies() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let exe = cdp::executable(BrowserKind::Chrome).unwrap_or_else(|e| panic!("{e:#}"));
    let home = tempfile::tempdir().unwrap();
    let extension = home.path().join("extension");
    std::fs::create_dir(&extension).unwrap();
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("extension");
    for file in std::fs::read_dir(&source).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), extension.join(file.file_name())).unwrap();
    }
    // A host that doesn't exist, so the browser starts none, not even one the user registered.
    let background = std::fs::read_to_string(extension.join("background.js")).unwrap();
    std::fs::write(
        extension.join("background.js"),
        background.replace(HOST_NAME, "io.example.none"),
    )
    .unwrap();
    // The user allowed 127.0.0.1 in the popup; an unpacked extension gets the host permissions
    // its manifest requires without a prompt.
    let mut manifest: Value = serde_json::from_str(&actions_manifest()).unwrap();
    manifest["host_permissions"] = json!(["http://127.0.0.1/*"]);
    std::fs::write(extension.join("manifest.json"), manifest.to_string()).unwrap();

    let port = lab();
    let (base, other) = (
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
    );
    let flags = ["--headless", "--enable-unsafe-extension-debugging"];
    let mux = cdp::mux::Mux::launch(&exe, &home.path().join("profile"), &flags).unwrap();
    let wait = Duration::from_secs(30);
    let loaded = mux
        .call(
            "Extensions.loadUnpacked",
            json!({ "path": extension }),
            None,
            wait,
        )
        .await
        .unwrap();
    assert_eq!(loaded["id"], ACTIONS_EXTENSION_ID, "the key fixes the ID");
    let secret =
        json!({ "name": "sid", "value": "SECRET", "url": format!("{other}/"), "httpOnly": true });
    mux.call(
        "Storage.setCookies",
        json!({ "cookies": [secret] }),
        None,
        wait,
    )
    .await
    .unwrap();

    let mut worker = None;
    for _ in 0..50 {
        let targets = mux
            .call("Target.getTargets", json!({}), None, wait)
            .await
            .unwrap();
        worker = targets["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| {
                t["type"] == "service_worker"
                    && t["url"].as_str().unwrap().contains(ACTIONS_EXTENSION_ID)
            })
            .map(|t| t["targetId"].clone());
        if worker.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let attach = json!({ "targetId": worker.expect("the service worker"), "flatten": true });
    let attached = mux
        .call("Target.attachToTarget", attach, None, wait)
        .await
        .unwrap();
    let session = attached["sessionId"].as_str();
    // The worker's target shows up before its script has run. Until then it has no `chrome`, and
    // an awaited evaluate that throws crashes the worker (`Inspector.targetCrashed`, Chrome 158),
    // so wait for the script with plain evaluates, which don't.
    let loaded = "typeof chrome === 'object' && typeof relay === 'function'";
    let probe = json!({ "expression": loaded, "returnByValue": true });
    let mut ready = false;
    for _ in 0..50 {
        let r = mux.call("Runtime.evaluate", probe.clone(), session, wait);
        ready = r.await.unwrap()["result"]["value"] == true;
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "the service worker's script never ran");
    let scenario = SCENARIO.replace("BASE", &base).replace("OTHER", &other);
    let params = json!({ "expression": scenario, "awaitPromise": true, "returnByValue": true });
    let r = mux
        .call("Runtime.evaluate", params, session, wait)
        .await
        .unwrap();
    let out = &r["result"]["value"];
    assert!(out.is_object(), "the scenario failed: {r}");

    assert_eq!(out["opened"], json!({ "cdp": 1, "opened": true }));
    assert_eq!(
        out["allowed"]["result"]["result"]["value"], "outer",
        "{out:#}"
    );
    assert!(
        !out.to_string().contains("SECRET"),
        "a cookie got out: {out:#}"
    );
    let refused = |key: &str| {
        let message = out[key]["error"]["message"].as_str().unwrap_or_default();
        assert!(!message.is_empty(), "{key} was not refused: {}", out[key]);
        message.to_owned()
    };
    for m in [
        "Network.getAllCookies",
        "Network.getCookies",
        "Storage.getCookies",
    ] {
        for at in ["browser", "tab"] {
            assert!(refused(&format!("{at} {m}")).contains("not available"));
        }
    }
    for key in [
        "Network.enable",
        "Target.createBrowserContext",
        "Target.getTargets",
    ] {
        refused(&format!("browser {key}"));
        refused(&format!("tab {key}"));
    }
    // The page's own requests to another site carry no cookie it can read, and the frame of that
    // site is out of reach.
    assert_ne!(out["fetchOther"]["result"]["result"]["value"], "SECRET");
    assert!(refused("childOther").contains("may not drive localhost"));
    assert!(refused("navigateOther").contains("may not drive localhost"));
    assert_eq!(refused("attachUserTab"), "Not allowed");
    assert_eq!(refused("guessedSession"), "No session with given id");
}
