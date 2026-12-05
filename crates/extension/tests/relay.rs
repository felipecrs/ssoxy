//! The DevTools relay of "ssoxy actions" (actions/relay.js) in a real browser: whatever its
//! client sends, the extension keeps it to its own tabs, on the sites the user allowed, and to the
//! methods actions use. Chrome's `debugger` permission reaches every site's cookies, so the relay
//! is the bound (docs/adr/0022-extension-debugger.md). It needs Chrome and runs only when
//! `SSOXY_REQUIRE_BROWSER` is set (as it is in CI). The browser runs headless on a throwaway
//! profile, and the extension names a native host that doesn't exist, so no host starts: the
//! tests call the relay in the extension's service worker, as the host's messages would.
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_cdp::mux::Mux;
use ssoxy_core::config::BrowserKind;
use ssoxy_extension::{ACTIONS_EXTENSION_ID, HOST_NAME, actions_manifest};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(60);

/// Pages on 127.0.0.1 and b.test (sites the extension may drive) and localhost (one it may not),
/// all served here. Each page shows the cookies it was sent. `/frame` embeds a localhost page and
/// `/frame2` a b.test one, each in a process of its own. `/frameopen` embeds a localhost button
/// that opens an empty window, which has localhost's origin. `/swreg` registers `/sw.js`, a service
/// worker that answers `/swpage` itself.
fn lab() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap_or_default();
                let (mut line, mut cookie, mut origin) =
                    (String::new(), String::new(), String::new());
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    let lower = line.to_ascii_lowercase();
                    if lower.starts_with("cookie:") {
                        cookie = line[7..].trim().to_owned();
                    } else if lower.starts_with("origin:") {
                        origin = line[7..].trim().to_owned();
                    }
                    line.clear();
                }
                let mut kind = "text/html";
                let body = match first.split_whitespace().nth(1) {
                    Some("/frameopen") => format!(
                        "<iframe src='http://localhost:{port}/opener' \
                         style='position:fixed;left:0;top:0;width:400px;height:300px;border:0'>"
                    ),
                    Some("/opener") => "<button onclick='window.open(\"\")' \
                         style='width:100%;height:300px'>open</button>"
                        .to_owned(),
                    Some("/swreg") => "<script>navigator.serviceWorker.register('/sw.js')\
                         .then(() => navigator.serviceWorker.ready)\
                         .then(() => (document.title = 'ready'))</script>"
                        .to_owned(),
                    Some("/sw.js") => {
                        kind = "text/javascript";
                        "self.addEventListener('install', () => self.skipWaiting());\
                         self.addEventListener('activate', (e) => e.waitUntil(clients.claim()));\
                         self.addEventListener('fetch', (e) => e.request.url.endsWith('/swpage') \
                         && e.respondWith(new Response('<main>from sw</main>', \
                         { headers: { 'content-type': 'text/html' } })));"
                            .to_owned()
                    }
                    Some("/frame") => {
                        format!("<main>outer</main><iframe src='http://localhost:{port}/inner'>")
                    }
                    Some("/frame2") => {
                        format!("<main>outer</main><iframe src='http://b.test:{port}/inner'>")
                    }
                    _ => format!("<main>page {cookie}</main>"),
                };
                // Any page may read the answer: only the browser's cookie rules keep a cookie out.
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\n\
                     Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Credentials: true\r\n\
                     Content-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = (&conn).write_all(reply.as_bytes());
            });
        }
    });
    port
}

/// The browser with "ssoxy actions" loaded and a session on its service worker, and the
/// addresses of the allowed site and the other one. `None` when the test should skip.
async fn start() -> Option<(Mux, String, String, String, tempfile::TempDir)> {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return None;
    }
    let exe = cdp::executable(BrowserKind::Chrome).unwrap_or_else(|e| panic!("{e:#}"));
    let home = tempfile::tempdir().unwrap();
    let extension = home.path().join("extension");
    std::fs::create_dir(&extension).unwrap();
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for dir in ["extension", "actions"] {
        for file in std::fs::read_dir(crate_dir.join(dir)).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), extension.join(file.file_name())).unwrap();
        }
    }
    // A host that doesn't exist, so the browser starts none, not even one the user registered.
    let background = std::fs::read_to_string(extension.join("background.js")).unwrap();
    std::fs::write(
        extension.join("background.js"),
        background.replace(HOST_NAME, "io.example.none"),
    )
    .unwrap();
    // The user allowed 127.0.0.1 and b.test in the popup; an unpacked extension gets the host
    // permissions its manifest requires without a prompt.
    let mut manifest: Value = serde_json::from_str(&actions_manifest()).unwrap();
    manifest["host_permissions"] = json!(["http://127.0.0.1/*", "http://b.test/*"]);
    std::fs::write(extension.join("manifest.json"), manifest.to_string()).unwrap();

    let port = lab();
    let (base, other) = (
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
    );
    let flags = [
        "--headless",
        "--enable-unsafe-extension-debugging",
        "--host-resolver-rules=MAP b.test 127.0.0.1",
    ];
    let mux = Mux::launch(&exe, &home.path().join("profile"), &flags).unwrap();
    let loaded = mux
        .call(
            "Extensions.loadUnpacked",
            json!({ "path": extension }),
            None,
            WAIT,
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
        WAIT,
    )
    .await
    .unwrap();

    let mut worker = None;
    for _ in 0..50 {
        let targets = mux
            .call("Target.getTargets", json!({}), None, WAIT)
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
        .call("Target.attachToTarget", attach, None, WAIT)
        .await
        .unwrap();
    let session = attached["sessionId"].as_str().unwrap().to_owned();
    // The worker's target shows up before its script has run. Until then it has no `chrome`, and
    // an awaited evaluate that throws crashes the worker (`Inspector.targetCrashed`, Chrome 158),
    // so wait for the script with plain evaluates, which don't.
    let loaded = "typeof chrome === 'object' && typeof relay === 'function'";
    let probe = json!({ "expression": loaded, "returnByValue": true });
    let mut ready = false;
    for _ in 0..50 {
        let r = mux.call(
            "Runtime.evaluate",
            probe.clone(),
            Some(session.as_str()),
            WAIT,
        );
        ready = r.await.unwrap()["result"]["value"] == true;
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "the service worker's script never ran");
    Some((mux, session, base, other, home))
}

/// Runs `scenario` in the service worker, after `COMMON`, and returns what it returns.
async fn run(mux: &Mux, session: &str, scenario: &str, base: &str, other: &str) -> Value {
    // A scenario that hangs answers, before WAIT, with the commands that never answered.
    let code = format!(
        "(async () => {{ {COMMON}\nreturn Promise.race([(async () => {{ {scenario} }})(), \
         pause(50000).then(() => ({{ hung }}))]); }})()"
    )
    .replace("BASE", base)
    .replace("OTHER", other);
    let params = json!({ "expression": code, "awaitPromise": true, "returnByValue": true });
    let r = mux
        .call("Runtime.evaluate", params, Some(session), WAIT)
        .await
        .unwrap_or_else(|e| panic!("the scenario didn't answer: {e:#}"));
    let out = r["result"]["value"].clone();
    assert!(out.get("hung").is_none(), "the scenario hung: {out}");
    assert!(
        out.is_object() && r.get("exceptionDetails").is_none(),
        "the scenario failed: {r}"
    );
    out
}

/// A client on connection 1 of the relay, as ssoxy-webtools would be through the host.
const COMMON: &str = r#"
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));
  const replies = new Map();
  const events = [];
  const post = (m) => (m.msg?.id != null ? replies.get(m.msg.id)(m.msg) : events.push(m.msg ?? m));
  let n = 0;
  // The commands that took over 20 s to answer, or never did.
  const hung = [];
  const cdp = (method, params = {}, sessionId) => new Promise((ok) => {
    const late = setTimeout(() => hung.push([method, JSON.stringify(params).slice(0, 80)]), 20000);
    replies.set(++n, (reply) => (clearTimeout(late), ok(reply)));
    relay({ cdp: 1, msg: { id: n, method, params, sessionId } }, post);
  });
  const ev = (expression, session) => cdp("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true }, session);
  const value = (r) => r.result?.result?.value;
  const until = async (f) => {
    for (const end = Date.now() + 10000; Date.now() < end; await pause(50)) {
      const v = await f();
      if (v) return v;
    }
    throw new Error(`timed out: ${f}`);
  };
  const child = () => [...events].reverse().find((e) => e.method === "Target.attachedToTarget" && e.params.targetInfo.type === "iframe")?.params.sessionId;
"#;

/// Drives a tab of the allowed site, and tries every way it knows to the other site's cookie.
/// Returns each attempt's reply.
const COOKIES: &str = r#"
  const user = await chrome.tabs.create({ url: "OTHER/user", active: true });
  await pause(500);
  const userTarget = (await chrome.debugger.getTargets()).find((t) => t.tabId === user.id).id;
  relay({ cdp: 1, open: true }, post);
  const out = { opened: events.shift() };
  const { targetId } = (await cdp("Target.createTarget", { url: "BASE/frame", background: true })).result;
  const s = (await cdp("Target.attachToTarget", { targetId, flatten: true })).result.sessionId;
  await until(async () => value(await ev("document.querySelector('main')?.textContent", s)) === "outer" && child());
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
  out.childOther = await ev("document.cookie", child());
  out.navigateOther = await cdp("Page.navigate", { url: "OTHER/x" }, s);
  out.attachUserTab = await cdp("Target.attachToTarget", { targetId: userTarget, flatten: true });
  out.guessedSession = await ev("document.cookie", `tab-${user.id}`);
  out.guessedRequest = await cdp("Fetch.continueRequest", { requestId: "interception-job-1.0" }, s);
  // A click in the localhost frame opens an empty window, which has localhost's origin.
  await cdp("Target.setDiscoverTargets", { discover: true });
  const o = (await cdp("Target.createTarget", { url: "BASE/frameopen", background: true })).result.targetId;
  const os = (await cdp("Target.attachToTarget", { targetId: o, flatten: true })).result.sessionId;
  await until(async () => value(await ev("document.readyState", os)) === "complete" && child());
  await pause(500);
  for (const type of ["mousePressed", "mouseReleased"]) {
    await cdp("Input.dispatchMouseEvent", { type, x: 100, y: 100, button: "left", clickCount: 1 }, os);
  }
  const popup = await until(() => events.find((e) => e.method === "Target.targetCreated" && e.params.targetInfo.openerId === o)?.params.targetInfo.targetId);
  const ps = (await cdp("Target.attachToTarget", { targetId: popup, flatten: true })).result.sessionId;
  out.blankRead = await ev("fetch('OTHER/', { credentials: 'include' }).then((r) => r.text())", ps);
  const raw = { tabId: Number(ps.slice(4)) };
  out.blankOrigin = (await chrome.debugger.sendCommand(raw, "Runtime.evaluate", { expression: "self.origin", returnByValue: true })).result.value;
  out.titled = events.filter((e) => e.params?.targetInfo && "title" in e.params.targetInfo).map((e) => e.method);
  relay({ cdp: 1, close: true }, post);
  return out;
"#;

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_relay_keeps_the_debugger_off_other_sites_cookies() {
    let Some((mux, session, base, other, _home)) = start().await else {
        return;
    };
    let out = run(&mux, &session, COOKIES, &base, &other).await;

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
    // The page's own request to the other site, which answers it: the browser sends that site's
    // cookie only to its own pages. The frame of that site is out of reach.
    let fetched = out["fetchOther"]["result"]["result"]["value"].as_str();
    assert!(
        fetched.is_some_and(|f| f.starts_with("<main>page")),
        "{out:#}"
    );
    assert!(refused("childOther").contains("may not drive localhost"));
    assert!(refused("navigateOther").contains("may not drive localhost"));
    assert_eq!(refused("attachUserTab"), "Not allowed");
    assert_eq!(refused("guessedSession"), "No session with given id");
    assert!(refused("guessedRequest").contains("didn't pass that request on"));
    // The empty window is localhost's, and nothing runs there.
    assert_eq!(out["blankOrigin"], other.as_str(), "{out:#}");
    assert!(refused("blankRead").contains("may not drive about:blank"));
    // Target events give a page's address, never its title.
    assert_eq!(out["titled"], json!([]), "{out:#}");
}

/// A client that floods a page with commands while the page goes to the other site, in MODE:
/// `free`, after letting the tab go (`Fetch.disable`); `frame`, in an allowed cross-site frame;
/// `sw`, to a page the other site's service worker answers without a request; `guess`, with
/// `Fetch.continueRequest` for request ids it guesses instead of commands. A command checked while
/// the page was still on the allowed site must not run on the other one, and only in `free` may
/// the tab get there. Before the fixes, `free` and `frame` landed commands there in the first
/// round, and `sw` landed the tab (docs/adr/0022-extension-debugger.md).
const FLOOD: &str = r#"
  relay({ cdp: 1, open: true }, post);
  const out = { sent: 0, landed: [] };
  const raw = async (targetId, expression) => {
    const tabId = (await chrome.debugger.getTargets()).find((x) => x.id === targetId).tabId;
    return (await chrome.debugger.sendCommand({ tabId }, "Runtime.evaluate", { expression, returnByValue: true })).result.value;
  };
  if (MODE === "sw") {
    // A service worker of the other site's, as from the user's earlier visit there.
    const reg = await chrome.tabs.create({ url: "OTHER/swreg", active: false });
    await until(async () => (await chrome.debugger.getTargets()).find((x) => x.tabId === reg.id)?.title === "ready");
    await chrome.tabs.remove(reg.id);
  }
  for (let round = 0; round < 5; round++) {
    const start = MODE === "frame" ? "BASE/frame2" : "BASE/page";
    events.length = 0;
    const { targetId } = (await cdp("Target.createTarget", { url: start, background: true })).result;
    const s = (await cdp("Target.attachToTarget", { targetId, flatten: true })).result.sessionId;
    await until(async () => value(await ev("document.readyState", s)) === "complete");
    let target = s;
    if (MODE === "frame") {
      target = await until(child);
      await until(async () => value(await ev("location.host", target))?.startsWith("b.test"));
    } else if (MODE === "free") {
      await cdp("Fetch.disable", {}, s);
    }
    const end = Date.now() + 1500;
    const to = MODE === "sw" ? "OTHER/swpage" : "OTHER/echo";
    setTimeout(() => ev(`location.href = '${to}'; 1`, target), 200);
    let job = 0;
    const flood = async () => {
      while (Date.now() < end) {
        out.sent++;
        if (MODE === "guess") {
          await cdp("Fetch.continueRequest", { requestId: `interception-job-${(job++ % 2000) + 1}.0` }, s);
          continue;
        }
        const v = value(await ev("location.host + ' ' + document.body?.innerText", target));
        if (typeof v === "string" && v.startsWith("localhost")) out.landed.push(v);
      }
    };
    await Promise.all(Array.from({ length: 40 }, flood));
    const at = await raw(targetId, "location.host + ' ' + document.body?.innerText");
    if (MODE !== "free" && at?.startsWith("localhost")) out.landed.push(`the tab: ${at}`);
    await cdp("Target.closeTarget", { targetId });
  }
  relay({ cdp: 1, close: true }, post);
  return out;
"#;

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_command_checked_on_an_allowed_page_never_runs_after_it_leaves() {
    let Some((mux, session, base, other, _home)) = start().await else {
        return;
    };
    for mode in ["free", "frame", "sw", "guess"] {
        let scenario = format!("const MODE = {mode:?};\n{FLOOD}");
        eprintln!("{mode}");
        let out = run(&mux, &session, &scenario, &base, &other).await;
        assert!(out["sent"].as_u64().unwrap() > 1000, "{mode}: {out}");
        assert_eq!(
            out["landed"],
            json!([]),
            "{mode}: commands ran on localhost"
        );
    }
}
