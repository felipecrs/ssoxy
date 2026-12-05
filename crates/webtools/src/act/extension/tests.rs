use super::*;
use crate::actions::run::{Outcome, Tab as _};
use serde_json::json;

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

impl ActHost for Fake {
    fn act(&self, op: Value) -> Pin<Box<dyn Future<Output = Result<Value>> + Send + '_>> {
        let answer = (self.answer)(&op);
        self.sent.lock().unwrap().push(op);
        Box::pin(async move { Ok(answer) })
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
        login: None,
    };
    let item = crate::actions::list::Item::once(recipe);
    let out = crate::actions::run::run(&job, &item, &mut tab, &|_| Ok(())).await;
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
    assert_eq!(
        host.sent("open"),
        json!({ "op": "open", "scope": ["shop.test"] })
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
    let Outcome::NeedsYou { why, .. } = &out else {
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
    assert!(matches!(out, Outcome::NeedsYou { .. }), "{out:?}");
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
        "read" if op.get("frame").is_some() => json!({ "error": "the frame is gone" }),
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
        "goto" => json!({ "error": "the action's tab is gone" }),
        _ => shop(op),
    });
    let scope = Scope::new(["shop.test".to_owned()]);
    let mut tab = ExtTab::open(host, &scope, vec![], Arc::default())
        .await
        .unwrap();
    let url = Url::parse(SHOP).unwrap();
    let e = tab.goto(&url).await.err().unwrap();
    assert_eq!(e.to_string(), "the action's tab is gone");
}

#[tokio::test]
async fn the_browser_acts_through_the_extension_once_given_its_host() {
    use crate::act::{ActTab, Acts};
    let b = crate::browser::Browser::new(ssoxy_core::config::BrowserKind::Chrome, None, true);
    let host = Fake::new(shop);
    b.act_through(host.clone());
    // No DevTools at all: nothing to say about it, and the run's tab is the extension's.
    assert_eq!(Acts::no_devtools(&*b), None);
    let scope = Scope::new(["shop.test".to_owned()]);
    let tab = b
        .tab(crate::browser::Via::User, scope, vec![])
        .await
        .unwrap();
    assert!(matches!(tab, ActTab::Extension(_)));
    b.close_tab(tab, false).await;
    assert_eq!(host.ops(), ["open", "close"]);
}
