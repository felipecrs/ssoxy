//! The built-in recipes, as ssoxy-webtools' site catalog holds them, against pages saved signed
//! out on 2026-12-04 (headless Chrome, a throwaway profile), and their steps against a scripted
//! tab. No test reaches a site.
use anyhow::{Result, bail};
use jiff::Timestamp;
use ssoxy_actions::guard::{self, Halt, Snapshot};
use ssoxy_actions::list::{self, Item, OPEN};
use ssoxy_actions::log::{Confirmed, Log};
use ssoxy_actions::recipe::{Action, Actions, List, fill_url};
use ssoxy_actions::run::{self, Outcome, Pace, Tab};
use ssoxy_actions::{Job, act};
use std::collections::{BTreeMap, HashMap};
use url::Url;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

/// A site's catalog entry, as far as actions go.
#[derive(serde::Deserialize)]
struct Site {
    #[serde(default)]
    id: String,
    name: String,
    #[serde(default)]
    actions: Actions,
}

/// Reads a site entry and checks each action, as ssoxy-webtools does when it loads its catalog.
fn parse(id: &str, json: &str) -> Result<Site> {
    let mut s: Site = serde_json::from_str(json)?;
    for a in s.actions.values() {
        a.validate()?;
    }
    s.id = id.to_owned();
    Ok(s)
}

/// The site files of ssoxy-webtools' built-in catalog that have actions.
const FILES: [&str; 5] = [
    include_str!("../../webtools/sites/epic.jsonc"),
    include_str!("../../webtools/sites/gog.jsonc"),
    include_str!("../../webtools/sites/indiegala.jsonc"),
    include_str!("../../webtools/sites/luna.jsonc"),
    include_str!("../../webtools/sites/meliuz.jsonc"),
];

/// Their entries that have actions.
fn catalog() -> Vec<serde_json::Value> {
    FILES
        .iter()
        .flat_map(|text| {
            let file: Option<serde_json::Value> =
                jsonc_parser::parse_to_serde_value(text, &Default::default()).unwrap();
            file.unwrap()["sites"].as_array().unwrap().clone()
        })
        .filter(|s| s.get("actions").is_some())
        .collect()
}

fn builtin() -> Vec<Site> {
    catalog()
        .iter()
        .map(|s| parse(s["id"].as_str().unwrap(), &s.to_string()).unwrap())
        .collect()
}

fn site(id: &str) -> Site {
    builtin().into_iter().find(|s| s.id == id).unwrap()
}

/// The GOG entry as a site file would hold it, for tests that break it.
fn gog_entry() -> serde_json::Value {
    catalog().into_iter().find(|s| s["id"] == "gog").unwrap()
}

fn action(id: &str, name: &str) -> Action {
    site(id).actions[name].clone()
}

fn claim(id: &str) -> Action {
    action(id, "claim_free_games")
}

fn snap(url: &str, html: &str) -> Snapshot {
    Snapshot {
        url: Url::parse(url).unwrap(),
        html: html.to_owned(),
    }
}

fn listed(a: &Action, page: &str, html: &str) -> list::Listed {
    let Some(List::Page(l)) = &a.list else {
        panic!("lists from a page")
    };
    list::from_page(a, l, &snap(page, html))
}

fn no_params() -> BTreeMap<String, String> {
    BTreeMap::new()
}

fn params(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn every_builtin_recipe_is_valid() {
    let ids: Vec<String> = builtin().into_iter().map(|s| s.id).collect();
    assert_eq!(ids, ["epic", "gog", "indiegala", "luna", "meliuz"]);
}

#[test]
fn epic_lists_only_what_is_free_now() {
    let a = claim("epic");
    let Some(List::Json(l)) = &a.list else {
        panic!("epic lists from its JSON")
    };
    let body: serde_json::Value = serde_json::from_str(&fixture("epic-promotions.json")).unwrap();
    let now: Timestamp = "2026-12-04T05:00:00Z".parse().unwrap();
    let got = list::from_json(l, &body, now);
    // TerraScape is on promotion at 70% off and the mystery game hasn't started: the recipe's
    // conditions leave both out.
    let titles: Vec<&str> = got.items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles, ["Strange Antiquities"]);
    let i = &got.items[0];
    assert_eq!(
        i.url.as_deref(),
        Some("https://store.epicgames.com/en-US/p/strange-antiquities-e37660")
    );
    assert_eq!(i.until.as_deref(), Some("2026-12-10T16:00:00.000Z"));
    let later: Timestamp = "2026-12-11T00:00:00Z".parse().unwrap();
    assert!(list::from_json(l, &body, later).items.is_empty());
}

#[test]
fn gog_lists_its_giveaway_and_quotes_its_terms() {
    let got = listed(&claim("gog"), GOG_HOME, &fixture("gog-home.html"));
    assert_eq!(got.signed_in, Some(false));
    assert_eq!(got.items.len(), 1);
    let i = &got.items[0];
    assert_eq!(i.title, "Overclocked: A History of Violence");
    assert_eq!(
        i.url.as_deref(),
        Some("https://www.gog.com/en/game/overclocked_a_history_of_violence")
    );
    assert!(
        i.notes
            .as_deref()
            .unwrap()
            .contains("marketing communications")
    );
    assert!(i.until.as_deref().unwrap().contains("left"));
    assert_eq!(i.state, OPEN);
}

#[test]
fn indiegala_lists_its_freebies() {
    let got = listed(
        &claim("indiegala"),
        "https://freebies.indiegala.com/",
        &fixture("indiegala.html"),
    );
    assert_eq!(got.signed_in, Some(false));
    assert_eq!(got.items.len(), 9);
    assert_eq!(got.items[0].title, "My Darkest Witch");
    assert_eq!(
        got.items[0].url.as_deref(),
        Some("https://freebies.indiegala.com/my-darkest-witch")
    );
}

#[test]
fn luna_lists_each_game_once() {
    let got = listed(
        &claim("luna"),
        "https://luna.amazon.com/claims/home",
        &fixture("luna.html"),
    );
    assert_eq!(got.signed_in, Some(false));
    let titles: Vec<&str> = got.items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles.len(), 11, "{titles:?}");
    assert!(titles.contains(&"Bloodshed"));
    assert!(got.items.iter().all(|i| {
        i.url
            .as_deref()
            .unwrap()
            .starts_with("https://luna.amazon.com/claims/")
    }));
}

const MELIUZ_MAGALU: &str = "https://www.meliuz.com.br/desconto/cupom-magazine-luiza";

#[test]
fn meliuz_previews_a_stores_cashback_from_a_param() {
    let a = action("meliuz", "activate_cashback");
    let url = list::url(
        a.list.as_ref().unwrap(),
        &params(&[("store", "cupom-magazine-luiza")]),
    )
    .unwrap();
    assert_eq!(url.as_str(), MELIUZ_MAGALU);
    let got = listed(&a, MELIUZ_MAGALU, &fixture("meliuz-magazine-luiza.html"));
    assert_eq!(got.signed_in, Some(false));
    assert_eq!(got.items.len(), 1);
    let i = &got.items[0];
    assert_eq!(i.state, OPEN);
    assert_eq!(i.notes.as_deref(), Some("Ativar até 10% de cashback"));
    assert!(i.title.contains("Magazine Luiza"), "{}", i.title);

    let amazon = listed(
        &a,
        "https://www.meliuz.com.br/desconto/cupom-desconto-amazon",
        &fixture("meliuz-amazon.html"),
    );
    assert_eq!(amazon.items[0].state, "no_cashback");
}

#[test]
fn a_param_cant_reshape_a_url() {
    let t = "https://www.meliuz.com.br/desconto/{store}";
    for evil in [
        "../../conta",
        "x?redirect=https://evil.example",
        "a/b",
        "x#y",
    ] {
        let u = fill_url(t, &BTreeMap::new(), &params(&[("store", evil)])).unwrap();
        assert_eq!(u.host_str(), Some("www.meliuz.com.br"));
        assert!(u.path().starts_with("/desconto/"), "{u}");
        assert_eq!(u.path().matches('/').count(), 2, "{u}");
        assert!(u.query().is_none() && u.fragment().is_none(), "{u}");
    }
}

#[test]
fn params_are_checked_before_anything_runs() {
    let a = action("meliuz", "activate_cashback");
    assert!(
        a.check_params(&params(&[("store", "cupom-aliexpress")]))
            .is_ok()
    );
    assert!(a.check_params(&no_params()).is_err(), "missing");
    assert!(
        a.check_params(&params(&[("store", "x"), ("other", "y")]))
            .is_err(),
        "unknown"
    );
    assert!(
        a.check_params(&params(&[("store", "a\nb")])).is_err(),
        "control"
    );
    assert!(
        a.check_params(&params(&[("store", "  ")])).is_err(),
        "blank"
    );
    assert!(
        a.check_params(&params(&[("store", &"x".repeat(81))]))
            .is_err(),
        "too long"
    );
}

#[test]
fn the_guards_read_the_saved_pages() {
    let epic = snap(
        "https://store.epicgames.com/en-US/p/strange-antiquities-e37660",
        &fixture("epic-product.html"),
    );
    assert_eq!(guard::check(&claim("epic"), &epic), Some(Halt::Challenge));

    let luna_url = "https://luna.amazon.com/claims/bloodshed-epic/dp/amzn1.pg.item.x";
    let luna = fixture("luna-item.html");
    assert_eq!(
        guard::check(&claim("luna"), &snap(luna_url, &luna)),
        Some(Halt::SignIn)
    );
    // Signed in, the same page still asks to link the Epic account first.
    let signed_in = luna
        .replace("data-a-target=\"sign-in-button\"", "")
        .replace("data-a-target=\"try-prime-button\"", "");
    match guard::check(&claim("luna"), &snap(luna_url, &signed_in)) {
        Some(Halt::Wall(why)) => assert!(why.contains("link"), "{why}"),
        other => panic!("{other:?}"),
    }

    let ig = snap(
        "https://freebies.indiegala.com/my-darkest-witch",
        &fixture("indiegala-product.html"),
    );
    assert_eq!(guard::check(&claim("indiegala"), &ig), Some(Halt::SignIn));

    // Méliuz keeps a hidden sign-up form with a password field on every page: signed in, that
    // alone must not stop an action.
    let meliuz = fixture("meliuz-magazine-luiza.html").replace("id=\"btn-header-login\"", "");
    assert!(meliuz.contains("type=\"password\""));
    assert_eq!(
        guard::check(
            &action("meliuz", "activate_cashback"),
            &snap(MELIUZ_MAGALU, &meliuz)
        ),
        None
    );

    let elsewhere = snap("https://www.amazon.com/prime/signup", "<html></html>");
    assert_eq!(
        guard::check(&claim("luna"), &elsewhere),
        Some(Halt::Offsite)
    );
    let login = snap(
        "https://www.epicgames.com/id/login?redirect=x",
        "<html></html>",
    );
    assert_eq!(guard::check(&claim("epic"), &login), Some(Halt::SignIn));
    let card = snap(
        "https://www.gog.com/en/checkout",
        r#"<html><body><a id="menuUsername"></a><input autocomplete="cc-number"></body></html>"#,
    );
    assert!(matches!(
        guard::check(&claim("gog"), &card),
        Some(Halt::Payment(_))
    ));
    let stripe = snap("https://checkout.stripe.com/c/pay/x", "<html></html>");
    assert!(matches!(
        guard::check(&claim("gog"), &stripe),
        Some(Halt::Payment(_))
    ));
}

/// A tab that serves pages from memory and changes them as they are clicked.
struct FakeTab {
    pages: HashMap<String, String>,
    url: Url,
    frame: Option<(Url, String)>,
    frames: HashMap<String, (String, String)>,
    on_click: fn(&str) -> String,
    /// Where a click sends the tab, if anywhere.
    redirect: Option<&'static str>,
    clicks: Vec<(String, usize)>,
    typed: Vec<(String, usize, String)>,
}

impl FakeTab {
    fn new(pages: &[(&str, String)], on_click: fn(&str) -> String) -> FakeTab {
        FakeTab {
            pages: pages
                .iter()
                .map(|(u, h)| (u.to_string(), h.clone()))
                .collect(),
            url: Url::parse("about:blank").unwrap(),
            frame: None,
            frames: HashMap::new(),
            on_click,
            redirect: None,
            clicks: vec![],
            typed: vec![],
        }
    }
}

impl Tab for FakeTab {
    async fn goto(&mut self, url: &Url) -> Result<()> {
        self.url = url.clone();
        self.frame = None;
        Ok(())
    }
    async fn enter_frame(&mut self, css: &str) -> Result<()> {
        let Some((u, h)) = self.frames.get(css) else {
            bail!("no frame {css}")
        };
        self.frame = Some((Url::parse(u)?, h.clone()));
        Ok(())
    }
    async fn read(&mut self) -> Result<Snapshot> {
        if let Some((u, h)) = &self.frame {
            return Ok(Snapshot {
                url: u.clone(),
                html: h.clone(),
            });
        }
        let html = self
            .pages
            .get(self.url.as_str())
            .cloned()
            .unwrap_or_default();
        Ok(Snapshot {
            url: self.url.clone(),
            html,
        })
    }
    async fn click(&mut self, css: &str, index: usize) -> Result<()> {
        self.clicks.push((css.to_owned(), index));
        let key = self.url.to_string();
        let page = self.pages.get(&key).cloned().unwrap_or_default();
        self.pages.insert(key, (self.on_click)(&page));
        if let Some(to) = self.redirect {
            self.url = Url::parse(to)?;
        }
        Ok(())
    }
    async fn fill(&mut self, css: &str, index: usize, value: &str) -> Result<()> {
        self.typed.push((css.to_owned(), index, value.to_owned()));
        Ok(())
    }
}

const GOG_HOME: &str = "https://www.gog.com/en/";

fn gog_signed_in() -> String {
    fixture("gog-home.html").replace("<main>", "<main><a id=\"menuUsername\">someone</a>")
}

fn gog_item() -> Item {
    listed(&claim("gog"), GOG_HOME, &gog_signed_in())
        .items
        .remove(0)
}

async fn run_gog(tab: &mut FakeTab, pace: &Pace) -> Outcome {
    run::run("GOG", &claim("gog"), &gog_item(), &no_params(), tab, pace).await
}

#[tokio::test(start_paused = true)]
async fn gog_claims_with_one_click_when_signed_in() {
    let mut tab = FakeTab::new(&[(GOG_HOME, gog_signed_in())], |p| {
        p.replace("Add to library", "In library")
    });
    let out = run_gog(&mut tab, &Pace::default()).await;
    assert_eq!(
        out,
        Outcome::Done {
            detail: "done".into()
        }
    );
    assert_eq!(tab.clicks, [("[selenium-id=giveawayButton]".to_owned(), 0)]);
    // Run again: the game is in the library, so nothing is clicked.
    let out = run_gog(&mut tab, &Pace::default()).await;
    assert!(matches!(out, Outcome::Done { detail } if detail.contains("already")));
    assert_eq!(tab.clicks.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn signed_out_hands_over_without_a_click() {
    let mut tab = FakeTab::new(&[(GOG_HOME, fixture("gog-home.html"))], |p| p.to_owned());
    match run_gog(&mut tab, &Pace::default()).await {
        Outcome::NeedsYou { why, url } => {
            assert!(why.contains("sign in"), "{why}");
            assert_eq!(url, GOG_HOME);
        }
        other => panic!("{other:?}"),
    }
    assert!(tab.clicks.is_empty());
}

#[tokio::test(start_paused = true)]
async fn two_matching_buttons_mean_no_click() {
    let twice = gog_signed_in().replace(
        "</main>",
        "<button selenium-id=\"giveawayButton\">Add to library</button></main>",
    );
    let mut tab = FakeTab::new(&[(GOG_HOME, twice)], |p| p.to_owned());
    let out = run_gog(&mut tab, &Pace::default()).await;
    assert!(matches!(out, Outcome::Failed { why } if why.starts_with("2 elements")));
    assert!(tab.clicks.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_button_that_does_nothing_fails_after_the_wait() {
    let mut tab = FakeTab::new(&[(GOG_HOME, gog_signed_in())], |p| p.to_owned());
    let out = run_gog(&mut tab, &Pace::default()).await;
    assert!(matches!(out, Outcome::Failed { why } if why.contains("to go away")));
    assert_eq!(tab.clicks.len(), 1);
}

const EPIC_PAGE: &str = "https://store.epicgames.com/en-US/p/strange-antiquities-e37660";
const EPIC_CHECKOUT: &str = "https://payment-website-pci.ol.epicgames.com/purchase?offers=x";

fn epic_item() -> Item {
    let a = claim("epic");
    let Some(List::Json(l)) = &a.list else {
        panic!()
    };
    let body: serde_json::Value = serde_json::from_str(&fixture("epic-promotions.json")).unwrap();
    list::from_json(l, &body, "2026-12-04T05:00:00Z".parse().unwrap())
        .items
        .remove(0)
}

/// A synthetic signed-in product page: the store's markup isn't readable signed out (Cloudflare
/// turns the headless browser away), so these hooks come from the recipe, not a capture.
fn epic_tab(total: &str) -> FakeTab {
    let product = r#"<html><body><egs-navigation isloggedin="true"></egs-navigation>
        <button data-testid="purchase-cta-button">Get</button>
        <div id="webPurchaseContainer"><iframe src="https://payment-website-pci.ol.epicgames.com/purchase?offers=x"></iframe></div>
        </body></html>"#;
    let checkout = format!(
        r#"<html><body><div class="payment-order-summary"><div class="payment-order-summary__total">
        <span class="payment-price">{total}</span></div></div>
        <button class="payment-order-confirm__btn">Place Order</button></body></html>"#
    );
    let mut tab = FakeTab::new(&[(EPIC_PAGE, product.to_owned())], |p| {
        p.replace(">Get<", ">In Library<")
    });
    tab.frames.insert(
        "#webPurchaseContainer iframe".into(),
        (EPIC_CHECKOUT.into(), checkout),
    );
    tab
}

async fn run_epic(tab: &mut FakeTab) -> Outcome {
    let item = epic_item();
    run::run(
        "Epic Games Store",
        &claim("epic"),
        &item,
        &no_params(),
        tab,
        &Pace::default(),
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn epic_places_an_order_only_at_a_total_of_zero() {
    let mut tab = epic_tab("R$ 0,00");
    assert_eq!(
        run_epic(&mut tab).await,
        Outcome::Done {
            detail: "done".into()
        }
    );
    assert_eq!(tab.clicks.len(), 2, "Get, then Place Order");
    assert_eq!(tab.clicks[1].0, "button");

    let mut tab = epic_tab("R$ 46,99");
    match run_epic(&mut tab).await {
        Outcome::NeedsYou { why, .. } => assert!(why.contains("R$ 46,99"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(tab.clicks.len(), 1, "only Get was clicked");
}

#[tokio::test(start_paused = true)]
async fn meliuz_hands_off_to_the_store() {
    let a = action("meliuz", "activate_cashback");
    let page = fixture("meliuz-magazine-luiza.html").replace("id=\"btn-header-login\"", "");
    let item = listed(&a, MELIUZ_MAGALU, &page).items.remove(0);
    let mut tab = FakeTab::new(&[(MELIUZ_MAGALU, page)], |p| p.to_owned());
    tab.redirect = Some("https://www.magazineluiza.com.br/?partner_id=meliuz");
    let p = params(&[("store", "cupom-magazine-luiza")]);
    let out = run::run("Méliuz", &a, &item, &p, &mut tab, &Pace::default()).await;
    assert_eq!(
        out,
        Outcome::Done {
            detail: "done".into()
        }
    );
    assert_eq!(
        tab.clicks,
        [(".hero-sec__redirect-btn button".to_owned(), 0)]
    );

    // No cashback at the store: nothing is clicked.
    let page = fixture("meliuz-amazon.html").replace("id=\"btn-header-login\"", "");
    let url = "https://www.meliuz.com.br/desconto/amazon";
    let mut tab = FakeTab::new(&[(url, page)], |p| p.to_owned());
    let p = params(&[("store", "amazon")]);
    let out = run::run("Méliuz", &a, &item, &p, &mut tab, &Pace::default()).await;
    assert!(matches!(out, Outcome::Done { detail } if detail.contains("no cashback")));
    assert!(tab.clicks.is_empty());
}

/// A recipe with no list and a typed param, as a site file would hold one.
const SEARCH: &str = r##"{
  "name": "Shop",
  "actions": {
    "save_search": {
      "title": "Save a search",
      "effect": "Adds a saved search to your account.",
      "origins": ["https://shop.test"],
      "params": { "q": { "title": "What to search for", "max_length": 40 } },
      "steps": [
        { "goto": "https://shop.test/searches" },
        { "fill": { "css": "input[name=q]", "value": "{q}" } },
        { "click": { "css": "button", "text": "Save" } },
        { "expect": { "shown": { "css": ".saved", "text": "saved" } } }
      ]
    }
  }
}"##;

#[tokio::test(start_paused = true)]
async fn a_single_action_types_only_its_params_and_never_a_secret() {
    let shop = parse("shop", SEARCH).unwrap();
    let a = &shop.actions["save_search"];
    assert!(a.list.is_none());
    let item = Item::once(a);
    let p = params(&[("q", "ssd nvme 1tb")]);
    let form = r#"<html><body><input name="q"><button>Save</button></body></html>"#;
    let mut tab = FakeTab::new(&[("https://shop.test/searches", form.into())], |p| {
        p.replace("</body>", "<p class=saved>Search saved</p></body>")
    });
    let out = run::run("Shop", a, &item, &p, &mut tab, &Pace::default()).await;
    assert_eq!(
        out,
        Outcome::Done {
            detail: "done".into()
        }
    );
    assert_eq!(
        tab.typed,
        [("input[name=q]".to_owned(), 0, "ssd nvme 1tb".to_owned())]
    );

    for secret in [
        r#"<input name="q" type="password">"#,
        r#"<input name="q" autocomplete="one-time-code">"#,
    ] {
        let form = format!("<html><body>{secret}<button>Save</button></body></html>");
        let mut tab = FakeTab::new(&[("https://shop.test/searches", form)], |p| p.to_owned());
        let out = run::run("Shop", a, &item, &p, &mut tab, &Pace::default()).await;
        assert!(
            matches!(&out, Outcome::NeedsYou { why, .. } if why.contains("nothing was typed")),
            "{out:?}"
        );
        assert!(tab.typed.is_empty() && tab.clicks.is_empty());
    }
}

#[test]
fn recipes_cant_leave_their_origins_or_run_script() {
    let base = gog_entry();
    let edits: [(&str, serde_json::Value); 4] = [
        ("/steps/0/goto", "https://evil.example/{id}".into()),
        ("/steps/0/goto", "https://{id}/".into()),
        ("/origins/0", "http://www.gog.com".into()),
        (
            "/steps/1",
            serde_json::json!({ "eval": "fetch('https://x')" }),
        ),
    ];
    for (at, to) in edits {
        let mut bad = base.clone();
        *bad.pointer_mut(&format!("/actions/claim_free_games{at}"))
            .unwrap() = to.clone();
        assert!(
            parse("gog", &bad.to_string()).is_err(),
            "{at} = {to} should be refused"
        );
    }
    assert!(parse("gog", &base.to_string()).is_ok());

    let search: serde_json::Value = serde_json::from_str(SEARCH).unwrap();
    let edits: [(&str, serde_json::Value); 5] = [
        ("/steps/1/fill/value", "hello".into()),
        ("/steps/1/fill/value", "{password}".into()),
        ("/steps/1/fill/value", "{q} and more".into()),
        ("/limits", serde_json::json!({ "per_day": 500 })),
        ("/limits", serde_json::json!({ "pace_ms": 10 })),
    ];
    for (at, to) in edits {
        let mut bad = search.clone();
        let target = bad.pointer_mut("/actions/save_search").unwrap();
        if at == "/limits" {
            target["limits"] = to.clone();
        } else {
            *target.pointer_mut(at).unwrap() = to.clone();
        }
        assert!(
            parse("shop", &bad.to_string()).is_err(),
            "{at} = {to} should be refused"
        );
    }
    let mut away_first = search.clone();
    away_first["actions"]["save_search"]["steps"][0] = serde_json::json!({ "expect": "away" });
    assert!(parse("shop", &away_first.to_string()).is_err());
}

#[tokio::test(start_paused = true)]
async fn clicks_on_one_site_keep_the_recipes_pace() {
    let pace = Pace::default();
    let started = tokio::time::Instant::now();
    for _ in 0..2 {
        let mut tab = FakeTab::new(&[(GOG_HOME, gog_signed_in())], |p| {
            p.replace("Add to library", "In library")
        });
        run_gog(&mut tab, &pace).await;
    }
    assert!(started.elapsed() >= claim("gog").pace());
}

#[tokio::test(start_paused = true)]
async fn act_logs_each_item_and_stops_at_the_first_that_needs_you() {
    let dir = std::env::temp_dir().join(format!("ssoxy-actions-act-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let log = Log::new(dir.join("actions.jsonl"));
    let gog = site("gog");
    let items = vec![gog_item(), gog_item()];
    let mut tab = FakeTab::new(&[(GOG_HOME, fixture("gog-home.html"))], |p| p.to_owned());
    let job = Job {
        site: &gog.id,
        name: &gog.name,
        action: "claim_free_games",
        recipe: &gog.actions["claim_free_games"],
        params: &no_params(),
        confirmed: Confirmed::Form,
        host: Some("test-host"),
    };
    let out = act(&job, &items, &mut tab, &Pace::default(), &log).await;
    assert!(matches!(out[0].outcome, Outcome::NeedsYou { .. }));
    assert!(matches!(&out[1].outcome, Outcome::Failed { why } if why.contains("earlier item")));
    let logged = std::fs::read_to_string(log.path()).unwrap();
    assert_eq!(logged.lines().count(), 1);
    assert!(logged.contains("\"outcome\":\"needs_you\""));
    assert!(logged.contains("\"host\":\"test-host\""));
    std::fs::remove_dir_all(dir).unwrap();
}

/// What the model reads: each list as `list_actions` returns it, in characters and estimated
/// tokens (characters / 4), against the page's own text, which a page-reading agent would read.
/// Run with `--nocapture` for the numbers in ADR 0019.
#[test]
fn what_the_agent_reads_stays_small() {
    let pages = [
        ("gog", "claim_free_games", GOG_HOME, "gog-home.html"),
        (
            "indiegala",
            "claim_free_games",
            "https://freebies.indiegala.com/",
            "indiegala.html",
        ),
        (
            "luna",
            "claim_free_games",
            "https://luna.amazon.com/claims/home",
            "luna.html",
        ),
        (
            "meliuz",
            "activate_cashback",
            MELIUZ_MAGALU,
            "meliuz-magazine-luiza.html",
        ),
    ];
    for (id, name, url, file) in pages {
        let html = fixture(file);
        let got = listed(&action(id, name), url, &html);
        let json = serde_json::to_string(&got).unwrap();
        let text = list::squash(
            &dom_query::Document::from(html.as_str())
                .select("body")
                .text(),
        );
        println!(
            "{id}: list {} chars (~{} tokens), {} items; page text {} chars (~{} tokens)",
            json.len(),
            json.len() / 4,
            got.items.len(),
            text.len(),
            text.len() / 4
        );
        assert!(json.len() < 6000, "{id}: {}", json.len());
    }
}
