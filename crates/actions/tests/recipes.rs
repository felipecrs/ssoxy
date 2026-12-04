//! The built-in recipes against pages saved signed out on 2026-12-04 (headless Chrome, a throwaway
//! profile), and their steps against a scripted tab. No test reaches a store.
use anyhow::{Result, bail};
use jiff::Timestamp;
use ssoxy_actions::guard::{self, Halt, Snapshot};
use ssoxy_actions::list::{self, Item, State};
use ssoxy_actions::log::{Confirmed, Log};
use ssoxy_actions::recipe::{Action, List};
use ssoxy_actions::run::{self, Outcome, Pace, Tab};
use ssoxy_actions::{Site, act, builtin, parse};
use std::collections::HashMap;
use url::Url;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn site(id: &str) -> Site {
    builtin().into_iter().find(|s| s.id == id).unwrap()
}

fn claim(id: &str) -> Action {
    site(id).actions["claim_free_games"].clone()
}

fn snap(url: &str, html: &str) -> Snapshot {
    Snapshot {
        url: Url::parse(url).unwrap(),
        html: html.to_owned(),
    }
}

fn listed(id: &str, page: &str, html: &str) -> list::Listed {
    let a = claim(id);
    let List::Page(l) = &a.list else {
        panic!("{id} lists from a page")
    };
    list::from_page(&a, l, &snap(page, html))
}

#[test]
fn every_builtin_recipe_is_valid() {
    let ids: Vec<String> = builtin().into_iter().map(|s| s.id).collect();
    assert_eq!(ids, ["epic", "gog", "indiegala", "luna"]);
}

#[test]
fn epic_lists_only_what_is_free_now() {
    let a = claim("epic");
    let List::Json(l) = &a.list else {
        panic!("epic lists from its JSON")
    };
    let body: serde_json::Value = serde_json::from_str(&fixture("epic-promotions.json")).unwrap();
    let now: Timestamp = "2026-12-04T05:00:00Z".parse().unwrap();
    let got = list::from_json(l, &body, now);
    // TerraScape is on promotion at 70% off and the mystery game hasn't started: neither is free.
    let titles: Vec<&str> = got.items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles, ["Strange Antiquities"]);
    let i = &got.items[0];
    assert_eq!(
        i.url,
        "https://store.epicgames.com/en-US/p/strange-antiquities-e37660"
    );
    assert_eq!(i.until.as_deref(), Some("2026-12-10T16:00:00.000Z"));
    let later: Timestamp = "2026-12-11T00:00:00Z".parse().unwrap();
    assert!(list::from_json(l, &body, later).items.is_empty());
}

#[test]
fn gog_lists_its_giveaway_and_quotes_its_terms() {
    let got = listed("gog", "https://www.gog.com/en/", &fixture("gog-home.html"));
    assert_eq!(got.signed_in, Some(false));
    assert_eq!(got.items.len(), 1);
    let i = &got.items[0];
    assert_eq!(i.title, "Overclocked: A History of Violence");
    assert_eq!(
        i.url,
        "https://www.gog.com/en/game/overclocked_a_history_of_violence"
    );
    assert!(
        i.terms
            .as_deref()
            .unwrap()
            .contains("marketing communications")
    );
    assert!(i.until.as_deref().unwrap().contains("left"));
    assert_eq!(i.state, State::Open);
}

#[test]
fn indiegala_lists_its_freebies() {
    let got = listed(
        "indiegala",
        "https://freebies.indiegala.com/",
        &fixture("indiegala.html"),
    );
    assert_eq!(got.signed_in, Some(false));
    assert_eq!(got.items.len(), 9);
    assert_eq!(got.items[0].title, "My Darkest Witch");
    assert_eq!(
        got.items[0].url,
        "https://freebies.indiegala.com/my-darkest-witch"
    );
}

#[test]
fn luna_lists_each_game_once() {
    let got = listed(
        "luna",
        "https://luna.amazon.com/claims/home",
        &fixture("luna.html"),
    );
    assert_eq!(got.signed_in, Some(false));
    let titles: Vec<&str> = got.items.iter().map(|i| i.title.as_str()).collect();
    assert_eq!(titles.len(), 11, "{titles:?}");
    assert!(titles.contains(&"Bloodshed"));
    assert!(
        got.items
            .iter()
            .all(|i| i.url.starts_with("https://luna.amazon.com/claims/"))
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
}

/// A tab that serves pages from memory and changes them as they are clicked.
struct FakeTab {
    pages: HashMap<String, String>,
    url: Url,
    frame: Option<(Url, String)>,
    frames: HashMap<String, (String, String)>,
    on_click: fn(&str) -> String,
    clicks: Vec<(String, usize)>,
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
            clicks: vec![],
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
        Ok(())
    }
}

const GOG_HOME: &str = "https://www.gog.com/en/";

fn gog_signed_in() -> String {
    fixture("gog-home.html").replace("<main>", "<main><a id=\"menuUsername\">someone</a>")
}

fn gog_item() -> Item {
    listed("gog", GOG_HOME, &gog_signed_in()).items.remove(0)
}

#[tokio::test(start_paused = true)]
async fn gog_claims_with_one_click_when_signed_in() {
    let mut tab = FakeTab::new(&[(GOG_HOME, gog_signed_in())], |p| {
        p.replace("Add to library", "In library")
    });
    let out = run::run(
        "GOG",
        &claim("gog"),
        &gog_item(),
        &mut tab,
        &Pace::default(),
    )
    .await;
    assert_eq!(
        out,
        Outcome::Done {
            detail: "done".into()
        }
    );
    assert_eq!(tab.clicks, [("[selenium-id=giveawayButton]".to_owned(), 0)]);
    // Run again: the game is in the library, so nothing is clicked.
    let out = run::run(
        "GOG",
        &claim("gog"),
        &gog_item(),
        &mut tab,
        &Pace::default(),
    )
    .await;
    assert!(matches!(out, Outcome::Done { detail } if detail.contains("already")));
    assert_eq!(tab.clicks.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn signed_out_hands_over_without_a_click() {
    let mut tab = FakeTab::new(&[(GOG_HOME, fixture("gog-home.html"))], |p| p.to_owned());
    let out = run::run(
        "GOG",
        &claim("gog"),
        &gog_item(),
        &mut tab,
        &Pace::default(),
    )
    .await;
    match out {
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
    let out = run::run(
        "GOG",
        &claim("gog"),
        &gog_item(),
        &mut tab,
        &Pace::default(),
    )
    .await;
    assert!(matches!(out, Outcome::Failed { why } if why.starts_with("2 elements")));
    assert!(tab.clicks.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_button_that_does_nothing_fails_after_the_wait() {
    let mut tab = FakeTab::new(&[(GOG_HOME, gog_signed_in())], |p| p.to_owned());
    let out = run::run(
        "GOG",
        &claim("gog"),
        &gog_item(),
        &mut tab,
        &Pace::default(),
    )
    .await;
    assert!(matches!(out, Outcome::Failed { why } if why.contains("to go away")));
    assert_eq!(tab.clicks.len(), 1);
}

const EPIC_PAGE: &str = "https://store.epicgames.com/en-US/p/strange-antiquities-e37660";
const EPIC_CHECKOUT: &str = "https://payment-website-pci.ol.epicgames.com/purchase?offers=x";

fn epic_item() -> Item {
    let a = claim("epic");
    let List::Json(l) = &a.list else { panic!() };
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

#[tokio::test(start_paused = true)]
async fn epic_places_a_free_order_and_checks_the_library() {
    let mut tab = epic_tab("R$ 0,00");
    let out = run::run(
        "Epic Games Store",
        &claim("epic"),
        &epic_item(),
        &mut tab,
        &Pace::default(),
    )
    .await;
    assert_eq!(
        out,
        Outcome::Done {
            detail: "done".into()
        }
    );
    assert_eq!(tab.clicks.len(), 2, "Get, then Place Order");
    assert_eq!(tab.clicks[1].0, "button");
}

#[tokio::test(start_paused = true)]
async fn epic_never_places_an_order_with_a_price() {
    let mut tab = epic_tab("R$ 46,99");
    let out = run::run(
        "Epic Games Store",
        &claim("epic"),
        &epic_item(),
        &mut tab,
        &Pace::default(),
    )
    .await;
    match out {
        Outcome::NeedsYou { why, .. } => assert!(why.contains("R$ 46,99"), "{why}"),
        other => panic!("{other:?}"),
    }
    assert_eq!(tab.clicks.len(), 1, "only Get was clicked");
}

#[tokio::test(start_paused = true)]
async fn clicks_on_one_site_keep_a_persons_pace() {
    let pace = Pace::default();
    let started = tokio::time::Instant::now();
    for _ in 0..2 {
        let mut tab = FakeTab::new(&[(GOG_HOME, gog_signed_in())], |p| {
            p.replace("Add to library", "In library")
        });
        run::run("GOG", &claim("gog"), &gog_item(), &mut tab, &pace).await;
    }
    assert!(started.elapsed() >= run::CLICK_PACE);
}

#[test]
fn recipes_cant_leave_their_origins_or_run_script() {
    let base: serde_json::Value =
        serde_json::from_str(include_str!("../recipes/gog.json")).unwrap();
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
}

#[tokio::test(start_paused = true)]
async fn act_logs_each_item_and_stops_at_the_first_that_needs_you() {
    let dir = std::env::temp_dir().join(format!("ssoxy-actions-act-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let log = Log::new(dir.join("actions.jsonl"));
    let gog = site("gog");
    let items = vec![gog_item(), gog_item()];
    let mut tab = FakeTab::new(&[(GOG_HOME, fixture("gog-home.html"))], |p| p.to_owned());
    let out = act(
        &gog,
        "claim_free_games",
        &items,
        &mut tab,
        &Pace::default(),
        &log,
        Confirmed::Form,
        Some("test-host"),
    )
    .await;
    assert!(matches!(out[0].outcome, Outcome::NeedsYou { .. }));
    assert!(matches!(&out[1].outcome, Outcome::Failed { why } if why.contains("earlier item")));
    let logged = std::fs::read_to_string(log.path()).unwrap();
    assert_eq!(logged.lines().count(), 1);
    assert!(logged.contains("\"outcome\":\"needs_you\""));
    assert!(logged.contains("\"host\":\"test-host\""));
    std::fs::remove_dir_all(dir).unwrap();
}
