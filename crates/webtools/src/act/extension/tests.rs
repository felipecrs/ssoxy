use super::*;
use crate::actions::run::{Outcome, Tab as _};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};

/// A native host that answers each op from a script, and keeps what it was sent.
struct Fake {
    sent: Mutex<Vec<Value>>,
    answer: Box<dyn Fn(&Value) -> Value + Send + Sync>,
}

impl Fake {
    fn new(answer: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Arc<Fake> {
        Arc::new(Fake {
            sent: Mutex::default(),
            answer: Box::new(answer),
        })
    }

    fn ops(&self) -> Vec<String> {
        let sent = self.sent.lock().unwrap();
        (sent.iter())
            .map(|v| v["op"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    fn sent(&self, op: &str) -> Value {
        let sent = self.sent.lock().unwrap();
        let mut of = sent.iter().filter(|v| v["op"] == op);
        of.next_back().cloned().unwrap_or_default()
    }
}

/// What the native host gives for the extension's `answer`: an error answer (`{code, error}`) is an
/// error, as `ssoxy_extension::act` gives it. The worker types it as it sends it (`reply()` in
/// background.js).
fn answered(mut answer: Value) -> Result<Value> {
    if answer.get("error").is_some() {
        answer["type"] = json!("error");
    }
    ssoxy_extension::answered(answer, "act")
}

impl ActHost for Fake {
    fn act(&self, op: Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + '_>> {
        let answer = (self.answer)(&op);
        self.sent.lock().unwrap().push(op);
        Box::pin(async move { answered(answer) })
    }

    /// Unreachable when the script answers `reachable` with an `error`.
    fn reachable(&self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        let answer = (self.answer)(&json!({ "op": "reachable" }));
        Box::pin(async move {
            match answer["error"].as_str() {
                Some(e) => bail!("{e}"),
                None => Ok(()),
            }
        })
    }
}

const SHOP: &str = "https://shop.test/free";

fn page(html: &str) -> Value {
    json!({ "page": { "url": SHOP, "html": html, "challenges": [] } })
}

/// The answers of a shop page with an "Add" button that reads "Added" once clicked.
fn shop(op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "open" => json!({ "run": 7, "tab": 3 }),
        "goto" => page("<button>Add</button>"),
        "aim" => json!({ "x": 10, "y": 20, "text": "Add", "totals": [] }),
        "click" => json!({ "opened": null }),
        "read" => page("<button>Added</button>"),
        "url" => json!({ "url": SHOP }),
        _ => json!({}),
    }
}

fn recipe(steps: Value) -> crate::actions::recipe::Action {
    serde_json::from_value(json!({
        "title": "Claim",
        "effect": "Adds the game",
        "origins": ["https://shop.test"],
        "steps": steps,
    }))
    .unwrap()
}

async fn run(host: Arc<Fake>, recipe: &crate::actions::recipe::Action) -> Outcome {
    let scope = Scope::new(["shop.test".to_owned()]);
    let paced = Arc::default();
    let mut tab = ExtTab::open(host, &scope, vec!["#cf".into()], paced)
        .await
        .unwrap();
    let params = Default::default();
    let job = crate::actions::Job {
        site: "shop",
        name: "Shop",
        action: "claim",
        recipe,
        params: &params,
        confirmed: crate::actions::log::Confirmed::Form,
        host: None,
        built_in: false,
    };
    let item = crate::actions::list::Item::once(recipe);
    let out = crate::actions::run::run(&job, &item, &mut tab, &|_| Ok(()), &mut None).await;
    tab.close(false).await;
    out
}

fn claim() -> crate::actions::recipe::Action {
    let add = json!({ "css": "button", "text": "add" });
    recipe(json!([
        { "goto": SHOP },
        { "click": add },
        { "expect": { "shown": { "css": "button", "text": "added" } } },
    ]))
}

#[tokio::test]
async fn a_run_reads_aims_and_clicks_through_the_extension() {
    let host = Fake::new(shop);
    let out = run(host.clone(), &claim()).await;
    assert!(matches!(out, Outcome::Done { .. }), "{out:?}");
    // The page is read again right before the click, and after it for `expect`.
    let ops = ["open", "goto", "read", "aim", "click", "read", "close"];
    assert_eq!(host.ops(), ops);
    // ssoxy names the run (ADR 0043); this extension answers with a run of its own, which wins.
    let open = host.sent("open");
    assert_eq!(open["scope"], json!(["shop.test"]));
    assert!(
        (open["run"].as_u64()).is_some_and(|id| (1..1 << 53).contains(&id)),
        "{open}"
    );
    let challenge = format!("{}, #cf", guard::CHALLENGE);
    assert_eq!(
        host.sent("goto"),
        json!({ "op": "goto", "run": 7, "tab": 3, "url": SHOP, "challenge": challenge })
    );
    // The click carries the target as act.rs aims it, and the text the veto passed.
    let target = json!({
        "origins": ["https://shop.test"], "css": "button", "text": "add",
        "zero": null, "row": null,
    });
    assert_eq!(
        host.sent("aim"),
        json!({ "op": "aim", "run": 7, "tab": 3, "target": target })
    );
    assert_eq!(
        host.sent("click"),
        json!({
            "op": "click", "run": 7, "tab": 3, "target": target, "text": "Add",
            "leaves": false,
        })
    );
    assert_eq!(host.sent("close"), json!({ "op": "close", "run": 7 }));
}

#[tokio::test]
async fn a_load_stopped_at_an_unseen_address_is_off_the_sites() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "goto" => json!({ "page": { "url": null, "html": "", "blocked": true } }),
        "url" => json!({ "url": null }),
        _ => shop(op),
    });
    let out = run(host.clone(), &claim()).await;
    let Outcome::NeedsUser { why, .. } = &out else {
        panic!("{out:?}");
    };
    assert!(why.contains("to an address ssoxy can't see"), "{why}");
    assert!(
        !host.ops().contains(&"click".to_owned()),
        "{:?}",
        host.ops()
    );
}

#[tokio::test]
async fn a_click_whose_text_changed_is_not_made() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "click" => json!({ "why": "changed", "text": "Buy now" }),
        _ => shop(op),
    });
    let out = run(host, &claim()).await;
    let Outcome::Failed { why } = &out else {
        panic!("{out:?}");
    };
    assert!(why.contains("changed to \"Buy now\""), "{why}");
}

#[tokio::test]
async fn the_veto_sees_the_aimed_text_before_any_click() {
    // Text that reads as a purchase: the purchase check stops it before the click op.
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "aim" => json!({ "x": 1, "y": 1, "text": "Add for R$ 49,90", "totals": [] }),
        _ => shop(op),
    });
    let out = run(host.clone(), &claim()).await;
    assert!(matches!(out, Outcome::NeedsUser { .. }), "{out:?}");
    assert!(
        !host.ops().contains(&"click".to_owned()),
        "{:?}",
        host.ops()
    );
}

#[tokio::test]
async fn frames_and_opened_tabs_are_read_as_the_extension_names_them() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "frame" => json!({ "frame": 9 }),
        "click" => json!({ "opened": 12 }),
        "read" if op.get("frame").is_some() => json!({ "page": {
            "url": "https://pay.shop.test/x", "html": "<p>in</p>",
            "top": { "url": SHOP, "html": "<iframe class=c></iframe>" },
        }}),
        _ => shop(op),
    });
    let scope = Scope::new(["shop.test".to_owned()]);
    let mut tab = ExtTab::open(host.clone(), &scope, vec![], Arc::default())
        .await
        .unwrap();
    tab.enter_frame("iframe.c").await.unwrap();
    let read = tab.read().await.unwrap();
    assert_eq!(read.url.as_str(), "https://pay.shop.test/x");
    assert_eq!(read.top.unwrap().url.as_str(), SHOP);
    let target = crate::actions::recipe::Target {
        css: "button".into(),
        text: Some("Add".into()),
        in_item: false,
    };
    let origins = [Url::parse("https://shop.test").unwrap()];
    let at = Locate {
        target: &target,
        origins: &origins,
        zero: None,
        row: None,
    };
    assert_eq!(tab.click(&at, &|_| None, false).await.unwrap(), None);
    let aim = host.sent("aim");
    assert_eq!(
        (aim["frame"].clone(), aim["frame_css"].clone()),
        (json!(9), json!("iframe.c"))
    );
    // The tab the click opened is the one read from then on, at its top page.
    tab.read().await.unwrap();
    let read = host.sent("read");
    assert_eq!((read["tab"].clone(), read.get("frame")), (json!(12), None));
    tab.close(true).await;
    assert_eq!(
        host.sent("close"),
        json!({ "op": "close", "run": 7, "keep": 12 })
    );
}

#[tokio::test]
async fn a_frame_gone_from_the_page_leaves_the_top_page_to_read() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "frame" => json!({ "frame": 9 }),
        "read" if op.get("frame").is_some() => {
            json!({ "code": "frame_missing", "error": "the frame is gone" })
        }
        _ => shop(op),
    });
    let scope = Scope::new(["shop.test".to_owned()]);
    let mut tab = ExtTab::open(host.clone(), &scope, vec![], Arc::default())
        .await
        .unwrap();
    tab.enter_frame("iframe.c").await.unwrap();
    let read = tab.read().await.unwrap();
    assert_eq!(read.url.as_str(), SHOP);
    assert!(read.top.is_none());
    // Its frame forgotten: the next read is the top page's own.
    tab.read().await.unwrap();
    assert_eq!(host.sent("read").get("frame"), None);
}

#[tokio::test]
async fn the_extensions_error_is_the_error() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "goto" => {
            json!({ "code": "tab_gone", "error": "the action's tab is gone" })
        }
        _ => shop(op),
    });
    let scope = Scope::new(["shop.test".to_owned()]);
    let mut tab = ExtTab::open(host, &scope, vec![], Arc::default())
        .await
        .unwrap();
    let url = Url::parse(SHOP).unwrap();
    let e = tab.goto(&url).await.err().unwrap();
    assert_eq!(
        e.to_string(),
        "the action's tab in your browser is gone: it was closed, or the action sat idle for 6 \
         minutes. Nothing more was done"
    );
    // Only the code says so, not the words; other errors stay as they are.
    let handed = anyhow::Error::from(ssoxy_extension::ExtensionFailed {
        code: "tab_handed".to_owned(),
        message: "in other words".to_owned(),
        what: "act".to_owned(),
        computer: None,
    });
    assert!(
        ended(handed)
            .to_string()
            .starts_with("the action's page was handed to you")
    );
    let other = anyhow::anyhow!("shop.test did not load");
    assert_eq!(ended(other).to_string(), "shop.test did not load");
}

/// An answer that never came, as the host gives it, or the connection's end as `ssoxy_extension`
/// does.
fn lost() -> Value {
    json!({ "code": "no_answer", "error": "the browser extension did not answer in time" })
}

#[tokio::test]
async fn an_open_whose_answer_was_lost_ends_the_run_it_named() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "open" => lost(),
        _ => json!({}),
    });
    let scope = Scope::new(["shop.test".to_owned()]);
    let e = ExtTab::open(host.clone(), &scope, vec![], Arc::default())
        .await
        .err()
        .expect("no run came");
    // The run the extension may have opened is ended by the id ssoxy gave it, once the error
    // has gone to the caller.
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(host.ops(), ["open", "close"]);
    let named = host.sent("open")["run"].clone();
    assert!(named.as_u64().is_some(), "{named}");
    assert_eq!(host.sent("close"), json!({ "op": "close", "run": named }));
    // Typed: never a hang, and never `other`.
    let f = crate::failure::Failure::of(&e);
    assert_eq!(f.code, ssoxy_core::code::Code::ExtensionNotConnected, "{f}");
    assert!(f.message.contains("did not answer"), "{f}");
}

/// Only an action's step that got no answer is the extension being out of reach: a page read
/// that got none, or whose tab stalled, is `timed_out`, worth calling again.
#[test]
fn a_lost_answer_is_not_a_missing_extension_unless_it_was_an_action() {
    let lost = |what: &str| {
        anyhow::Error::from(ssoxy_extension::ExtensionFailed {
            code: "no_answer".to_owned(),
            message: "the browser extension did not answer in time".to_owned(),
            what: what.to_owned(),
            computer: None,
        })
    };
    let f = crate::failure::Failure::of(&lost("act"));
    assert_eq!(f.code, ssoxy_core::code::Code::ExtensionNotConnected);
    let f = crate::failure::Failure::of(&lost("read the page"));
    assert_eq!(f.code, ssoxy_core::code::Code::TimedOut, "{f}");
    assert_eq!(f.retry_after_s, Some(crate::failure::UNFINISHED_WAIT_S));
    assert!(f.message.contains("did not answer in time"), "{f}");
    // A host that hung up gave no answer either, but nothing ran out of time.
    let gone = anyhow::Error::from(ssoxy_extension::ExtensionFailed {
        code: "no_answer".to_owned(),
        message: "the ssoxy native host closed the connection without answering".to_owned(),
        what: "read the page".to_owned(),
        computer: None,
    });
    let f = crate::failure::Failure::of(&gone);
    assert_eq!(f.code, ssoxy_core::code::Code::Other, "{f}");
}

/// A tab that stalls or is frozen (`read_failed` with the extension's own words for it) is
/// `timed_out` too, and any other failed read stays `other`.
#[test]
fn a_stalled_tab_is_timed_out_and_another_failed_read_is_not() {
    let read = |message: &str| {
        crate::failure::Failure::of(&anyhow::Error::from(ssoxy_extension::ExtensionFailed {
            code: "read_failed".to_owned(),
            message: message.to_owned(),
            what: "read the page".to_owned(),
            computer: None,
        }))
    };
    let shipped = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../extension/extension/background.js"
    ))
    .unwrap();
    for stalled in [
        "the tab didn't answer in time (frozen or busy)",
        "the tab is frozen (in a collapsed group, or by Energy Saver)",
    ] {
        assert!(shipped.contains(stalled), "the extension's words changed");
        let f = read(&format!(
            "could not read shop.test in a background tab: {stalled}"
        ));
        assert_eq!(f.code, ssoxy_core::code::Code::TimedOut, "{f}");
    }
    let f =
        read("could not read shop.test in a background tab: Frame with ID 0 is showing error page");
    assert_eq!(f.code, ssoxy_core::code::Code::Other, "{f}");
}

#[tokio::test]
async fn an_open_the_extension_refused_is_ended_too_and_says_why() {
    // An extension that never opened a run has none to end: the close is harmless.
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "open" => json!({ "code": "bad_request", "error": "an action needs the sites it may use" }),
        _ => json!({}),
    });
    let scope = Scope::new(["shop.test".to_owned()]);
    let e = ExtTab::open(host.clone(), &scope, vec![], Arc::default())
        .await
        .err()
        .unwrap();
    assert!(
        format!("{e:#}").contains("an action needs the sites"),
        "{e:#}"
    );
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(host.ops(), ["open", "close"]);
}

/// The answers of an extension that holds a tab for the user.
fn holds(op: &Value) -> Value {
    match op["op"].as_str().unwrap() {
        "hold" => json!({ "held": true }),
        _ => shop(op),
    }
}

#[tokio::test]
async fn a_run_frees_its_tab_for_the_user_and_says_where_it_is() {
    let host = Fake::new(holds);
    let scope = Scope::new(["shop.test".to_owned()]);
    let tab = ExtTab::open(host.clone(), &scope, vec![], Arc::default())
        .await
        .unwrap();
    let (run, at, url) = tab.hold().await.expect("held");
    assert_eq!((run, at, url.as_str()), (7, 3, SHOP));
    assert_eq!(
        host.sent("hold"),
        json!({ "op": "hold", "run": 7, "tab": 3 })
    );
    tab.close(false).await;
}

#[tokio::test]
async fn an_extension_that_cannot_hold_leaves_the_item_at_needs_user() {
    // Older than the op: it answers `unsupported`, or never says `held`.
    for answer in [
        json!({ "code": "unsupported", "error": "unknown action op: hold" }),
        json!({}),
    ] {
        let host = Fake::new(move |op| match op["op"].as_str().unwrap() {
            "hold" => answer.clone(),
            _ => shop(op),
        });
        let scope = Scope::new(["shop.test".to_owned()]);
        let tab = ExtTab::open(host, &scope, vec![], Arc::default())
            .await
            .unwrap();
        assert!(tab.hold().await.is_none());
        tab.close(false).await;
    }
}

/// What the browser holds for the user is theirs when the wait ends without an answer: it stays
/// open, out of the run, and only a held tab that came back to the run is left to its close.
#[tokio::test]
async fn a_held_tab_is_handed_over_or_left_to_the_run() {
    use crate::act::Acts;
    use crate::browser::{Browser, Via};
    let host = Fake::new(holds);
    let browser = Browser::new(ssoxy_core::config::BrowserKind::Chrome, None, Via::User);
    browser.act_through(host.clone());
    let scope = Scope::new(["shop.test".to_owned()]);
    let tab = browser.tab(Via::User, scope.clone(), vec![]).await.unwrap();
    let held = browser.hold(&tab).await.expect("held");
    // The user went elsewhere: the run ends and the tab stays, as theirs.
    browser.unhold(held).await;
    assert_eq!(
        host.sent("close"),
        json!({ "op": "close", "run": 7, "keep": 3 })
    );
    browser.close_tab(tab, false).await;

    // Answered, and back on the run's site: the tab stays the run's, which ends it.
    let host = Fake::new(holds);
    let browser = Browser::new(ssoxy_core::config::BrowserKind::Chrome, None, Via::User);
    browser.act_through(host.clone());
    let tab = browser.tab(Via::User, scope, vec![]).await.unwrap();
    let held = browser.hold(&tab).await.expect("held");
    browser.forget_hold(held);
    assert!(
        !host.ops().contains(&"close".to_owned()),
        "{:?}",
        host.ops()
    );
    browser.close_tab(tab, false).await;
    assert_eq!(host.sent("close"), json!({ "op": "close", "run": 7 }));
}

/// A recipe whose last click hands the user to the store.
fn hand_off() -> crate::actions::recipe::Action {
    recipe(json!([
        { "goto": SHOP },
        { "click": { "css": "a", "text": "go to the store" } },
        { "expect": "away" },
    ]))
}

#[tokio::test]
async fn a_hand_off_is_done_once_its_click_lands() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "goto" | "read" => page("<a href='https://store.test/'>Go to the store</a>"),
        "aim" => json!({ "x": 1, "y": 1, "text": "Go to the store", "totals": [] }),
        // The tab it opened is the user's: the extension refuses every op on it but `close`.
        "url" => json!({
            "code": "tab_handed",
            "error": "ssoxy handed this tab to the user, so it no longer drives it",
        }),
        _ => shop(op),
    });
    let out = run(host.clone(), &hand_off()).await;
    let Outcome::Done { detail } = &out else {
        panic!("{out:?}");
    };
    assert!(detail.starts_with("handed off:"), "{detail}");
    assert_eq!(
        host.ops(),
        ["open", "goto", "read", "aim", "click", "close"]
    );
    assert_eq!(host.sent("click")["leaves"], true);
}

#[tokio::test]
async fn a_tab_the_page_opens_off_the_sites_is_unknown() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "click" => json!({ "opened": null, "blocked": true, "url": "https://pay.test/card" }),
        _ => shop(op),
    });
    let out = run(host.clone(), &claim()).await;
    let Outcome::Unknown { why, .. } = &out else {
        panic!("{out:?}");
    };
    assert!(why.contains("tried to open https://pay.test/card"), "{why}");
    assert_eq!(
        host.ops(),
        ["open", "goto", "read", "aim", "click", "close"]
    );
}

#[tokio::test]
async fn the_browser_acts_through_the_extension_once_given_its_host() {
    use crate::act::{ActTab, Acts};
    let b = crate::browser::Browser::new(
        ssoxy_core::config::BrowserKind::Chrome,
        None,
        crate::browser::Via::User,
    );
    let host = Fake::new(shop);
    b.act_through(host.clone());
    let scope = Scope::new(["shop.test".to_owned()]);
    let tab = b
        .tab(crate::browser::Via::User, scope, vec![])
        .await
        .unwrap();
    assert!(matches!(tab, ActTab::Extension(_)));
    b.close_tab(tab, false).await;
    assert_eq!(host.ops(), ["open", "close"]);
}

/// The ssoxy extension in a headless Chrome on a throwaway profile, as
/// crates/extension/tests/act.rs loads it: each op goes to `act` in its service worker, as the
/// native host's messages would. It names a host that doesn't exist, so no host starts.
struct Lab {
    mux: ssoxy_cdp::mux::Mux,
    session: String,
    _home: tempfile::TempDir,
}

impl ActHost for Lab {
    fn act(&self, op: Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + '_>> {
        Box::pin(async move {
            let expression = format!("act({op})");
            let params =
                json!({ "expression": expression, "awaitPromise": true, "returnByValue": true });
            let r = self
                .mux
                .call("Runtime.evaluate", params, Some(&self.session), LAB_WAIT);
            answered(r.await?["result"]["value"].clone())
        })
    }

    fn reachable(&self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
}

const LAB_WAIT: Duration = Duration::from_secs(90);

impl Lab {
    async fn start() -> Lab {
        use ssoxy_extension::{EXTENSION_ID, HOST_NAME};
        let home = tempfile::tempdir().unwrap();
        let ext = home.path().join("extension");
        std::fs::create_dir(&ext).unwrap();
        let source =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../extension/extension");
        for file in std::fs::read_dir(source).unwrap() {
            let file = file.unwrap();
            std::fs::copy(file.path(), ext.join(file.file_name())).unwrap();
        }
        let background = std::fs::read_to_string(ext.join("background.js")).unwrap();
        let background = background.replace(HOST_NAME, "io.example.none");
        std::fs::write(ext.join("background.js"), background).unwrap();
        // The user allowed 127.0.0.1 in the popup, and not localhost: the other site.
        let manifest = std::fs::read_to_string(ext.join("manifest.json")).unwrap();
        let mut manifest: Value = serde_json::from_str(&manifest).unwrap();
        manifest["host_permissions"] = json!(["http://127.0.0.1/*"]);
        std::fs::write(ext.join("manifest.json"), manifest.to_string()).unwrap();

        let exe = ssoxy_cdp::executable(ssoxy_core::config::BrowserKind::Chrome).unwrap();
        let flags = ["--headless", "--enable-unsafe-extension-debugging"];
        let mux = ssoxy_cdp::mux::Mux::launch(&exe, &home.path().join("profile"), &flags).unwrap();
        let loaded = mux.call(
            "Extensions.loadUnpacked",
            json!({ "path": ext }),
            None,
            LAB_WAIT,
        );
        assert_eq!(loaded.await.unwrap()["id"], EXTENSION_ID);
        let mut worker = None;
        for _ in 0..50 {
            let targets = mux.call("Target.getTargets", json!({}), None, LAB_WAIT);
            worker = (targets.await.unwrap()["targetInfos"]
                .as_array()
                .unwrap()
                .iter())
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
        let attached = mux.call("Target.attachToTarget", attach, None, LAB_WAIT);
        let session = attached.await.unwrap()["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();
        // Plain evaluates until the worker's script has run: an awaited one that throws before
        // then crashes the worker (crates/extension/tests/act.rs).
        let probe = json!({ "expression": "typeof act === 'function'", "returnByValue": true });
        for _ in 0..50 {
            let r = mux.call("Runtime.evaluate", probe.clone(), Some(&session), LAB_WAIT);
            if r.await.unwrap()["result"]["value"] == true {
                return Lab {
                    mux,
                    session,
                    _home: home,
                };
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the service worker's script never ran");
    }
}

/// Pages on 127.0.0.1 (the action's site, allowed in the extension) and localhost (another
/// site) at the port it gives; every path asked of either goes into `hits`.
async fn lab_site(hits: Arc<Mutex<Vec<String>>>) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let other = format!("http://localhost:{port}");
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let (hits, other) = (hits.clone(), other.clone());
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = c.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.split(' ').nth(1).unwrap_or("/").to_owned();
                hits.lock().unwrap().push(path.clone());
                let body = match path.as_str() {
                    "/" => format!(
                        "<button id=b onclick=\"this.textContent='Added'\">Add</button>\
                         <a id=hand href='{other}/next'>Go to the store</a>\
                         <button id=out onclick=\"window.open('{other}/secret?open')\">Out</button>"
                    ),
                    // A hand-off link that opens a dialog and goes nowhere.
                    "/dialog" => "<a id=hand href=# onclick=\"event.preventDefault(); \
                        document.body.insertAdjacentHTML('beforeend', '<dialog open>Pick</dialog>')\">\
                        Go to the store</a>"
                        .into(),
                    "/covered" => "<button id=b>Add</button>\
                        <div id=veil style='position:fixed;inset:0'></div>"
                        .into(),
                    // A hand-off that leaves only after a while, as one that fetches first.
                    "/later" => format!(
                        "<a id=hand href=# onclick=\"event.preventDefault(); \
                         setTimeout(() => location.href = '{other}/later-store', 3000)\">\
                         Go to the store</a>"
                    ),
                    // A hand-off through a page on the site that sends the tab on by script.
                    "/hop" => "<a id=hand href=/interstitial>Go to the store</a>".into(),
                    "/interstitial" => format!(
                        "<script>setTimeout(() => location.href = '{other}/hopped', 2000)</script>"
                    ),
                    _ => "<h1>Next</h1>".into(),
                };
                let head = match path.as_str() {
                    "/away" => format!(
                        "HTTP/1.1 302 Found\r\nLocation: {other}/secret?redirect\r\n\
                         Content-Length: 0\r\nConnection: close\r\n\r\n"
                    ),
                    _ => format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                         Connection: close\r\n\r\n{body}",
                        body.len()
                    ),
                };
                let _ = c.write_all(head.as_bytes()).await;
            });
        }
    });
    port
}

/// The runner through the real extension (act.js): a click lands, a redirect off the sites
/// and a tab the page opens elsewhere are stopped, a covered element is refused, a hand-off
/// leaves the page to the user, and an ended run says so. Runs only with
/// `SSOXY_REQUIRE_BROWSER` set, as the other real-browser tests do.
#[tokio::test(flavor = "multi_thread")]
async fn runs_through_the_real_extension() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        eprintln!("skipping: set SSOXY_REQUIRE_BROWSER=1 to run the real-browser tests");
        return;
    }
    let hits: Arc<Mutex<Vec<String>>> = Arc::default();
    let port = lab_site(hits.clone()).await;
    let lab = Arc::new(Lab::start().await);
    let base = format!("http://127.0.0.1:{port}");
    let recipe = |steps: Value| -> crate::actions::recipe::Action {
        serde_json::from_value(json!({
            "title": "Claim",
            "effect": "Adds the game",
            "origins": [base],
            "limits": { "pace_ms": 1000 },
            "steps": steps,
        }))
        .unwrap()
    };
    let go = |path: &str| json!({ "goto": format!("{base}{path}") });
    let run = async |steps: Value| {
        let scope = Scope::new(["127.0.0.1".to_owned()]);
        let mut tab = ExtTab::open(lab.clone(), &scope, vec![], Arc::default())
            .await
            .unwrap();
        let (recipe, params) = (recipe(steps), Default::default());
        let job = crate::actions::Job {
            site: "lab",
            name: "Lab",
            action: "claim",
            recipe: &recipe,
            params: &params,
            confirmed: crate::actions::log::Confirmed::Form,
            host: None,
            built_in: false,
        };
        let item = crate::actions::list::Item::once(&recipe);
        let out = crate::actions::run::run(&job, &item, &mut tab, &|_| Ok(()), &mut None).await;
        tab.close(false).await;
        out
    };
    let leaked = || {
        let hits = hits.lock().unwrap();
        hits.iter()
            .filter(|h| h.starts_with("/secret"))
            .cloned()
            .collect::<Vec<_>>()
    };

    let added = json!({ "expect": { "shown": { "css": "#b", "text": "added" } } });
    let out = run(json!([go("/"), { "click": { "css": "#b" } }, added])).await;
    assert!(matches!(out, Outcome::Done { .. }), "{out:?}");

    let out = run(json!([go("/away"), { "click": "#b" }])).await;
    let Outcome::NeedsUser { why, .. } = &out else {
        panic!("{out:?}");
    };
    assert!(
        why.contains("off this action's sites") || why.contains("doesn't act on"),
        "{why}"
    );

    let out = run(json!([go("/"), { "click": "#out" }, added])).await;
    let Outcome::Unknown { why, .. } = &out else {
        panic!("{out:?}");
    };
    assert!(why.contains("tried to open"), "{why}");

    let out = run(json!([go("/covered"), { "click": "#b" }, added])).await;
    let Outcome::NeedsUser { why, .. } = &out else {
        panic!("{out:?}");
    };
    assert!(why.contains("#veil"), "{why}");
    assert_eq!(leaked(), Vec::<String>::new());

    let hand =
        json!([go("/"), { "click": { "css": "#hand", "text": "store" } }, { "expect": "away" }]);
    let out = run(hand).await;
    let Outcome::Done { detail } = &out else {
        panic!("{out:?}");
    };
    assert!(detail.starts_with("handed off:"), "{detail}");
    // The user's tab reached the store.
    for _ in 0..50 {
        if hits.lock().unwrap().iter().any(|h| h == "/next") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(hits.lock().unwrap().iter().any(|h| h == "/next"));

    // A hand-off click that only opens a dialog: the page stayed, so it isn't done. It was
    // clicked, so it isn't `failed` either.
    let hand = json!([
        go("/dialog"),
        { "click": { "css": "#hand", "text": "store" } },
        { "expect": "away" },
    ]);
    let out = run(hand).await;
    let Outcome::Unknown { why, .. } = &out else {
        panic!("{out:?}");
    };
    assert!(why.contains("didn't take the page on"), "{why}");

    // Hand-offs that leave the site late: after a wait, or through a page on it that redirects.
    for (page, store) in [("/later", "/later-store"), ("/hop", "/hopped")] {
        let hand = json!([
            go(page),
            { "click": { "css": "#hand", "text": "store" } },
            { "expect": "away" },
        ]);
        let out = run(hand).await;
        let Outcome::Done { detail } = &out else {
            panic!("{page}: {out:?}");
        };
        assert!(detail.starts_with("handed off:"), "{detail}");
        assert!(hits.lock().unwrap().iter().any(|h| h == store), "{page}");
    }

    // A run that ended under the client: its tab closed, or `idle_ms` passed.
    let scope = Scope::new(["127.0.0.1".to_owned()]);
    let mut tab = ExtTab::open(lab.clone(), &scope, vec![], Arc::default())
        .await
        .unwrap();
    let close = json!({ "op": "close", "run": tab.run });
    assert_eq!(lab.act(close).await.unwrap(), json!({}));
    let e = tab.goto(&Url::parse(&base).unwrap()).await.err().unwrap();
    assert!(e.to_string().contains("is gone: it was closed"), "{e}");
}

/// Waits a little for the host to have been sent `close`, from a task of its own.
async fn closes(sent: impl Fn() -> Vec<Value>) -> Vec<Value> {
    for _ in 0..100 {
        let closes: Vec<Value> = sent().into_iter().filter(|v| v["op"] == "close").collect();
        if !closes.is_empty() {
            return closes;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Vec::new()
}

#[tokio::test]
async fn a_run_dropped_mid_way_ends_and_one_closed_ends_once() {
    let host = Fake::new(shop);
    let scope = Scope::new(["shop.test".to_owned()]);
    let tab = ExtTab::open(host.clone(), &scope, vec![], Arc::default())
        .await
        .unwrap();
    // A cancelled call drops its future, and the tab with it.
    drop(tab);
    let sent = || host.sent.lock().unwrap().clone();
    assert_eq!(closes(sent).await, [json!({ "op": "close", "run": 7 })]);

    let host = Fake::new(shop);
    let tab = ExtTab::open(host.clone(), &scope, vec![], Arc::default())
        .await
        .unwrap();
    tab.close(false).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(host.ops(), ["open", "close"]);
}

/// A host whose `open` answers only once `gate` opens.
#[derive(Default)]
struct Slow {
    gate: tokio::sync::Notify,
    sent: Mutex<Vec<Value>>,
}

impl ActHost for Slow {
    fn act(&self, op: Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + '_>> {
        Box::pin(async move {
            let open = op["op"] == "open";
            self.sent.lock().unwrap().push(op);
            if open {
                self.gate.notified().await;
                return Ok(json!({ "run": 7, "tab": 3 }));
            }
            Ok(json!({}))
        })
    }

    fn reachable(&self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn a_call_cancelled_while_its_run_opens_ends_the_run() {
    let host = Arc::new(Slow::default());
    let scope = Scope::new(["shop.test".to_owned()]);
    let open = ExtTab::open(host.clone(), &scope, vec![], Arc::default());
    // Cancelled before the extension answers; it opens the run all the same.
    let cancelled = tokio::time::timeout(Duration::from_millis(50), open).await;
    assert!(cancelled.is_err());
    host.gate.notify_one();
    let sent = || host.sent.lock().unwrap().clone();
    assert_eq!(closes(sent).await, [json!({ "op": "close", "run": 7 })]);
}

#[tokio::test]
async fn a_host_out_of_reach_is_the_answer_for_the_users_browser() {
    use crate::act::Acts;
    let b = crate::browser::Browser::new(
        ssoxy_core::config::BrowserKind::Chrome,
        None,
        crate::browser::Via::User,
    );
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "reachable" => json!({ "error": "the ssoxy native messaging host is not installed" }),
        _ => shop(op),
    });
    b.act_through(host);
    let e = b.ready(crate::browser::Via::User).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "the ssoxy native messaging host is not installed"
    );
}

#[tokio::test]
async fn a_hand_off_that_stays_on_the_sites_is_unknown_and_leaves_the_tab_to_the_user() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "goto" | "read" => page("<a href='#'>Go to the store</a>"),
        "aim" => json!({ "x": 1, "y": 1, "text": "Go to the store", "totals": [] }),
        "click" => json!({ "opened": null, "stayed": true }),
        _ => shop(op),
    });
    let out = run(host.clone(), &hand_off()).await;
    let Outcome::Unknown { why, .. } = &out else {
        panic!("{out:?}");
    };
    assert!(why.contains("didn't take the page on"), "{why}");
    assert_eq!(
        host.ops(),
        ["open", "goto", "read", "aim", "click", "close"]
    );
}

/// What an outcome says it is, in the words the agent reads.
fn said(out: &Outcome) -> Value {
    serde_json::to_value(out).unwrap()
}

/// A click that the extension may have made, with no good answer: the host's timeout, the script
/// that ran past `RUN_MS` (older and newer extensions answer `failed` alike), the run's tab gone,
/// what the extension refuses after its click (a tab the page opened by itself, a `mailto:`
/// popup) and an answer that makes no sense. None of them says the click didn't happen.
#[tokio::test]
async fn a_click_with_no_good_answer_is_unknown_and_not_failed() {
    let late = "the tab didn't answer in time (frozen or busy)";
    for answer in [
        lost(),
        json!({ "code": "failed", "error": late }),
        json!({ "code": "tab_gone", "error": "the action's tab is gone" }),
        json!({ "code": "tab_unguarded", "error": "the page opened a tab ssoxy could not guard" }),
        json!({ "code": "not_a_web_page", "error": "the page tried to open mailto:a@shop.test" }),
        json!({ "opened": "a tab" }),
    ] {
        let answer_of = answer.clone();
        let host = Fake::new(move |op| match op["op"].as_str().unwrap() {
            "click" => answer_of.clone(),
            _ => shop(op),
        });
        let out = said(&run(host, &claim()).await);
        assert_eq!(out["outcome"], "unknown", "{answer}: {out}");
        assert_eq!(out["page"], SHOP, "{answer}: {out}");
        let why = out["why"].as_str().unwrap();
        assert!(why.contains("read the page"), "{answer}: {why}");
    }
}

/// The click was made, and then the read that would have said what it did broke: what it did is
/// not known.
#[tokio::test]
async fn a_step_that_breaks_after_a_click_is_unknown() {
    let clicked = Arc::new(AtomicBool::new(false));
    let seen = clicked.clone();
    let host = Fake::new(move |op| match op["op"].as_str().unwrap() {
        "click" => {
            seen.store(true, Ordering::Relaxed);
            json!({ "opened": null })
        }
        "read" if seen.load(Ordering::Relaxed) => {
            json!({ "code": "failed", "error": "the tab didn't answer in time (frozen or busy)" })
        }
        _ => shop(op),
    });
    let out = said(&run(host, &claim()).await);
    assert!(clicked.load(Ordering::Relaxed));
    assert_eq!(out["outcome"], "unknown", "{out}");
}

/// Nothing was sent: the aim failed, or the extension refused the click before it.
#[tokio::test]
async fn a_click_that_was_never_sent_is_failed() {
    let late = "the tab didn't answer in time (frozen or busy)";
    for (op, code) in [("aim", "failed"), ("click", "tab_handed")] {
        let host = Fake::new(move |o| match o["op"].as_str().unwrap() {
            x if x == op => json!({ "code": code, "error": late }),
            _ => shop(o),
        });
        let out = said(&run(host, &claim()).await);
        assert_eq!(out["outcome"], "failed", "{op} {code}: {out}");
    }
}

/// A hand-off whose answer never came may have given the page to the user: its tab stays open.
#[tokio::test]
async fn a_hand_off_with_no_answer_keeps_the_tab_for_the_user() {
    let host = Fake::new(|op| match op["op"].as_str().unwrap() {
        "click" => lost(),
        _ => shop(op),
    });
    let scope = Scope::new(["shop.test".to_owned()]);
    let mut tab = ExtTab::open(host, &scope, vec![], Arc::default())
        .await
        .unwrap();
    let target = crate::actions::recipe::Target {
        css: "button".into(),
        text: Some("Add".into()),
        in_item: false,
    };
    let origins = [Url::parse("https://shop.test").unwrap()];
    let at = Locate {
        target: &target,
        origins: &origins,
        zero: None,
        row: None,
    };
    assert!(tab.click(&at, &|_| None, true).await.is_err());
    assert!(tab.handed());
}
