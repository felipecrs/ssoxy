//! Actions through the extension (extension/act.js) in a real browser: the guard keeps a run's
//! tabs on its sites, its rules go when the run ends however it ends, and clicks land, refuse
//! what changed, and open new tabs guarded (docs/adr/0022-extension-actions.md). It needs Chrome
//! and runs only when `SSOXY_REQUIRE_BROWSER` is set (as it is in CI). The browser runs headless
//! on a throwaway profile, and the extension names a native host that doesn't exist, so no host
//! starts: the tests call `act` in the extension's service worker, as the host's messages would.
use serde_json::{Value, json};
use ssoxy_cdp as cdp;
use ssoxy_cdp::mux::Mux;
use ssoxy_core::config::BrowserKind;
use ssoxy_extension::{EXTENSION_ID, HOST_NAME};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(90);

/// How long a scenario may take: it makes dozens of browser calls in a row (the read test, about
/// a hundred), and on a macOS runner with a dozen browsers going at once a whole file of these
/// tests took 60 to 84 s to pass, so one scenario at 90 s was a coin flip (#213). Only a hung
/// browser takes this long, and the job's own limit is 30 minutes.
const SCENARIO: Duration = Duration::from_secs(300);

/// How many browsers run at once. Each test starts its own, and a dozen headless Chromes on a
/// hosted macOS runner (three cores) starved each other: `tabs.create` took 2 s, a script in a
/// frame ran out its 10 s (`a_click_lands_in_a_frame_from_another_site`), and a scenario ran out
/// 90 s, all in this file and only there (#213). One browser a core takes the same CPU time in all,
/// with none of them waiting on the others.
static BROWSERS: std::sync::LazyLock<tokio::sync::Semaphore> = std::sync::LazyLock::new(|| {
    tokio::sync::Semaphore::new(std::thread::available_parallelism().map_or(2, |n| n.get()))
});

/// Every request the lab answered, as `host path`.
type Hits = Arc<Mutex<Vec<String>>>;

/// Pages on 127.0.0.1 and b.test (sites the user allowed) and localhost (one they didn't), all
/// served here.
fn lab() -> (u16, Hits) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Hits::default();
    let log = hits.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(conn.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap_or_default();
                let (mut line, mut host) = (String::new(), String::new());
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    if line.to_ascii_lowercase().starts_with("host:") {
                        host = line[5..].trim().split(':').next().unwrap_or("").to_owned();
                    }
                    line.clear();
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_owned();
                log.lock().unwrap().push(format!("{host} {path}"));
                let other = format!("http://localhost:{port}");
                let b = format!("http://b.test:{port}");
                let base = format!("http://127.0.0.1:{port}");
                let mut status = "200 OK";
                let mut kind = "text/html";
                let mut extra = String::new();
                let body = match path.split('?').next().unwrap() {
                    "/away" => {
                        status = "302 Found";
                        extra = format!("Location: {other}/secret?redirect\r\n");
                        String::new()
                    }
                    // Page reads leaving the read's hosts, `?<try>` each: a 302, a script, a meta refresh.
                    "/rd" => {
                        status = "302 Found";
                        let query = path.split_once('?').map_or("", |(_, q)| q);
                        extra = format!("Location: {other}/secret?rd{query}\r\n");
                        String::new()
                    }
                    // A 302 to the address in the query.
                    "/rto" => {
                        status = "302 Found";
                        let query = path.split_once('?').map_or("", |(_, q)| q);
                        extra = format!("Location: {query}\r\n");
                        String::new()
                    }
                    // Answers after the milliseconds in the query.
                    "/hold" => {
                        let ms = path.split_once('?').and_then(|(_, q)| q.parse().ok()).unwrap_or(0);
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                        kind = "image/svg+xml";
                        "<svg xmlns='http://www.w3.org/2000/svg'/>".into()
                    }
                    // Ready at once, but loaded only once its image comes, after the query's ms.
                    "/heavy" => {
                        let query = path.split_once('?').map_or("", |(_, q)| q);
                        format!("<main>page</main><img src='/hold?{query}'>")
                    }
                    // Beacons to its own host every 100 ms while it is open.
                    "/beacons" => "<main>beacons</main><script>setInterval(() => fetch('/beacon'), 100)</script>".into(),
                    // JSON, which says how often its address was asked, and XML: see
                    // `a_redrawn_json_page_is_read_as_sent`.
                    "/json" => {
                        kind = "application/json";
                        let want = format!("{host} {path}");
                        let asked = log.lock().unwrap().iter().filter(|h| **h == want).count();
                        // A refusal, and second answers unlike the one the page shows.
                        match path.split_once('?').map_or("", |(_, q)| q) {
                            "no" => status = "403 Forbidden",
                            "hop" if asked > 1 => {
                                status = "302 Found";
                                extra = "Location: /json?target\r\n".into();
                            }
                            "other" if asked > 1 => kind = "text/html",
                            "fail" if asked > 1 => status = "500 Internal Server Error",
                            _ => {}
                        }
                        format!(r#"{{"text":"<b> & é","asked":{asked}}}"#)
                    }
                    "/xml" => {
                        kind = "application/xml";
                        "<a><b x=\"1\">text</b></a>".into()
                    }
                    // Opens another site's page on load, with no user gesture.
                    "/popup" => format!("<main>page</main><script>window.open('{other}/secret?pop')</script>"),
                    "/rj" => {
                        let query = path.split_once('?').map_or("", |(_, q)| q);
                        format!("<script>location.href = '{other}/secret?rj{query}'</script>")
                    }
                    "/rm" => {
                        let query = path.split_once('?').map_or("", |(_, q)| q);
                        format!("<meta http-equiv=refresh content='0;url={other}/secret?rm{query}'>")
                    }
                    "/jump" => format!("<script>location.href = '{other}/secret?jump'</script>"),
                    "/form" => format!(
                        "<form method=post action='{other}/secret?post'><button id=go>Go</button></form>"
                    ),
                    "/page" => "<main>page</main><button id=b onclick=\"this.textContent='Clicked'\">Add</button>".into(),
                    // Asks another origin for its data with a script (JSONP), and again at once when
                    // the first answer is a refusal, as a page with no token does.
                    "/jsonp" => format!(
                        "<main id=m>page</main><script>let n = 0; (function ask() {{ const name = 'cb' + ++n; \
                         window[name] = (a) => a.again ? ask() : (document.getElementById('m').textContent = a.shown); \
                         const s = document.createElement('script'); s.src = '{b}/api/data.get/1.0/?callback=' + name + '&try=' + n; \
                         document.head.append(s); }})();</script>"
                    ),
                    "/api/data.get/1.0/" => {
                        kind = "text/javascript";
                        // Late enough that the recorder is armed, as a real answer is.
                        std::thread::sleep(std::time::Duration::from_millis(700));
                        match path.ends_with("&try=1") {
                            true => "cb1({again:true})".into(),
                            false => "cb2({shown:'priced', list:[1,2]})".into(),
                        }
                    }
                    // Components: what one shows, its light children, a hidden one. The script writes
                    // its strings in two halves, so its source holds none of them.
                    "/shadow" => "<main><x-price><b slot=unit>un</b><i>loose</i><em slot=tab>shut</em></x-price>\
                        <div style=display:none><x-modal></x-modal><x-gone style=display:contents></x-gone></div>\
                        <x-wrap style=display:contents></x-wrap><x-date>May 1</x-date><noscript><b>bare</b></noscript></main>\
                        <script>const shadow = (tag, html) => \
                        document.querySelector(tag).attachShadow({mode:'open'}).innerHTML = html;\
                        shadow('x-price', '<style>.d{display:none}</style><span>11' + '49</span>\
                        <span class=d>ine' + 'rt</span><slot name=unit>unu' + 'sed</slot>\
                        <slot name=none>fall' + 'back</slot><div class=d><slot name=tab></slot></div>');\
                        shadow('x-modal', '<p>pass' + 'word</p>'); shadow('x-wrap', '<p>wrap' + 'ped</p>');\
                        shadow('x-gone', '<p>van' + 'ished</p>'); shadow('x-date', 'long' + ' ago');</script>"
                        .into(),
                    "/covered" => "<button id=b>Add</button><div style='position:fixed;inset:0' id=cover></div>".into(),
                    // What a click at the centre of an icon link hits is an SVG element.
                    "/icon" => format!(
                        "<a id=b href='{base}/page?icon' aria-label=Add><svg width=60 height=60><rect width=60 height=60 /></svg></a>"
                    ),
                    // A page that scrolls smoothly, as Bootstrap's do, with its button far below.
                    "/smooth" => "<style>html { scroll-behavior: smooth }</style><div style='height:4000px'></div>\
                        <button id=b onclick=\"this.textContent='Clicked'\">Add</button><div style='height:4000px'></div>"
                        .into(),
                    // A page whose server answers after the milliseconds in the query.
                    "/late" => {
                        let ms = path.split_once('?').and_then(|(_, q)| q.parse().ok()).unwrap_or(0);
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                        "<main>late</main>".into()
                    }
                    // Its content is there at once, and its `load` only 20 s later.
                    "/slowload" => "<main id=in>there</main><img src='/late?20000'>".into(),
                    "/opener" => format!(
                        "<button id=open onclick=\"window.open('{base}/page?new')\">Open</button>\
                         <button id=later onclick=\"const w = window.open(''); setTimeout(() => w.location.href = '{base}/page?later', 100)\">Later</button>\
                         <a id=link target=_blank href='{base}/page?link'>Link</a>\
                         <svg width=100 height=30><a id=svg target=_blank href='?svg'><text y=20>Chart</text></a></svg>\
                         <svg width=100 height=30><a id=nowhere target=_blank><text y=20>Nowhere</text></a></svg><base href='{base}/page'>\
                         <button id=out onclick=\"window.open('{other}/secret?open')\">Out</button>"
                    ),
                    // Its own listener stops the click before the hook sees it.
                    // `?rel=` sets the link's `rel`, `&to=base` keeps it on the action's site.
                    "/sneaky" => {
                        let query = path.split_once('?').map_or("", |(_, q)| q);
                        let rel = query.split('&').find_map(|p| p.strip_prefix("rel=")).unwrap_or("");
                        let to = if query.contains("to=base") { &base } else { &other };
                        format!(
                            "<script>addEventListener('click', (e) => e.stopPropagation(), true)</script>                             <a id=link target=_blank rel='{rel}' href='{to}/secret?sneak'>Link</a>"
                        )
                    }
                    "/leave" => format!("<a id=away href='{other}/secret?away'>Away</a>"),
                    "/hang" => "<button id=hang onclick=\"window.open('')\">Hang</button>".into(),
                    "/userjump" => format!(
                        "<script>setTimeout(() => location.href = '{other}/secret?user', 1500)</script>"
                    ),
                    // The other site's worker passes navigations on with its own fetch, and POSTs
                    // when its page asks, as a background sync would.
                    "/swgo" => "<script>navigator.serviceWorker.register('/sw.js').then(() => navigator.serviceWorker.ready)\
                                .then((g) => g.active.postMessage(location.search.slice(3)))</script>".into(),
                    "/sw.js" => {
                        kind = "text/javascript";
                        "self.addEventListener('install', () => self.skipWaiting());\
                         self.addEventListener('activate', (e) => e.waitUntil(clients.claim()));\
                         self.addEventListener('fetch', (e) => e.request.mode === 'navigate' && e.respondWith(fetch(e.request)));\
                         self.addEventListener('message', (e) => e.waitUntil(fetch('/secret?' + e.data, { method: 'POST', body: 'x' })));"
                            .into()
                    }
                    // Whether the other site's `/secret?<query>` was reached yet.
                    "/seen" => {
                        let query = path.split_once('?').map_or("", |(_, q)| q);
                        let want = format!("localhost /secret?{query}");
                        (if log.lock().unwrap().contains(&want) { "yes" } else { "no" }).into()
                    }
                    "/frameout" => format!("<iframe id=f src='{other}/inner'></iframe>"),
                    "/frame" => format!("<main>outer</main><iframe id=f src='{b}/inner' style='width:300px;height:200px'></iframe>"),
                    "/inner" => "<button id=c onclick=\"this.textContent='Placed'\">Place</button>".into(),
                    // Writes down what it can see into `#log`; `#done` shows once five 100 ms
                    // timers have fired. See `what_a_page_sees_of_a_read_and_a_click`.
                    "/see" => r#"<pre id="log"></pre><button id="b">Add</button><div style="height:9000px"></div><script>
const seen = { webdriver: navigator.webdriver, visibility: document.visibilityState, focus: document.hasFocus(), gaps: [], frames: 0, scrolls: 0, moves: 0, events: [] };
const show = () => { document.getElementById('log').textContent = JSON.stringify(seen) };
addEventListener('scroll', () => { seen.scrolls++; show() });
for (const t of ['pointermove', 'mousemove', 'pointerover']) addEventListener(t, () => { seen.moves++; show() });
for (const type of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) document.getElementById('b').addEventListener(type, (e) => {
  if (type === 'click') queueMicrotask(() => { seen.after = document.getAnimations().length; show() });
  seen.events.push({ type, rings: document.getAnimations().length, style: e.currentTarget.getAttribute('style'), trusted: e.isTrusted, active: navigator.userActivation.isActive, used: navigator.userActivation.hasBeenActive,
    at: Math.round(e.timeStamp), nativeOpen: String(window.open).includes('[native code]'),
    ssoxy: Object.getOwnPropertyNames(window).filter((n) => /ssoxy/i.test(n)).length,
    hooks: Object.getOwnPropertyNames(window).filter((n) => /^_[0-9a-f]{32}$/.test(n)).length });
  show();
});
requestAnimationFrame(function frame() { seen.frames++; requestAnimationFrame(frame) });
let last = performance.now();
(function tick() { setTimeout(() => {
  const now = performance.now(); seen.gaps.push(Math.round(now - last)); last = now; show();
  if (seen.gaps.length < 5) tick(); else document.body.append(Object.assign(document.createElement('i'), { id: 'done' }));
}, 100) })();
show();
</script>"#.into(),
                    _ => "<main>other</main>".into(),
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nConnection: close\r\n{extra}\
                     Content-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = (&conn).write_all(reply.as_bytes());
            });
        }
    });
    (port, hits)
}

struct Lab {
    mux: Mux,
    session: String,
    port: u16,
    hits: Hits,
    _home: tempfile::TempDir,
    // Last, so the browser is gone before the next test's starts.
    _slot: tokio::sync::SemaphorePermit<'static>,
}

/// The browser with the extension loaded and a session on its service worker, with no welcome
/// page open. `None` when the test should skip.
async fn start() -> Option<Lab> {
    launch(false, &[]).await
}

/// `start`, but with the welcome page that loading the extension (an install) opens.
async fn start_with_welcome() -> Option<Lab> {
    launch(true, &[]).await
}

async fn launch(keep_welcome: bool, more_flags: &[&str]) -> Option<Lab> {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return None;
    }
    let exe = cdp::executable(BrowserKind::Chrome).unwrap_or_else(|e| panic!("{e:#}"));
    let slot = BROWSERS.acquire().await.unwrap();
    let home = tempfile::tempdir().unwrap();
    let extension = home.path().join("extension");
    std::fs::create_dir(&extension).unwrap();
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in std::fs::read_dir(crate_dir.join("extension")).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), extension.join(file.file_name())).unwrap();
    }
    // A host that doesn't exist, so the browser starts none, not even one the user registered.
    let background = std::fs::read_to_string(extension.join("background.js")).unwrap();
    let background = background.replace(HOST_NAME, "io.example.none");
    std::fs::write(extension.join("background.js"), background).unwrap();
    // The user allowed 127.0.0.1 and b.test in the popup; an unpacked extension gets the host
    // permissions its manifest requires without a prompt.
    let manifest = std::fs::read_to_string(extension.join("manifest.json")).unwrap();
    let mut manifest: Value = serde_json::from_str(&manifest).unwrap();
    manifest["host_permissions"] = json!(["http://127.0.0.1/*", "http://b.test/*"]);
    std::fs::write(extension.join("manifest.json"), manifest.to_string()).unwrap();

    let (port, hits) = lab();
    let flags = [
        "--headless",
        // A run's tab is in the background, and Chrome lowers such a tab's renderer to best
        // effort, which on macOS is App Nap's suppression (Chromium: `ComputeAppliedPriority`,
        // `Process::SetPriority` in process_mac.cc). On a loaded macOS runner a script in such a
        // tab, with the same frame answering before and after, ran out its 10 s (#319).
        "--disable-renderer-backgrounding",
        "--enable-unsafe-extension-debugging",
        "--host-resolver-rules=MAP b.test 127.0.0.1, MAP *.b.test 127.0.0.1",
    ];
    let flags = [&flags[..], more_flags].concat();
    let mux = Mux::launch(&exe, &home.path().join("profile"), &flags).unwrap();
    let params = json!({ "path": extension });
    let loaded = mux
        .call("Extensions.loadUnpacked", params, None, WAIT)
        .await;
    assert_eq!(loaded.unwrap()["id"], EXTENSION_ID, "the key fixes the ID");

    let mut worker = None;
    for _ in 0..50 {
        let targets = mux.call("Target.getTargets", json!({}), None, WAIT);
        worker = targets.await.unwrap()["targetInfos"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| {
                t["type"] == "service_worker" && t["url"].as_str().unwrap().contains(EXTENSION_ID)
            })
            .map(|t| t["targetId"].clone());
        if worker.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let attach = json!({ "targetId": worker.expect("the service worker"), "flatten": true });
    let attached = mux.call("Target.attachToTarget", attach, None, WAIT);
    let session = attached.await.unwrap()["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    // The worker's target shows up before its script has run. Until then it has no `chrome`, and
    // an awaited evaluate that throws crashes the worker (`Inspector.targetCrashed`, Chrome 158),
    // so wait for the script with plain evaluates, which don't.
    let probe = json!({ "expression": "typeof act === 'function'", "returnByValue": true });
    let mut ready = false;
    for _ in 0..50 {
        let r = mux.call("Runtime.evaluate", probe.clone(), Some(&session), WAIT);
        ready = r.await.unwrap()["result"]["value"] == true;
        if ready {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(ready, "the service worker's script never ran");
    if !keep_welcome {
        // Only the welcome test wants that page. In the others it sits in the window as the tab
        // the user is looking at, and asks the worker for its status every few seconds, while
        // reads are timed.
        let close = r#"(async () => {
            const welcomes = async () => (await chrome.tabs.query({})).filter((t) => (t.url || t.pendingUrl || "").endsWith("/welcome.html"));
            for (const end = Date.now() + 5000; Date.now() < end; await new Promise((r) => setTimeout(r, 100))) {
                const tabs = await welcomes();
                if (tabs.length) return !(await chrome.tabs.remove(tabs.map((t) => t.id)));
            }
            return false;
        })()"#;
        let params = json!({ "expression": close, "awaitPromise": true, "returnByValue": true });
        // Whether it opened is the welcome test's to say.
        let _ = mux
            .call("Runtime.evaluate", params, Some(&session), WAIT)
            .await;
    }
    Some(Lab {
        mux,
        session,
        port,
        hits,
        _home: home,
        _slot: slot,
    })
}

impl Lab {
    /// Runs `scenario` in the service worker, after `COMMON`, and returns what it returns.
    async fn run(&self, scenario: &str) -> Value {
        let code = format!("(async () => {{ {COMMON}\n{scenario} }})()")
            .replace("BASE", &format!("http://127.0.0.1:{}", self.port))
            .replace("BTEST", &format!("http://b.test:{}", self.port))
            .replace("OTHER", &format!("http://localhost:{}", self.port))
            .replace("PORT", &self.port.to_string());
        let params = json!({ "expression": code, "awaitPromise": true, "returnByValue": true });
        let began = std::time::Instant::now();
        let r = self
            .mux
            .call("Runtime.evaluate", params, Some(&self.session), SCENARIO)
            .await
            .unwrap_or_else(|e| panic!("the scenario didn't answer: {e:#}"));
        eprintln!("the scenario took {} ms", began.elapsed().as_millis());
        let out = r["result"]["value"].clone();
        assert!(
            out.is_object() && r.get("exceptionDetails").is_none(),
            "the scenario failed: {r}"
        );
        out
    }

    /// The requests that reached the other site's `/secret`.
    fn leaks(&self) -> Vec<String> {
        let hits = self.hits.lock().unwrap();
        hits.iter()
            .filter(|h| h.starts_with("localhost /secret"))
            .cloned()
            .collect()
    }
}

const COMMON: &str = r#"
  const pause = (ms) => new Promise((r) => setTimeout(r, ms));
  const rules = async () => (await chrome.declarativeNetRequest.getSessionRules()).map((r) => r.id).sort((a, b) => a - b);
  const exists = (tab) => chrome.tabs.get(tab).then(() => true, () => false);
  const html = (p) => p.page?.html ?? "";
  // Waits for `f()` to be true, up to a minute (it returns the moment it is, and a runner with a
  // dozen browsers on it can hold a page's load back for longer than ten seconds), and says whether it was.
  const until = async (f) => {
    for (const end = Date.now() + 60000; ; await pause(100)) {
      if (await f()) return true;
      if (Date.now() >= end) return false;
    }
  };
  // The read of a tab that was sent off the run's sites, once the guard has stopped it: that comes
  // after the page's own script or form ran, and a fixed wait for it failed on a slow runner (a
  // form still on the page a second after its click, #213). A read doesn't change the tab.
  const stopped = async (run, tab) => {
    let got;
    await until(async () => (got = await act({ op: "read", run, tab, challenge: "" })).page?.blocked);
    return got.page ?? got;
  };
"#;

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_run_stays_on_its_sites_and_its_rules_end_with_it() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const out = {};
  const { run, tab } = await act({ op: "open", scope: ["127.0.0.1"] });
  const at = (url) => act({ op: "goto", run, tab, url, challenge: "" });
  out.open = await rules();
  out.tabless = (await chrome.declarativeNetRequest.getSessionRules()).find((r) => r.id === 1)?.condition;
  out.page = html(await at("BASE/page")).includes("<main>page</main>");
  out.redirect = (await at("BASE/away")).page;
  await at("BASE/jump");
  out.jump = await stopped(run, tab);
  await at("BASE/form");
  await act({ op: "click", run, tab, target: { origins: ["BASE"], css: "#go", text: null }, text: "Go", leaves: false });
  out.post = await stopped(run, tab);
  out.notAllowed = await at("OTHER/page");
  out.offScope = await at("BTEST/page");
  out.afterErrors = await rules();
  out.close = await act({ op: "close", run });
  out.closed = { rules: await rules(), tab: await exists(tab) };
  out.gone = await act({ op: "read", run, tab, challenge: "" });

  // Idle: the client went away without closing.
  const idle = await act({ op: "open", scope: ["127.0.0.1"], idle_ms: 500 });
  await until(async () => !(await exists(idle.tab)) && (await rules()).length === 0);
  out.idle = { rules: await rules(), tab: await exists(idle.tab), goto: await act({ op: "goto", ...idle, url: "BASE/page" }) };

  // The user closed the run's tab.
  const user = await act({ op: "open", scope: ["127.0.0.1"] });
  await chrome.tabs.remove(user.tab);
  await until(async () => (await rules()).length === 0);
  out.userClosed = await rules();

  // The host disconnected.
  const host = await act({ op: "open", scope: ["127.0.0.1"] });
  await endAll();
  out.hostGone = { rules: await rules(), tab: await exists(host.tab) };

  // Handed to the user.
  const kept = await act({ op: "open", scope: ["127.0.0.1"] });
  await act({ op: "goto", ...kept, url: "BASE/page" });
  await act({ op: "close", run: kept.run, keep: kept.tab });
  out.kept = { rules: await rules(), tab: await exists(kept.tab), grouped: (await chrome.tabs.get(kept.tab)).groupId };
  await chrome.tabs.remove(kept.tab);

  // A new service worker cleans up after one that stopped mid-run: only the run's tabs close.
  const mine = await chrome.tabs.create({ url: "BASE/page", active: false });
  const left = await act({ op: "open", scope: ["127.0.0.1"] });
  await closeListed();
  await until(async () => !(await exists(left.tab)) && (await rules()).length === 0);
  out.restart = { rules: await rules(), run: await exists(left.tab), user: await exists(mine.id), listed: await listed() };
  // After an update at a browser start the list may be stale: then only a tab still in an ssoxy
  // group closes, and a user's tab with a listed id stays.
  await chrome.storage.local.set({ [`unsure:${mine.id}`]: true });
  await closeListed(await listed(UNSURE), true);
  out.stale = { tab: await exists(mine.id), listed: await listed(UNSURE) };
  // Within the browser session, a listed tab closes even out of any group (a read's).
  const loose = await chrome.tabs.create({ url: "BASE/page", active: false });
  await track(loose.id);
  await closeListed();
  out.loose = await exists(loose.id);
  // After a browser restart, alarms come back but tab ids start over: an old `keep:` alarm leaves
  // the tab that has its id now alone.
  await chrome.alarms.create(`keep:${mine.id}`, { when: Date.now() + 100 });
  await pause(1500);
  out.oldAlarm = await exists(mine.id);
  await chrome.tabs.remove(mine.id);
  return out;
"##,
        )
        .await;
    let blocked = json!({ "blocked": true, "url": null, "html": "", "challenges": [] });
    assert_eq!(out["open"].as_array().unwrap().len(), 2, "{out:#}");
    assert_eq!(out["open"][0], 1, "{out:#}");
    assert_eq!(
        out["tabless"]["requestMethods"],
        json!(["post", "put", "patch", "delete"])
    );
    assert_eq!(out["tabless"]["initiatorDomains"], json!(["127.0.0.1"]));
    assert_eq!(
        out["tabless"]["excludedRequestDomains"],
        json!(["127.0.0.1"])
    );
    assert_eq!(out["page"], true, "{out:#}");
    assert_eq!(out["redirect"], blocked, "{out:#}");
    assert_eq!(out["jump"], blocked, "{out:#}");
    assert_eq!(out["post"], blocked, "{out:#}");
    assert!(
        out["notAllowed"]["error"]
            .as_str()
            .unwrap()
            .contains("not allowed"),
        "{out:#}"
    );
    assert!(
        out["offScope"]["error"]
            .as_str()
            .unwrap()
            .contains("not one of the action's sites"),
        "{out:#}"
    );
    assert_eq!(out["notAllowed"]["code"], "site_not_allowed", "{out:#}");
    assert_eq!(out["offScope"]["code"], "out_of_scope", "{out:#}");
    assert_eq!(out["afterErrors"], out["open"], "errors leave the run open");
    assert_eq!(out["close"], json!({}));
    assert_eq!(out["closed"], json!({ "rules": [], "tab": false }));
    assert_eq!(out["gone"]["error"], "the action's tab is gone");
    assert_eq!(out["gone"]["code"], "tab_gone");
    assert_eq!(out["idle"]["rules"], json!([]));
    assert_eq!(out["idle"]["tab"], false);
    assert_eq!(out["idle"]["goto"]["error"], "the action's tab is gone");
    assert_eq!(out["idle"]["goto"]["code"], "tab_gone");
    assert_eq!(out["userClosed"], json!([]));
    assert_eq!(out["hostGone"], json!({ "rules": [], "tab": false }));
    assert_eq!(
        out["kept"],
        json!({ "rules": [], "tab": true, "grouped": -1 })
    );
    assert_eq!(
        out["restart"],
        json!({ "rules": [], "run": false, "user": true, "listed": [] })
    );
    assert_eq!(out["oldAlarm"], true, "an old alarm closed the user's tab");
    assert_eq!(
        out["stale"],
        json!({ "tab": true, "listed": [] }),
        "a stale list closed the user's tab"
    );
    assert_eq!(out["loose"], false, "a listed tab out of the group stayed");
    assert_eq!(
        lab.leaks(),
        Vec::<String>::new(),
        "a load left the run's sites"
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn clicks_land_refuse_what_changed_and_open_tabs_guarded() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const out = {};
  const { run, tab } = await act({ op: "open", scope: ["127.0.0.1"] });
  const at = (url) => act({ op: "goto", run, tab, url, challenge: "" });
  const target = (css) => ({ origins: ["BASE"], css, text: null });
  const click = (css, text, t = tab, leaves = false) => act({ op: "click", run, tab: t, target: target(css), text, leaves });
  await at("BASE/page");
  out.aim = await act({ op: "aim", run, tab, target: target("#b") });
  out.changed = await click("#b", "Remove");
  out.click = await click("#b", "Add");
  // The hook is gone: the page has its own `window.open` back.
  const own = () => String(window.open).includes("[native code]") && !Object.keys(window).some((k) => /^_[0-9a-f]{32}$/.test(k));
  out.unhooked = (await chrome.scripting.executeScript({ target: { tabId: tab }, world: "MAIN", func: own }))[0].result;
  out.clicked = html(await act({ op: "read", run, tab, challenge: "" })).includes("Clicked");
  out.count = await act({ op: "aim", run, tab, target: target("main, button") });
  out.origin = await act({ op: "aim", run, tab, target: { ...target("#b"), origins: ["https://example.com"] } });
  await at("BASE/covered");
  out.covered = await click("#b", "Add");
  // A hand-off that doesn't click leaves the tab guarded.
  out.coveredLeaves = await click("#b", "Add", tab, true);
  out.coveredGuarded = (await rules()).includes(tab + 1000);
  await at("BASE/jump");
  out.afterRefused = await stopped(run, tab);
  // The user's own tab moves to another site while a click waits: it isn't blocked.
  await at("BASE/hang");
  const user = await chrome.tabs.create({ url: "BASE/userjump", active: false });
  const hanging = click("#hang", "Hang");
  // A tab the user adds to the group from the tab strip during the click is theirs: it stays.
  await pause(500);
  const g = (await chrome.tabs.get(tab)).groupId;
  // Between two of the group's tabs, so it is in the group as it opens.
  const other = await chrome.tabs.create({ url: "BASE/page", active: false });
  await chrome.tabs.group({ groupId: g, tabIds: other.id });
  const added = await chrome.tabs.create({ url: "BASE/page", index: (await chrome.tabs.get(other.id)).index, active: false });
  out.addedGrouped = (await chrome.tabs.get(added.id)).groupId === g;
  out.hang = await hanging;
  out.added = await exists(added.id);
  await chrome.tabs.remove([added.id, other.id]);
  // Its jump came 1.5 s after it loaded, while the click waited 5 s for an address.
  await pause(500);
  await chrome.tabs.remove(user.id);
  await at("BASE/opener");
  for (const [id, text] of [["open", "Open"], ["later", "Later"], ["link", "Link"], ["svg", "Chart Chart"]]) {
    const c = await click(`#${id}`, text);
    if (!c.opened) {
      out[id] = c;
      continue;
    }
    const page = (await act({ op: "read", run, tab: c.opened, challenge: "" })).page;
    out[id] = { url: page?.url ?? c, guarded: (await rules()).includes(c.opened + 1000), group: (await chrome.tabs.get(c.opened)).groupId !== -1 };
  }
  out.nowhere = await click("#nowhere", "Nowhere Nowhere");
  out.out = await click("#out", "Out");
  const tabs = (await chrome.tabs.query({})).length;
  await at("BASE/sneaky");
  const before = (await chrome.tabs.query({})).length;
  out.sneaky = await click("#link", "Link");
  out.sneakyRules = (await rules()).filter((id) => id > 1 && id < 1000);
  await pause(500);
  out.sneakyTabs = (await chrome.tabs.query({})).length - before;
  await at("BASE/opener");
  // A hand-off that opens a tab hands that tab over; the clicking tab stays the run's.
  const where = async (t) => ({ guarded: (await rules()).includes(t + 1000), grouped: (await chrome.tabs.get(t)).groupId !== -1 });
  out.left = await click("#out", "Out", tab, true);
  out.leftTabs = { clicking: await where(tab), opened: await where(out.left.opened) };
  // A hand-off that moves the clicking tab hands it over: the run no longer drives it.
  await at("BASE/leave");
  out.away = await click("#away", "Away", tab, true);
  out.awayTab = await where(tab);
  out.afterHandOff = await click("#open", "Open");
  out.newTabs = (await chrome.tabs.query({})).length - tabs;
  await act({ op: "close", run });
  out.closed = await rules();

  // A run whose last tab goes to the user ends then, with its rules.
  const last = await act({ op: "open", scope: ["127.0.0.1"] });
  await act({ op: "goto", ...last, url: "BASE/leave", challenge: "" });
  await act({ op: "click", ...last, target: target("#away"), text: "Away", leaves: true });
  out.lastHanded = { rules: await rules(), tab: await exists(last.tab), close: await act({ op: "close", run: last.run }) };
  await chrome.tabs.remove(last.tab);
  return out;
"##,
        )
        .await;
    let base = format!("http://127.0.0.1:{}", lab.port);
    assert_eq!(out["aim"]["text"], "Add", "{out:#}");
    assert_eq!(out["changed"], json!({ "why": "changed", "text": "Add" }));
    assert_eq!(out["click"], json!({ "opened": null }), "{out:#}");
    assert_eq!(out["clicked"], true, "{out:#}");
    assert_eq!(out["unhooked"], true, "{out:#}");
    assert_eq!(out["count"], json!({ "why": "count", "n": 2 }), "{out:#}");
    assert_eq!(out["origin"]["why"], "origin", "{out:#}");
    assert_eq!(
        out["covered"],
        json!({ "why": "covered", "by": "div#cover" })
    );
    assert_eq!(out["coveredLeaves"], out["covered"]);
    assert_eq!(out["coveredGuarded"], true, "{out:#}");
    assert_eq!(out["afterRefused"]["blocked"], true, "{out:#}");
    assert_eq!(out["hang"], json!({ "opened": null }), "{out:#}");
    assert_eq!(out["addedGrouped"], true, "{out:#}");
    assert_eq!(out["added"], true, "{out:#}");
    assert_eq!(out["nowhere"], json!({ "opened": null }), "{out:#}");
    for (id, query) in [
        ("open", "new"),
        ("later", "later"),
        ("link", "link"),
        ("svg", "svg"),
    ] {
        assert_eq!(
            out[id],
            json!({ "url": format!("{base}/page?{query}"), "guarded": true, "group": true }),
            "{id}: {out:#}"
        );
    }
    assert_eq!(
        out["out"],
        json!({ "opened": null, "blocked": true, "url": format!("http://localhost:{}/secret?open", lab.port) })
    );
    assert_eq!(
        out["sneaky"]["error"], "the page opened a tab ssoxy could not guard, so ssoxy closed it",
        "{out:#}"
    );
    assert_eq!(out["sneakyRules"], json!([]), "the click's rule stayed");
    assert_eq!(out["sneakyTabs"], 0, "{out:#}");
    assert_eq!(
        out["leftTabs"],
        json!({ "clicking": { "guarded": true, "grouped": true }, "opened": { "guarded": false, "grouped": false } }),
        "{out:#}"
    );
    assert_eq!(out["away"], json!({ "opened": null }), "{out:#}");
    assert_eq!(
        out["awayTab"],
        json!({ "guarded": false, "grouped": false }),
        "{out:#}"
    );
    assert_eq!(
        out["lastHanded"],
        json!({ "rules": [], "tab": true, "close": {} }),
        "{out:#}"
    );
    assert_eq!(
        out["afterHandOff"]["error"],
        "ssoxy handed this tab to the user, so it no longer drives it"
    );
    assert_eq!(out["newTabs"], 1, "{out:#}");
    assert_eq!(out["closed"], json!([]));
    assert_eq!(
        lab.leaks(),
        [
            "localhost /secret?user",
            "localhost /secret?open",
            "localhost /secret?away",
            "localhost /secret?away"
        ],
        "only the user's tab and the hand-off reached the other site"
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_click_lands_in_a_frame_from_another_site() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const out = {};
  // How long each step took, so that a step that runs out says how long the others took.
  const ms = (out.ms = []);
  const step = async (a) => {
    const t = Date.now();
    const r = await act(a);
    ms.push(`${a.op} ${Date.now() - t}`);
    return r;
  };
  const { run, tab } = await step({ op: "open", scope: ["127.0.0.1", "b.test"] });
  await step({ op: "goto", run, tab, url: "BASE/frame", challenge: "" });
  const { frame } = await step({ op: "frame", run, tab, css: "#f" });
  out.frame = typeof frame;
  out.notFrame = await step({ op: "frame", run, tab, css: "main" });
  const read = await step({ op: "read", run, tab, frame, challenge: "" });
  out.read = [read.page.url, read.page.html.includes("Place"), read.page.top.html.includes("outer")];
  const target = { origins: ["BASE", "BTEST"], css: "#c", text: null };
  const at = { run, tab, frame, frame_css: "#f", target };
  out.aim = await step({ op: "aim", ...at });
  out.click = await step({ op: "click", ...at, text: "Place", leaves: false });
  out.placed = (await step({ op: "read", run, tab, frame, challenge: "" })).page.html.includes("Placed");
  await step({ op: "goto", run, tab, url: "BASE/frameout", challenge: "" });
  out.notAllowed = await step({ op: "frame", run, tab, css: "#f" });
  await step({ op: "close", run });
  return out;
"##,
        )
        .await;
    assert_eq!(out["frame"], "number", "{out:#}");
    assert_eq!(out["notFrame"]["error"], "`main` is not a frame", "{out:#}");
    assert_eq!(
        out["read"],
        json!([format!("http://b.test:{}/inner", lab.port), true, true]),
        "{out:#}"
    );
    assert_eq!(out["aim"]["text"], "Place", "{out:#}");
    assert_eq!(out["click"], json!({ "opened": null }), "{out:#}");
    assert_eq!(out["placed"], true, "{out:#}");
    assert!(
        out["notAllowed"]["error"]
            .as_str()
            .unwrap()
            .contains("a site the user didn't allow"),
        "{out:#}"
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_worker_passes_no_form_on_but_its_own_posts_go() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const out = {};
  // The user browsed the other site before: its worker is installed.
  const seen = (m) => until(async () => (await (await fetch(`BASE/seen?${m}`)).text()) === "yes");
  const warm = await chrome.tabs.create({ url: "OTHER/swgo?m=warm", active: false });
  out.warm = await seen("warm");
  await chrome.tabs.remove(warm.id);
  const { run, tab } = await act({ op: "open", scope: ["127.0.0.1"] });
  await act({ op: "goto", run, tab, url: "BASE/form", challenge: "" });
  await act({ op: "click", run, tab, target: { origins: ["BASE"], css: "#go", text: null }, text: "Go", leaves: false });
  out.post = (await stopped(run, tab)).blocked ?? false;
  // The user's own tab on that site, while the run is open: its worker's POST goes through.
  const user = await chrome.tabs.create({ url: "OTHER/swgo?m=user", active: false });
  out.user = await seen("user");
  await chrome.tabs.remove(user.id);
  await act({ op: "close", run });
  return out;
"##,
        )
        .await;
    // Each worker's own POST was seen to arrive: the waits above end when it does, or give up.
    assert_eq!(out["warm"], true, "{out:#}");
    assert_eq!(out["user"], true, "{out:#}");
    assert_eq!(out["post"], true, "{out:#}");
    assert_eq!(
        lab.leaks(),
        ["localhost /secret?warm", "localhost /secret?user"],
        "{out:#}"
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_tab_the_page_opens_itself_closes_with_noopener_too() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const out = {};
  const { run, tab } = await act({ op: "open", scope: ["127.0.0.1"] });
  const g = (await chrome.tabs.get(tab)).groupId;
  for (const rel of ["none", "noopener", "noreferrer"]) for (const to of ["other", "base"]) {
    await act({ op: "goto", run, tab, url: `BASE/sneaky?rel=${rel}&to=${to}`, challenge: "" });
    const before = (await chrome.tabs.query({})).length;
    const seen = [];
    const l = (t) => seen.push({ opener: t.openerTabId != null, inGroup: t.groupId === g });
    chrome.tabs.onCreated.addListener(l);
    const click = await act({ op: "click", run, tab, target: { origins: ["BASE"], css: "#link", text: null }, text: "Link", leaves: false });
    chrome.tabs.onCreated.removeListener(l);
    await pause(300);
    out[`${rel}-${to}`] = { seen, error: click.error, left: (await chrome.tabs.query({})).length - before };
  }
  await act({ op: "close", run });
  return out;
"##,
        )
        .await;
    for rel in ["none", "noopener", "noreferrer"] {
        for to in ["other", "base"] {
            assert_eq!(
                out[format!("{rel}-{to}")],
                json!({
                    "seen": [{ "opener": true, "inGroup": true }],
                    "error": "the page opened a tab ssoxy could not guard, so ssoxy closed it",
                    "left": 0,
                }),
                "{rel}-{to}: {out:#}"
            );
        }
    }
    assert_eq!(lab.leaks(), Vec::<String>::new());
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_page_read_never_reaches_a_host_outside_its_scope() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const out = { pages: {}, left: [] };
  const ok = (r) => [r.page?.html?.includes("<main>page</main>") ?? r, r.page?.escaped ?? false];
  for (const way of ["rd", "rj", "rm"]) {
    for (let i = 0; i < 10; i++) {
      const r = await readPage(`BASE/${way}?${i}`, { scope: ["127.0.0.1"] });
      out.pages[`${way}${i}`] = r.page?.escaped ?? r;
    }
  }
  // A hop to a subdomain of a scope host the scope doesn't list is blocked too.
  // As large as the catalog's scope, with a host too long for a rule's expression.
  const big = ["127.0.0.1", "b.test", `${"x".repeat(112)}.example`];
  for (let i = 0; i < 12; i++) big.push(i % 2 ? `*.shop${i}.example.com.br` : `www.shop${i}.example.com.br`);
  out.sub = [];
  for (let i = 0; i < 10; i++) {
    const r = await readPage(`BASE/rto?http://sub.b.test:${PORT}/secret?sub${i}`, { scope: big });
    out.sub.push(r.page?.escaped ?? r);
  }
  // A hop to a host in the scope that the user didn't allow in the extension goes out (it is in
  // scope), but its address is hidden, so the tab closes as soon as it starts loading there.
  out.hidden = (await readPage(`BASE/rto?OTHER/beacons`, { scope: ["127.0.0.1", "localhost"] })).page?.escaped;
  await pause(1500);
  // A page that opens another site's page on load, with no gesture: the popup blocker stops it.
  const before = (await chrome.tabs.query({})).length;
  out.popup = ok(await readPage("BASE/popup", { scope: ["127.0.0.1"] }));
  await pause(1000);
  out.popupTabs = (await chrome.tabs.query({})).length - before;
  // A page in scope reads as before, and so does one without a scope.
  // A page whose load event comes 3 s after its content, and one whose load never ends in time.
  // A read that waits for the load event idles for the page's lag, outside any browser call, every
  // time. One that met a stalled machine is slow once: on a shared macOS runner a single
  // `tabs.create` took 2 s and a whole read 5 s (#213), so the wall time of a read says nothing
  // about the wait. The read's own time does: its wall time less what the tab, tab group and rule
  // calls it made took (the time the browser held it up, merged where calls overlapped). Not the
  // scripting calls: a wait for the load event moved into the script it injects would hide there.
  // And, for the page that can't complete before a read ends (its image is held longer than the
  // 25 s a read waits), a check that needs no clock: its tab never reached "complete". The 3 s
  // page has none: a runner that is slow throughout returns after its lag on every try, and the
  // read's own time is what says it wasn't waited for. Each page gets up to three tries for a
  // stall that comes once, and each try is logged with what it spent its time on: those calls that
  // took 300 ms or more or threw, how often each
  // ran, and the tabs' load states.
  const watching = () => {
    const seen = { slow: [], calls: {}, states: [], heavy: [], spans: [] };
    const t0 = Date.now();
    const undo = [];
    for (const [label, api, names] of [
      ["tabs", chrome.tabs, ["create", "update", "get", "group", "ungroup", "move", "remove"]],
      ["tabGroups", chrome.tabGroups, ["query", "update", "move"]],
      ["scripting", chrome.scripting, ["executeScript"]],
      ["dnr", chrome.declarativeNetRequest, ["updateSessionRules"]],
    ]) {
      for (const name of names) {
        const f = api[name];
        const at = `${label}.${name}`;
        api[name] = async (...args) => {
          const t = Date.now();
          seen.calls[at] = (seen.calls[at] ?? 0) + 1;
          try {
            return await f.apply(api, args);
          } catch (e) {
            seen.slow.push(`${at} threw "${e.message}" at ${t - t0} ms`);
            throw e;
          } finally {
            if (label !== "scripting") seen.spans.push([t, Date.now()]);
            if (Date.now() - t >= 300) seen.slow.push(`${at} took ${Date.now() - t} ms, at ${t - t0} ms`);
          }
        };
        undo.push(() => (api[name] = f));
      }
    }
    const state = (id, change, tab) => {
      // The tab starts as a blank page, which loads on its own: only what follows the first sign
      // of the page's address counts.
      const at = change.url ?? tab.pendingUrl ?? tab.url;
      if (at?.includes("/heavy") && !seen.heavy.some(([h]) => h === id)) seen.heavy.push([id, seen.states.length]);
      if (change.status) seen.states.push(`${id} ${change.status} ${Date.now() - t0} ms`);
    };
    chrome.tabs.onUpdated.addListener(state);
    undo.push(() => chrome.tabs.onUpdated.removeListener(state));
    return { seen, stop: () => undo.forEach((f) => f()) };
  };
  // The time `spans` cover, each moment once.
  const covered = (spans) => {
    let sum = 0;
    let end = 0;
    for (const [a, b] of spans.sort((x, y) => x[0] - y[0])) {
      if (b > end) sum += b - Math.max(a, end);
      end = Math.max(end, b);
    }
    return sum;
  };
  out.slow = {};
  out.tries = [];
  for (const [ms, tries, limit, neverLoaded] of [[3000, 3, 2500, false], [30000, 3, 10000, true]]) {
    for (let i = 0; i < tries; i++) {
      const { seen, stop } = watching();
      const t = Date.now();
      const page = ok(await readPage(`BASE/heavy?${ms}`, { scope: ["127.0.0.1"], ready: "main" }));
      const took = Date.now() - t;
      stop();
      const own = Math.max(took - covered(seen.spans), 0);
      const loads = seen.heavy.flatMap(([id, from]) =>
        seen.states.slice(from).filter((s) => s.startsWith(`${id} `)).map((s) => s.split(" ")[1]),
      );
      const { spans, ...logged } = seen;
      out.tries.push({ ms, took, own, loads, ...logged });
      out.slow[ms] = [page, took, own, loads];
      if (own < limit && !(neverLoaded && loads.includes("complete"))) break;
    }
  }
  out.inScope = ok(await readPage("BASE/page", { scope: ["127.0.0.1"] }));
  out.bigScope = ok(await readPage("BASE/page", { scope: big }));
  out.noScope = ok(await readPage("BASE/page", {}));
  // Two reads at once: each has an allow rule per host of its scope, and gives their ids back.
  const both = [readPage("BASE/page?a", { scope: big }), readPage("BASE/page?b", { scope: [...big, "127.0.0.1"] })];
  await until(() => readIds.size === 30);
  const during = readIds.size;
  out.overlap = { reads: (await Promise.all(both)).map((r) => ok(r)[0]), during, after: readIds.size };
  // A tab kept for the user (at a stop path) has no rule: they answer wherever it takes them.
  const kept = await readPage("BASE/page", { scope: ["127.0.0.1"], keep: true, stop: ["/page"] });
  out.kept = { rule: (await rules()).includes(kept.page.tab + 1000), grouped: (await chrome.tabs.get(kept.page.tab)).groupId !== -1 };
  await letGo(kept.page.tab);
  // Each read's rule and tab go with it.
  await until(async () => (await rules()).length === 0);
  out.rules = await rules();
  out.left = (await chrome.tabs.query({})).filter((t) => (t.url ?? "").startsWith("BASE")).length;
  return out;
"##,
        )
        .await;
    let leaks = lab.leaks();
    let count = |way: &str| {
        leaks
            .iter()
            .filter(|h| h.contains(&format!("?{way}")))
            .count()
    };
    eprintln!(
        "READ GUARD reached: 302 {}/10, script {}/10, meta {}/10",
        count("rd"),
        count("rj"),
        count("rm")
    );
    for (k, v) in out["pages"].as_object().unwrap() {
        assert_eq!(v, &json!(true), "{k}: {out:#}");
    }
    assert_eq!(out["sub"], json!(vec![true; 10]), "{out:#}");
    assert_eq!(out["hidden"], true, "{out:#}");
    assert_eq!(out["popup"], json!([true, false]), "{out:#}");
    assert_eq!(out["popupTabs"], 0, "{out:#}");
    let hits = lab.hits.lock().unwrap().clone();
    let on = |what: &str| hits.iter().filter(|h| h.as_str() == what).count();
    let beacons = on("localhost /beacon");
    let sub = hits.iter().filter(|h| h.starts_with("sub.b.test")).count();
    eprintln!(
        "READ GUARD hidden: document {}, beacons {beacons}; subdomain reached {sub}/10",
        on("localhost /beacons")
    );
    assert_eq!(sub, 0, "the subdomain hop went out: {hits:?}");
    assert_eq!(on("localhost /beacons"), 1, "{hits:?}");
    assert!(beacons <= 2, "the tab ran there: {beacons} beacons");
    eprintln!(
        "READ GUARD time to read: load 3 s later {} ms ({} ms of its own), load 30 s later {} ms ({} ms of its own)",
        out["slow"]["3000"][1],
        out["slow"]["3000"][2],
        out["slow"]["30000"][1],
        out["slow"]["30000"][2]
    );
    for try_ in out["tries"].as_array().unwrap() {
        eprintln!("READ GUARD try: {try_}");
    }
    // The content is there at once: the read doesn't wait for the load event, which would add the
    // page's 3 s or 25 s to its own time however slow the browser's calls were, and the tab of the
    // page that loads last never reached "complete" (it was seen loading, so it was watched).
    for (ms, limit) in [("3000", 2500), ("30000", 10000)] {
        assert_eq!(out["slow"][ms][0], json!([true, false]), "{out:#}");
        assert!(out["slow"][ms][2].as_u64().unwrap() < limit, "{out:#}");
        let loads = out["slow"][ms][3].as_array().unwrap();
        assert!(
            loads.contains(&json!("loading")),
            "the page's tab was not watched: {out:#}"
        );
        assert!(
            ms == "3000" || !loads.contains(&json!("complete")),
            "the read waited for the load: {out:#}"
        );
    }
    assert_eq!(out["inScope"], json!([true, false]), "{out:#}");
    // 15 hosts each, the second's repeated host once.
    assert_eq!(
        out["overlap"],
        json!({ "reads": [true, true], "during": 30, "after": 0 }),
        "{out:#}"
    );
    assert_eq!(out["bigScope"], json!([true, false]), "{out:#}");
    assert_eq!(out["noScope"], json!([true, false]), "{out:#}");
    assert_eq!(
        out["kept"],
        json!({ "rule": false, "grouped": false }),
        "{out:#}"
    );
    assert_eq!(out["rules"], json!([]), "{out:#}");
    assert_eq!(out["left"], 0, "{out:#}");
    assert_eq!(leaks, Vec::<String>::new(), "a read reached another host");
}

/// #465: a JSON viewer extension of the user's redraws the page, and Chrome redraws XML itself: a
/// read that asks for it (`body`) brings the response as it was sent.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_read_records_the_answer_to_the_pages_own_script_request() {
    let Some(lab) = start().await else { return };
    // The answer is the last the page got, not the refusal before it, and the page still got it.
    // A path the page never asks for gives a reason, and no capture gives neither.
    let got = lab
        .run(
            r#"
    const out = {};
    for (const [name, capture] of [["asked", "/data.get/1.0/"], ["other", "/other.get/1.0/"], ["none", undefined]]) {
      const page = (await readPage("BASE/jsonp", { scope: ["127.0.0.1"], capture })).page;
      out[name] = { data: page.data ?? null, error: page.data_error ?? null, drawn: page.html.includes(">priced<") };
    }
    return out;
  "#,
        )
        .await;
    assert_eq!(
        got["asked"]["data"], r#"{"shown":"priced","list":[1,2]}"#,
        "{got}"
    );
    assert_eq!(got["asked"]["drawn"], true, "{got}");
    assert_eq!(got["other"]["data"], Value::Null, "{got}");
    assert_eq!(
        got["other"]["error"], "the page got no answer to that request",
        "{got}"
    );
    assert_eq!(
        got["none"],
        json!({ "data": null, "error": null, "drawn": true }),
        "{got}"
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_redrawn_json_page_is_read_as_sent() {
    let Some(lab) = start().await else { return };
    let read = r##"
  const read = async (path, body = true) => {
    const r = await readPage(`BASE/${path}`, { scope: ["127.0.0.1"], body });
    return { body: r.page.body, tree: html(r).includes("viewer-tree") };
  };
"##;
    let plain = lab
        .run(&format!(
            "{read} return {{ json: await read('json?plain'), xml: await read('xml') }};"
        ))
        .await;
    // Chrome's own view of JSON is read from the DOM; its XML tree is not the document.
    assert_eq!(
        plain,
        json!({
            "json": { "body": null, "tree": false },
            "xml": { "body": "<a><b x=\"1\">text</b></a>", "tree": false },
        }),
        "{plain:#}"
    );

    let viewer = tempfile::tempdir().unwrap();
    let manifest = json!({
        "manifest_version": 3,
        "name": "viewer",
        "version": "1",
        "content_scripts": [{ "matches": ["http://127.0.0.1/*"], "js": ["viewer.js"] }],
    });
    std::fs::write(viewer.path().join("manifest.json"), manifest.to_string()).unwrap();
    // Draws a tree in the page's place, or, for `?styled`, adds only a style beside its `pre`.
    let redraw = "if (location.search === '?styled') \
            document.body.append(Object.assign(document.createElement('style'), { textContent: 'pre { color: red }' })); \
        else if (document.contentType === 'application/json') \
            document.body.innerHTML = '<div class=viewer-tree><span>country</span>:<span>\"AU\"</span></div>';";
    std::fs::write(viewer.path().join("viewer.js"), redraw).unwrap();
    let params = json!({ "path": viewer.path() });
    let loaded = lab.mux.call("Extensions.loadUnpacked", params, None, WAIT);
    loaded.await.unwrap();

    let redrawn = lab
        .run(&format!(
            "{read} return {{ first: await read('json?kept'), again: await read('json?kept') }};"
        ))
        .await;
    // Asked for once more each read, and never an older copy.
    let sent = |asked: u8| format!(r#"{{"text":"<b> & é","asked":{asked}}}"#);
    assert_eq!(
        redrawn,
        json!({
            "first": { "body": sent(2), "tree": true },
            "again": { "body": sent(4), "tree": true },
        }),
        "{redrawn:#}"
    );

    // Nothing is asked again when the read didn't ask for the body, the status refused, or only a
    // style is new; a second answer that redirects or has another type or status is not the page's.
    let guarded = lab
        .run(&format!(
            "{read} return {{ unasked: await read('json?unasked', false), no: await read('json?no'), \
             styled: await read('json?styled'), hop: await read('json?hop'), other: await read('json?other'), \
             fail: await read('json?fail') }};"
        ))
        .await;
    let none = |tree: bool| json!({ "body": null, "tree": tree });
    assert_eq!(
        guarded,
        json!({
            "unasked": none(true),
            "no": none(true),
            "styled": none(false),
            "hop": none(true),
            "other": none(true),
            "fail": none(true),
        }),
        "{guarded:#}"
    );
    let asked = |query: &str| {
        let want = format!("127.0.0.1 /json?{query}");
        lab.hits
            .lock()
            .unwrap()
            .iter()
            .filter(|h| **h == want)
            .count()
    };
    let queries = ["unasked", "no", "styled", "hop", "other", "fail", "target"];
    assert_eq!(queries.map(asked), [1, 1, 1, 2, 2, 2, 0]);

    // An answer too large with the body goes without it, and only one too large anyway fails.
    let sized = lab
        .run(
            r##"
  const [saved, sent] = [port, []];
  port = { postMessage: (m) => sent.push(m) };
  reply(1, { page: { html: "h", body: "x".repeat(MAX_ANSWER) } }, "read");
  reply(2, { page: { html: "x".repeat(MAX_ANSWER), body: "b" } }, "read");
  port = saved;
  return { sent: sent.map((m) => [m.id, m.type, m.code ?? null, m.page?.body ?? null]) };
"##,
        )
        .await;
    assert_eq!(
        sized,
        json!({ "sent": [[1, "read", null, null], [2, "error", "too_large", null]] }),
        "{sized:#}"
    );
}

/// #394: on a busy machine a tab shows no address for a moment while it loads, which is not a hop to
/// a host the user didn't allow.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_tab_that_shows_no_address_for_a_moment_is_not_a_hop() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const [get, update] = [chrome.tabs.get, chrome.tabs.update];
  let busyUntil = 0;
  // What a tab between the blank page and its own shows: still loading, at no address.
  const busy = (t) => (Date.now() < busyUntil ? { ...t, status: "loading", url: undefined, pendingUrl: undefined } : t);
  chrome.tabs.get = async (...a) => busy(await get.apply(chrome.tabs, a));
  chrome.tabs.update = async (...a) => {
    const t = await update.apply(chrome.tabs, a);
    busyUntil = Date.now() + 500;
    return busy(t);
  };
  const r = await readPage("BASE/page", { scope: ["127.0.0.1"] });
  [chrome.tabs.get, chrome.tabs.update] = [get, update];
  return { escaped: r.page?.escaped ?? false, read: html(r).includes("<main>page</main>") };
"##,
        )
        .await;
    assert_eq!(out, json!({ "escaped": false, "read": true }), "{out:#}");
}

/// #394: a tab that leaves for a host the user didn't allow while it is read is that hop, though the
/// guard is still waiting for an address when the script in the page fails.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_tab_that_leaves_while_it_is_read_is_a_hop() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const exec = chrome.scripting.executeScript;
  chrome.scripting.executeScript = async (spec) => {
    if (spec.func.name !== "snapshot") return exec.call(chrome.scripting, spec);
    await chrome.tabs.update(spec.target.tabId, { url: "OTHER/heavy?30000" });
    // The script fails once the next page commits, which hides the tab's address.
    while ((await chrome.tabs.get(spec.target.tabId)).url !== undefined) await sleep(20);
    throw new Error("Frame with ID 0 was removed.");
  };
  const r = await readPage("BASE/page", { scope: ["127.0.0.1", "localhost"] });
  chrome.scripting.executeScript = exec;
  return { escaped: r.page?.escaped ?? r.code };
"##,
        )
        .await;
    assert_eq!(out, json!({ "escaped": true }), "{out:#}");
}

/// A hop through a host the user didn't allow and back while the tab is read: the script fails on
/// that host's page, though the way back already shows in the tab, so no hop is seen.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_read_goes_on_after_a_hop_that_comes_straight_back() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const exec = chrome.scripting.executeScript;
  let hopped = false;
  chrome.scripting.executeScript = async (spec) => {
    if (hopped || spec.func.name !== "snapshot") return exec.call(chrome.scripting, spec);
    hopped = true;
    const id = spec.target.tabId;
    await chrome.tabs.update(id, { url: "OTHER/page" });
    while ((await chrome.tabs.get(id)).url !== undefined) await sleep(20);
    // On its way back, with the other host's document still the tab's: Chrome refuses the script.
    await chrome.tabs.update(id, { url: "BASE/late?2000" });
    return exec.call(chrome.scripting, spec);
  };
  const r = await readPage("BASE/page", { scope: ["127.0.0.1", "localhost"] });
  // With no scope there is nothing to wait for: it says why at once.
  chrome.scripting.executeScript = async (spec) => {
    if (spec.func.name !== "snapshot") return exec.call(chrome.scripting, spec);
    throw new Error("Cannot access contents of the page. Extension manifest must request permission.");
  };
  const refused = await readPage("BASE/page", {});
  chrome.scripting.executeScript = exec;
  return {
    hopped,
    read: r.page ? new URL(r.page.url).pathname : r.error,
    why: refused.error.includes("isn't allowed to read"),
  };
"##,
        )
        .await;
    assert_eq!(
        out,
        json!({ "hopped": true, "read": "/late", "why": true }),
        "{out:#}"
    );
}

/// ADR 0043: `open` takes the run's id from the host, so a `close` ends a run whose answer was
/// lost (even one still opening), and `hold` frees a tab's rule for the user and keeps it for the
/// kept-tab ops until the next load or click guards it again.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_run_has_the_id_the_host_chose_and_a_held_tab_is_guarded_again_by_the_next_load() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const out = {};
  // A close that arrives while the run is still opening waits for it, and ends it.
  const opening = act({ op: "open", run: 987654321, scope: ["127.0.0.1"] });
  const closing = act({ op: "close", run: 987654321 });
  out.opened = await opening;
  out.closed = await closing;
  await until(async () => (await rules()).length === 0);
  out.endedAtOnce = { rules: await rules(), tab: await exists(out.opened.tab) };
  out.badId = await act({ op: "open", run: 0, scope: ["127.0.0.1"] });
  const taken = await act({ op: "open", run: 5, scope: ["127.0.0.1"] });
  out.taken = await act({ op: "open", run: 5, scope: ["127.0.0.1"] });
  await act({ op: "close", run: 5 });
  out.afterTaken = taken.run;

  // A held tab has no rule of its own, and the kept-tab ops reach it; the next load guards it.
  const { run, tab } = await act({ op: "open", run: 77, scope: ["127.0.0.1"] });
  await act({ op: "goto", run, tab, url: "BASE/page", challenge: "" });
  const guarded = (await rules()).length;
  out.held = await act({ op: "hold", run, tab });
  out.freed = guarded - (await rules()).length;
  out.front = await readPage("BASE/page", { tab, op: "front" });
  await act({ op: "goto", run, tab, url: "BASE/page", challenge: "" });
  out.guardedAgain = (await rules()).length - guarded;
  // The hold's alarm must not close the run's tab six minutes after the hold.
  out.keptAgain = { alarm: !!(await chrome.alarms.get(`keep:${tab}`)), entry: `keep:${tab}` in (await chrome.storage.session.get(`keep:${tab}`)) };
  await act({ op: "close", run });
  out.afterClose = { tab: await exists(tab), rules: await rules() };

  // Handed over from a hold: no alarm of the hold closes the user's tab.
  const gift = await act({ op: "open", run: 78, scope: ["127.0.0.1"] });
  await act({ op: "hold", run: gift.run, tab: gift.tab });
  await act({ op: "close", run: gift.run, keep: gift.tab });
  out.alarm = !!(await chrome.alarms.get(`keep:${gift.tab}`));
  out.giftOpen = await exists(gift.tab);
  await chrome.tabs.remove(gift.tab);
  return out;
"##,
        )
        .await;
    assert_eq!(out["opened"]["run"], 987654321, "{out:#}");
    assert_eq!(out["closed"], json!({}), "{out:#}");
    assert_eq!(
        out["endedAtOnce"],
        json!({ "rules": [], "tab": false }),
        "{out:#}"
    );
    assert_eq!(out["badId"]["code"], "bad_request", "{out:#}");
    assert_eq!(out["afterTaken"], 5, "{out:#}");
    assert_eq!(out["taken"]["code"], "bad_request", "{out:#}");
    assert_eq!(out["held"], json!({ "held": true }), "{out:#}");
    assert_eq!(out["freed"], 1, "{out:#}");
    assert_eq!(out["front"], json!({ "page": {} }), "{out:#}");
    assert_eq!(out["guardedAgain"], 0, "{out:#}");
    assert_eq!(
        out["keptAgain"],
        json!({ "alarm": false, "entry": false }),
        "{out:#}"
    );
    assert_eq!(
        out["afterClose"],
        json!({ "tab": false, "rules": [] }),
        "{out:#}"
    );
    assert_eq!(out["alarm"], false, "{out:#}");
    assert_eq!(out["giftOpen"], true, "{out:#}");
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_extension_names_the_browser_it_runs_in() {
    let Some(lab) = start().await else { return };
    // The brand lists each browser reports, as measured: Brave 1.92 and Chromium 150
    // (https://github.com/brave/brave-browser/issues/45608), Edge, and Opera, which ssoxy
    // doesn't know and which reads as the Chromium it is built on.
    let out = lab
        .run(
            r#"
  const as = (...brands) => browserId({ userAgentData: { brands: brands.map((brand) => ({ brand })) } });
  return {
    here: browserId(),
    brands: navigator.userAgentData.brands.map((b) => b.brand),
    brave: as("Not;A=Brand", "Chromium", "Brave"),
    braveHidden: browserId({ userAgentData: { brands: [{ brand: "Google Chrome" }] }, brave: {} }),
    edge: as("Not_A Brand", "Microsoft Edge", "Chromium"),
    chrome: as("Google Chrome", "Chromium", "Not(A:Brand"),
    chromium: as("Not;A=Brand", "Chromium"),
    opera: as("Opera", "Chromium", "Not?A_Brand"),
    none: browserId({}),
  };
"#,
        )
        .await;
    eprintln!("the browser's brands: {}", out["brands"]);
    assert_eq!(
        out,
        json!({
            "here": "chrome", "brands": out["brands"], "brave": "brave", "braveHidden": "brave",
            "edge": "edge", "chrome": "chrome", "chromium": "chromium", "opera": "chromium",
            "none": null,
        })
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_read_leaves_the_users_tabs_where_they_are() {
    // A read's tab opens at the end of the strip, so the user's tabs never shift, and joins no
    // tab group, which the browser would save and sync (ADR 0112). An action's group goes with it.
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r#"
  const win = (await chrome.windows.getAll({ windowTypes: ["normal"] }))[0].id;
  const idx = async () => Object.fromEntries((await chrome.tabs.query({ windowId: win })).map((t) => [t.id, t.index]));
  for (let i = 0; i < 4; i++) await chrome.tabs.create({ url: "BASE/page", active: false, windowId: win });
  await pause(500);
  const mine = Object.keys(await idx()).map(Number);
  const base = await idx();
  const moved = new Set();
  let stop = false;
  const sampler = (async () => {
    while (!stop) {
      const now = await idx();
      for (const id of mine) if (now[id] !== base[id]) moved.add(id);
      await pause(5);
    }
  })();
  let groupsMadeByReads = 0;
  const counted = () => groupsMadeByReads++;
  chrome.tabGroups.onCreated.addListener(counted);
  const reads = [await readPage("BASE/page", {})];
  reads.push(...(await Promise.all([1, 2, 3].map(() => readPage("BASE/page", {})))));
  stop = true;
  await sampler;
  chrome.tabGroups.onCreated.removeListener(counted);
  const run = await act({ op: "open", scope: ["127.0.0.1"] });
  const during = (await chrome.tabGroups.query({})).map((g) => g.title);
  const tabsDuring = await chrome.tabs.query({ windowId: win });
  const last = tabsDuring.at(-1).id === run.tab;
  await act({ op: "close", run: run.run });
  // A group the user renamed, or took to another window, is theirs from then on.
  const groupOf = async (r) => (await chrome.tabs.get(r.tab)).groupId;
  const open = () => act({ op: "open", scope: ["127.0.0.1"] });
  const first = await open();
  const renamed = await groupOf(first);
  await chrome.tabGroups.update(renamed, { title: "Work" });
  const second = await open();
  const rejoined = (await groupOf(second)) === renamed;
  const away = await chrome.windows.create({ focused: false });
  await chrome.tabGroups.move(await groupOf(second), { windowId: away.id, index: -1 });
  const third = await open();
  const followed = (await chrome.tabs.get(third.tab)).windowId === away.id;
  for (const r of [first, second, third]) await act({ op: "close", run: r.run });
  await chrome.windows.remove(away.id);
  // The page a version before ADR 0112 left in its group goes on an update.
  const old = await chrome.tabs.create({ url: chrome.runtime.getURL("group.html"), active: false });
  await updated();
  const oldLeft = await exists(old.id);
  return {
    rejoined,
    followed,
    oldLeft,
    read: reads.every((r) => r.page?.html?.includes("<main>page</main>")),
    moved: moved.size,
    leftOver: (await chrome.tabs.query({ windowId: win })).length - mine.length,
    groupsMadeByReads,
    during,
    last,
    groupsAfterRun: (await chrome.tabGroups.query({})).length,
  };
"#,
        )
        .await;
    assert_eq!(
        out,
        json!({ "read": true, "moved": 0, "leftOver": 0, "groupsMadeByReads": 0, "during": ["ssoxy"], "last": true, "groupsAfterRun": 0, "rejoined": false, "followed": false, "oldLeft": false })
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_page_read_holds_what_shadow_trees_show() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r#"
  const has = (html) => ["1149", '<b slot="unit">un</b>', "<i>loose</i>", '<em slot="tab">shut</em>',
    "fallback", "wrapped", "<noscript><b>bare</b></noscript>", "unused", "inert", "password", "vanished", "long ago"]
    .filter((s) => html.includes(s));
  const read = (await readPage("BASE/shadow", {})).page.html;
  // What a look at a held tab sees of them: the shadow trees of the hosts shown.
  const kept = (await readPage("BASE/shadow", { scope: ["127.0.0.1"], keep: true, stop: ["/shadow"] })).page.tab;
  const marks = ["1149", "wrapped", "password", "vanished", "long ago"];
  const look = () => readPage("BASE/shadow", { tab: kept, op: "check", marks });
  const before = (await look()).page;
  // A shadow tree that fills in changes the look, though the body's text stays as it was.
  await run(kept, () => (document.querySelector("x-price").shadowRoot.querySelector("span").textContent += "0"));
  const after = (await look()).page;
  await letGo(kept);
  return { read: has(read), look: before.html, changed: before.state !== after.state };
"#,
        )
        .await;
    assert_eq!(
        out,
        json!({
            "read": ["1149", "<b slot=\"unit\">un</b>", "<i>loose</i>", "<em slot=\"tab\">shut</em>", "fallback", "wrapped",
                "<noscript><b>bare</b></noscript>"],
            "look": "1149\nwrapped",
            "changed": true,
        })
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_allowed_sites_are_kept_in_sync_storage() {
    // A permission can't be granted without a click, so the handlers run here as the browser's
    // events would call them. A real prompt can't be answered in a headless browser (the request
    // waits for it), so that step is the one this doesn't cover.
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r#"
  const keys = async () => Object.keys(await chrome.storage.sync.get(null)).sort();
  const out = {};
  // The install recorded the sites already allowed (the test's manifest allows two).
  await until(async () => (await keys()).length === 2);
  out.installed = await keys();
  await chrome.storage.sync.clear();
  await recordSites({ origins: ["*://a.test/*", "*://*.b.test/*"] });
  out.recorded = await keys();
  await recordSites({ permissions: ["tabs"] });
  out.noOrigins = await keys();
  // Sites allowed before the list existed join it.
  await keepSites();
  out.kept = await keys();
  // The browser's own removals (a toggle on the extensions page) never touch the list: only the
  // popup and the options page remove from it, and a site gone from the list goes everywhere.
  out.listensToAdds = chrome.permissions.onAdded.hasListeners();
  out.listensToRemovals = chrome.permissions.onRemoved.hasListeners();
  // The list loses a site in another browser: this one drops it, and only it. A removal in this
  // browser's own local storage, or a key of something else, is not a site.
  const calls = [];
  const real = chrome.permissions.remove;
  chrome.permissions.remove = async (a) => calls.push(a);
  revokeSites({ "site:*://a.test/*": { oldValue: 1 }, "site:*://b.test/*": { oldValue: 1, newValue: 1 }, other: { oldValue: 1 } }, "sync");
  revokeSites({ "site:*://c.test/*": { oldValue: 1 } }, "local");
  chrome.permissions.remove = real;
  out.revoked = calls;
  return out;
"#,
        )
        .await;
    assert_eq!(
        out,
        json!({
            "installed": ["site:http://127.0.0.1/*", "site:http://b.test/*"],
            "recorded": ["site:*://*.b.test/*", "site:*://a.test/*"],
            "noOrigins": ["site:*://*.b.test/*", "site:*://a.test/*"],
            "kept": ["site:*://*.b.test/*", "site:*://a.test/*", "site:http://127.0.0.1/*", "site:http://b.test/*"],
            "listensToAdds": true,
            "listensToRemovals": false,
            "revoked": [{ "origins": ["*://a.test/*"] }],
        })
    );
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_welcome_page_opens_on_install_and_never_on_an_update() {
    // The browser fires `onInstalled` with a reason; an update can't be made to happen in a test
    // browser, so the handler is called here as the event would, with each reason.
    let Some(lab) = start_with_welcome().await else {
        return;
    };
    let out = lab
        .run(
            r#"
  const welcomes = async () => (await chrome.tabs.query({})).filter((t) => (t.url || t.pendingUrl || "").endsWith("/welcome.html")).length;
  await until(async () => (await welcomes()) === 1);
  const out = { loaded: await welcomes() };
  for (const reason of ["update", "chrome_update", "shared_module_update"]) await onInstall({ reason });
  out.updates = await welcomes();
  await onInstall({ reason: "install" });
  await until(async () => (await welcomes()) === 2);
  out.install = await welcomes();
  return out;
"#,
        )
        .await;
    // Loading the extension was an install, so its welcome page was already open.
    assert_eq!(out, json!({ "loaded": 1, "updates": 1, "install": 2 }));
}

#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn the_worker_types_every_message_and_gives_every_error_a_code() {
    // The browser's messages from the host are fed to `onMessage`, and the worker's to the port
    // are kept, as the native host would see them (docs/adr/0036-extension-protocol-v2.md).
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const sent = [];
  const saved = port;
  const out = {};
  // The worker has tried its host already (a name no host has), and the browser reports each
  // failed try as a disconnect some time later, when a loaded runner gets to it. That handler
  // clears `port` whatever it holds by then, a fake included, so the first connect() below found
  // none and started a host (#213). So wait for the browser's answer, and stop the alarm that tries
  // again each minute.
  await chrome.alarms.clear(RECONNECT);
  out.settled = await until(() => status !== "connecting");
  // A port that logs what the worker posts, and counts the times the worker closes it.
  let disconnects = 0;
  const fake = (log) => ({
    onMessage: { addListener() {} },
    onDisconnect: { addListener() {} },
    postMessage: (m) => log.push(m),
    disconnect: () => disconnects++,
  });
  // What it says first: type, protocol, version and browser.
  const hellos = [];
  const connectNative = chrome.runtime.connectNative;
  chrome.runtime.connectNative = () => fake(hellos);
  port = null;
  connect();
  chrome.runtime.connectNative = connectNative;
  out.hello = hellos[0];
  out.connecting = status;
  port = fake(sent);
  // A host at its protocol: the extension serves, and answers typed, with the request's id.
  await onMessage({ type: "ready", protocol: 2, version: "0.11.0", browser: "chrome" });
  out.ready = { status, code: statusCode, host, servedAs };
  await onMessage({ type: "cookies", id: 1, url: "BASE/" });
  await onMessage({ type: "cookies", id: 2, url: "OTHER/", prompt: true });
  await onMessage({ type: "cookies", id: 3, url: "not a url" });
  await onMessage({ type: "read", id: 4, url: "OTHER/", read: {} });
  await onMessage({ type: "act", id: 5, act: { op: "url", run: 999, tab: 1 } });
  await onMessage({ type: "dance", id: 6 });
  out.answers = sent.splice(0);
  // The two refusals of OTHER (ids 2 and 4) put one site on the badge. Only the first says `prompt`,
  // so only it tries the popup, and the notes under Diagnostics say what became of each, in order
  // (docs/adr/0061-open-the-popup-for-the-allow.md). A headless browser may open it or refuse.
  await until(async () => ((await chrome.storage.session.get("diag:"))["diag:"] ?? []).length >= 2);
  out.badge = await chrome.action.getBadgeText({});
  out.diag = ((await chrome.storage.session.get("diag:"))["diag:"] ?? []).map((d) => d.text);
  // A host that speaks another protocol can't be served: it says so, and so does each request.
  await onMessage({ type: "ready", protocol: 3, version: "0.12.0" });
  await onMessage({ type: "cookies", id: 7, url: "BASE/" });
  // A newer host stays connected, so `ssoxy` can ask for the extension to be updated: connect()
  // doesn't let it go.
  chrome.runtime.connectNative = () => {
    throw new Error("a newer host was let go");
  };
  connect();
  chrome.runtime.connectNative = connectNative;
  out.newer = { status, code: statusCode, host, kept: port !== null, disconnects };
  // One older than protocol 2 sends no type at all. It stays and answers what it is asked, with
  // what to update.
  await onMessage({ ready: true, browser: "chrome" });
  await onMessage({ id: 8, url: "BASE/" });
  out.older = { code: statusCode, host, kept: port !== null, disconnects };
  out.refused = sent.splice(0);
  // The next connect() (the popup, or the alarm) lets it go, once it has run a minute, and starts
  // the host on disk, which an update of ssoxy has replaced. A newer host would have stayed.
  startedAt = 0;
  const again = [];
  chrome.runtime.connectNative = () => fake(again);
  connect();
  chrome.runtime.connectNative = connectNative;
  out.again = { status, hello: again[0]?.type, kept: port !== null, disconnects };
  await onMessage({ type: "ready", protocol: 2, version: "0.11.0", browser: "chrome" });
  out.fixed = { status, code: statusCode, host };
  // An ssoxy that isn't updated yet: the welcome page asks for the status every 3 s.
  let spawned = 0;
  chrome.runtime.connectNative = () => {
    spawned++;
    return fake([]);
  };
  const poll = async () => {
    for (let i = 0; i < 30; i++) {
      const before = spawned;
      connect();
      // The one it started is old too.
      if (spawned > before) await onMessage({ ready: true });
      await pause(100);
    }
  };
  // A worker that has just started spawns its host, and lets nothing go in the next 3 s.
  port = null;
  startedAt = 0;
  await poll();
  out.fresh = { spawned, code: statusCode };
  // A host that has run a minute is let go once, not at each ask.
  startedAt = 0;
  spawned = 0;
  await poll();
  chrome.runtime.connectNative = connectNative;
  out.polled = { respawns: spawned, status, code: statusCode };
  // The host that can't serve this browser says why, by code and in words.
  await onMessage({ type: "error", protocol: 2, version: "0.11.0", code: "endpoint_taken", error: "another Chrome profile is serving" });
  out.taken = { status, code: statusCode, host };
  port = saved;
  return out;
"##,
        )
        .await;
    assert_eq!(
        out["settled"], true,
        "the worker's own try never ended: {out:#}"
    );
    assert_eq!(out["connecting"], "connecting", "{out:#}");
    let hello = &out["hello"];
    assert_eq!(hello["type"], "hello", "{out:#}");
    assert_eq!(hello["protocol"], 2);
    assert!(
        hello["version"].is_string() && hello.get("browser").is_some(),
        "{hello}"
    );
    assert_eq!(
        out["ready"],
        json!({
            "status": "ready", "code": null,
            "host": { "protocol": 2, "version": "0.11.0", "update": null }, "servedAs": "chrome",
        })
    );
    assert_eq!(out["badge"], "1", "{out:#}");
    let diag = out["diag"].as_array().unwrap();
    let first = diag[0].as_str().unwrap();
    assert!(
        first == "popup opened" || first.starts_with("popup refused by the browser: "),
        "a request that says `prompt` tries the popup: {out:#}"
    );
    assert!(
        diag[1].as_str().unwrap().starts_with("badge only: "),
        "one that doesn't gets the badge only: {out:#}"
    );
    let a = out["answers"].as_array().unwrap();
    assert_eq!(
        a[0],
        json!({ "type": "cookies", "id": 1, "cookies": [] }),
        "{out:#}"
    );
    let errors = [
        (1, 2, "site_not_allowed"),
        (2, 3, "invalid_url"),
        (3, 4, "site_not_allowed"),
        (4, 5, "tab_gone"),
        (5, 6, "unsupported"),
    ];
    for (i, id, code) in errors {
        assert_eq!(a[i]["type"], "error", "{out:#}");
        assert_eq!(
            (a[i]["id"].clone(), a[i]["code"].clone()),
            (json!(id), json!(code)),
            "{out:#}"
        );
        assert!(
            a[i]["error"].as_str().is_some_and(|e| !e.is_empty()),
            "{out:#}"
        );
    }
    assert_eq!(
        out["newer"],
        json!({
            "status": "ssoxy is newer than this extension supports: update the extension",
            "code": "protocol_mismatch",
            "host": { "protocol": 3, "version": "0.12.0" },
            "kept": true, "disconnects": 0,
        })
    );
    assert_eq!(
        out["older"],
        json!({
            "code": "protocol_mismatch", "host": { "protocol": null, "version": null },
            "kept": true, "disconnects": 0,
        })
    );
    assert_eq!(
        out["again"],
        json!({ "status": "connecting", "hello": "hello", "kept": true, "disconnects": 1 }),
        "{out:#}"
    );
    assert_eq!(
        out["fixed"],
        json!({
            "status": "ready", "code": null,
            "host": { "protocol": 2, "version": "0.11.0", "update": null },
        })
    );
    assert_eq!(
        out["fresh"],
        json!({ "spawned": 1, "code": "protocol_mismatch" }),
        "{out:#}"
    );
    assert_eq!(out["polled"]["respawns"], 1, "{out:#}");
    assert_eq!(out["polled"]["code"], "protocol_mismatch", "{out:#}");
    for (i, id) in [(0, 7), (1, 8)] {
        let r = &out["refused"][i];
        assert_eq!(
            (r["type"].clone(), r["id"].clone(), r["code"].clone()),
            (json!("error"), json!(id), json!("protocol_mismatch")),
            "{out:#}"
        );
    }
    assert_eq!(
        out["taken"],
        json!({
            "status": "another Chrome profile is serving", "code": "endpoint_taken",
            "host": { "protocol": 2, "version": "0.11.0" },
        })
    );
}

/// Issue #180, part 1: what a page can see while the extension reads it and clicks on it, as
/// site/src/content/docs/web/browsers.md says ("What a site can tell"), beside a tab the user
/// looks at. Headless: a headed browser is not measured.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn what_a_page_sees_of_a_read_and_a_click() {
    // The harness drives Chrome over a debugging pipe, which sets `navigator.webdriver` by itself.
    // A user's browser has no pipe, so this takes away that one mark, the harness's own.
    let Some(lab) = launch(false, &["--disable-blink-features=AutomationControlled"]).await else {
        return;
    };
    let out = lab
        .run(
            r##"
  const seen = (h) => JSON.parse(h.match(/<pre id="log">(.*?)<\/pre>/s)[1]);
  const read = seen((await readPage("BASE/see", { ready: "#done" })).page.html);

  const { run, tab } = await act({ op: "open", scope: ["127.0.0.1"] });
  await act({ op: "goto", run, tab, url: "BASE/see", challenge: "" });
  const page = async () => (await act({ op: "read", run, tab, challenge: "" })).page.html;
  await until(async () => (await page()).includes('id="done"'));
  await act({ op: "click", run, tab, target: { origins: ["BASE"], css: "#b", text: null }, text: "Add", leaves: false });
  const clicked = seen(await page());
  // The scroll a read makes for a site with `scroll`, then what came of it.
  const [{ result: scrolled }] = await chrome.scripting.executeScript({ target: { tabId: tab }, func: async () => {
    scrollBy(0, innerHeight * 2);
    await new Promise((r) => setTimeout(r, 3000));
    return { moved: scrollY > 0, events: JSON.parse(document.getElementById("log").textContent).scrolls };
  } });
  // The same click again, in the tab once the user looks at it.
  await chrome.tabs.update(tab, { active: true });
  await until(async () => (await chrome.scripting.executeScript({ target: { tabId: tab }, func: () => document.visibilityState }))[0].result === "visible");
  await act({ op: "click", run, tab, target: { origins: ["BASE"], css: "#b", text: null }, text: "Add", leaves: false });
  const again = seen(await page());
  const watched = again.events.slice(-5);
  await act({ op: "close", run });

  const front = await chrome.tabs.create({ url: "BASE/see", active: true });
  let log = null;
  await until(async () => (log = (await chrome.scripting.executeScript({ target: { tabId: front.id }, func: () => document.getElementById("done") && document.getElementById("log").textContent }).catch(() => []))[0]?.result));
  return { read, clicked, watched, rings: [clicked.after, again.after], scrolled, front: JSON.parse(log) };
"##,
        )
        .await;
    eprintln!("{out:#}");
    let median = |tab: &str| {
        let mut gaps: Vec<u64> = (out[tab]["gaps"].as_array().unwrap().iter())
            .map(|g| g.as_u64().unwrap())
            .collect();
        gaps.sort_unstable();
        gaps[gaps.len() / 2]
    };
    for tab in ["read", "clicked"] {
        assert_eq!(out[tab]["webdriver"], false, "{out:#}");
        assert_eq!(out[tab]["visibility"], "hidden", "{out:#}");
        assert_eq!(out[tab]["focus"], false, "{out:#}");
        assert_eq!(out[tab]["frames"], 0, "{out:#}");
        assert_eq!(out[tab]["moves"], 0, "{out:#}");
        assert!(median(tab) >= 900, "timers are slowed: {out:#}");
    }
    assert_eq!(
        out["scrolled"],
        json!({ "moved": true, "events": 0 }),
        "{out:#}"
    );
    assert_eq!(out["front"]["visibility"], "visible", "{out:#}");
    assert!(median("front") < 900, "{out:#}");
    let events = out["clicked"]["events"].as_array().unwrap();
    // The outline (ADR 0101): an animation only in a tab the user looks at, started after the
    // events, never a style.
    assert_eq!(out["rings"], json!([0, 1]), "{out:#}");
    for e in events.iter().chain(out["watched"].as_array().unwrap()) {
        assert_eq!(
            (&e["rings"], &e["style"]),
            (&json!(0), &Value::Null),
            "{out:#}"
        );
    }
    let types: Vec<_> = events.iter().map(|e| e["type"].as_str().unwrap()).collect();
    assert_eq!(
        types,
        ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]
    );
    for e in events {
        assert_eq!(e["trusted"], false, "{out:#}");
        assert_eq!(e["active"], false, "{out:#}");
        assert_eq!(e["used"], false, "{out:#}");
        // The hook that guards what a click opens (ADR 0022).
        assert_eq!(e["nativeOpen"], false, "{out:#}");
        assert_eq!(
            (&e["hooks"], &e["ssoxy"]),
            (&json!(1), &json!(0)),
            "{out:#}"
        );
    }
}

/// A click at an SVG element, which has no `click()`, and a click and a read's scrolls on a page
/// whose CSS scrolls smoothly, which must be where they were sent before anything is measured.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_click_lands_on_an_icon_and_on_a_page_that_scrolls_smoothly() {
    // Forced on: a machine with its animations off scrolls at once whatever the page says. A tab in
    // the background, as ssoxy's are, then never makes a smooth scroll at all.
    let Some(lab) = launch(false, &["--enable-smooth-scrolling"]).await else {
        return;
    };
    let out = lab
        .run(
            r##"
  const out = {};
  const acting = await act({ op: "open", scope: ["127.0.0.1"] });
  const at = (url) => act({ op: "goto", ...acting, url, challenge: "" });
  const click = () => act({ op: "click", ...acting, target: { origins: ["BASE"], css: "#b", text: null }, text: "Add", leaves: false });
  await at("BASE/icon");
  out.icon = await click();
  out.followed = (await chrome.tabs.get(acting.tab)).url;
  await at("BASE/smooth");
  out.smooth = await click();
  out.clicked = html(await act({ op: "read", ...acting, challenge: "" })).includes(">Clicked<");
  await act({ op: "close", ...acting });
  // Two scrolls of two windows each, looked at in the tab the read leaves.
  const kept = (await readPage("BASE/smooth", { keep: true, stop: ["/smooth"], scroll: 2 })).page.tab;
  const [y, height] = await run(kept, () => [scrollY, innerHeight]);
  out.scrolled = y >= 4 * height - 1 ? "four windows" : `${y} of ${4 * height}`;
  await letGo(kept);
  return out;
"##,
        )
        .await;
    assert_eq!(
        out,
        json!({
            "icon": { "opened": null },
            "followed": format!("http://127.0.0.1:{}/page?icon", lab.port),
            "smooth": { "opened": null },
            "clicked": true,
            "scrolled": "four windows",
        }),
        "{out:#}"
    );
}

/// A kept tab sent back to the page asked for is read once it is there, however slow its server
/// and wherever the user's answer left it, and not held for a late `load`. Each request about it
/// keeps it six minutes more, unless it is frozen.
#[tokio::test]
#[ignore = "needs a real browser; set SSOXY_REQUIRE_BROWSER (CI runs it)"]
async fn a_kept_tab_is_read_where_it_was_sent_and_kept_while_asked_about() {
    let Some(lab) = start().await else { return };
    let out = lab
        .run(
            r##"
  const out = {};
  const scope = ["127.0.0.1"];
  const tab = (await readPage("BASE/page", { scope, keep: true, stop: ["/page"] })).page.tab;
  const ask = (url, read) => readPage(url, { tab, scope, ...read });
  const back = async (goto) => {
    const t = Date.now();
    const r = await ask(goto, { op: "read", settle: true, goto });
    // Well under the 25 s a load may take, for an address that only differs after its `#`.
    return { url: r.page?.url ?? r, late: html(r).includes("<main>late</main>"), quick: Date.now() - t < 15000 };
  };
  out.slow = await back("BASE/late?3000");
  out.hash = await back("BASE/late?3000#part");
  // The user's answer took the tab to a site they allowed, outside the read's hosts.
  await loaded(tab, () => chrome.tabs.update(tab, { url: "BTEST/page" }));
  // Which rewrites its address all along, as a single-page app can.
  await run(tab, () => void setInterval(() => history.pushState(null, "", "#" + Date.now()), 100), [], 10000, "MAIN");
  out.elsewhere = await back("BASE/late?2000");
  const start = Date.now();
  const early = await ask("BASE/slowload", { op: "read", settle: true, goto: "BASE/slowload", ready: "#in" });
  out.early = { there: html(early).includes(">there<"), quick: Date.now() - start < 10000 };
  // Each request, with a minute left on the alarm, renews it.
  out.left = {};
  for (const op of ["front", "check", "read"]) {
    await chrome.alarms.create(`keep:${tab}`, { when: Date.now() + 60000 });
    await ask("BASE/page", { op });
    const alarm = await chrome.alarms.get(`keep:${tab}`);
    out.left[op] = Math.round((alarm?.scheduledTime - Date.now()) / 60000);
  }
  // A frozen tab answers no look, and none renews it.
  const get = chrome.tabs.get;
  chrome.tabs.get = async (i) => ({ ...(await get.call(chrome.tabs, i)), frozen: i === tab });
  await chrome.alarms.create(`keep:${tab}`, { when: Date.now() + 60000 });
  out.frozen = (await ask("BASE/page", { op: "check" })).code;
  out.left.frozen = Math.round(((await chrome.alarms.get(`keep:${tab}`))?.scheduledTime - Date.now()) / 60000);
  chrome.tabs.get = get;
  await ask("BASE/page", { op: "close" });
  await until(async () => !(await exists(tab)));
  out.closed = { tab: await exists(tab), alarm: !!(await chrome.alarms.get(`keep:${tab}`)) };
  return out;
"##,
        )
        .await;
    let base = format!("http://127.0.0.1:{}", lab.port);
    let late = |path: &str| json!({ "url": format!("{base}{path}"), "late": true, "quick": true });
    assert_eq!(
        out,
        json!({
            "slow": late("/late?3000"),
            "hash": late("/late?3000#part"),
            "elsewhere": late("/late?2000"),
            "early": { "there": true, "quick": true },
            "frozen": "tab_busy",
            "left": { "front": 6, "check": 6, "read": 6, "frozen": 1 },
            "closed": { "tab": false, "alarm": false },
        }),
        "{out:#}"
    );
}
