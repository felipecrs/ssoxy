//! Every built-in site carries a test case (`test` in its file), and the page saved from the
//! site (`tests/fixtures`) meets it: the case says what a good answer is, and the fixture is the
//! last time one was seen. `ssoxy web catalog check` runs the same case against the real site.
use ssoxy_webtools::case::Verdict;
use ssoxy_webtools::page::Page;
use ssoxy_webtools::sites::{Kind, Sites};

/// Each built-in site's saved results page, by id: a site can't join the catalog without one. The
/// query a page was saved for needn't be its case's: a store marks results `related` only when
/// its page says it found nothing, so the case's own query can be a common term that keeps
/// returning results on the real site (Mercado Livre's page was saved for a niche one).
const FIXTURES: &[(&str, &str)] = &[
    ("google", "google-search.html"),
    ("bing", "bing.html"),
    ("duckduckgo", "duckduckgo.html"),
    ("mercadolivre", "mercadolivre.html"),
    ("amazon", "amazon.html"),
    ("aliexpress", "aliexpress.html"),
    ("kabum", "kabum.html"),
    ("magalu", "magalu.html"),
    ("casasbahia", "casasbahia.html"),
    ("shopee", "shopee.html"),
    ("olx", "olx.html"),
    ("facebook_marketplace", "facebook-marketplace.html"),
    ("google_shopping", "google-shopping.html"),
    ("comparemania", "comparemania-booking.html"),
    ("booking", "booking.html"),
    ("booking_stays", "booking-stays.html"),
    ("google_hotels", "google-hotels.html"),
    ("google_flights", "google-flights.html"),
    ("comparemania_promos", "comparemania-promos.html"),
    ("github", "github.html"),
    ("pelando", "pelando.html"),
    ("pelando_store_coupons", "pelando-coupons.html"),
    ("promobit", "promobit.html"),
    ("promobit_store_coupons", "promobit-coupons.html"),
    ("zoom", "zoom.html"),
];

#[test]
fn every_built_in_site_has_a_case_and_a_saved_page() {
    let sites = Sites::built_in().unwrap();
    // A site with only actions searches nothing: it has no case.
    let searching = || sites.iter().filter(|s| s.kind.is_some());
    let mut ids: Vec<_> = searching().map(|s| s.id.as_str()).collect();
    let mut saved: Vec<_> = FIXTURES.iter().map(|(id, _)| *id).collect();
    ids.sort();
    saved.sort();
    assert_eq!(
        ids, saved,
        "add a `test` to the site's file and its page to FIXTURES"
    );
    for s in searching() {
        assert!(s.test.is_some(), "`{}` has no `test`", s.id);
    }
}

#[test]
fn each_saved_page_meets_its_sites_case() {
    let sites = Sites::built_in().unwrap();
    let mut bad = Vec::new();
    for (id, file) in FIXTURES {
        let site = sites.iter().find(|s| s.id == *id).unwrap();
        let case = site.test.as_ref().unwrap();
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/{file}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let url = case.url(site, ssoxy_webtools::check::today()).unwrap();
        let page = Page::from_html(url.as_str(), html);
        let (items, about) = site.read(&page, &case.query).unwrap();
        let verdict: Verdict = case.judge(site, &items, &about);
        eprintln!(
            "{id}: {} results, {} complete (min {}), missing {:?}, page {:?}",
            verdict.results, verdict.complete, case.min, verdict.missing, verdict.page
        );
        if !verdict.good(case) {
            bad.push(format!("{id}: {:?}", verdict.why_not(case)));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// GitHub can report its search page as loaded while its results are still coming, so the entry
/// waits for a result: the filter column alone isn't ready (issue 441).
#[test]
fn github_waits_for_a_result_not_the_filters() {
    let sites = Sites::built_in().unwrap();
    let ready = sites.get(Kind::Site, "github").unwrap().ready.as_deref();
    let html = include_str!("fixtures/github.html");
    let (filters, _) = html
        .split_once("<div data-testid=\"results-list\">")
        .unwrap();
    let is_ready = |html: &str| {
        dom_query::Document::from(html)
            .select(ready.unwrap())
            .exists()
    };
    assert!(is_ready(html) && !is_ready(filters));
}

#[test]
fn googles_own_links_carry_no_token_of_the_session() {
    let sites = Sites::built_in().unwrap();
    for (id, udm) in [("google", "vids"), ("google_shopping", "28")] {
        let clean = sites.iter().find(|s| s.id == id).unwrap().cleaner();
        let link = format!(
            "https://www.google.com/search?sca_esv=f4&udm={udm}&sxsrf=AK:1&q=a+b&sa=X&ved=2a"
        );
        assert_eq!(
            clean(&url::Url::parse(&link).unwrap()),
            Some(format!("https://www.google.com/search?udm={udm}&q=a+b"))
        );
    }
}

/// ADR 0081: Google's first response is a page of scripts with nothing in it that asks for them,
/// so the quiet fetch's empty read would be the answer (`ok`, no results) unless its entry says its
/// pages need rendering.
#[test]
fn google_is_rendered_at_once() {
    let sites = Sites::built_in().unwrap();
    assert!(sites.get(Kind::Search, "google").unwrap().render);
}
