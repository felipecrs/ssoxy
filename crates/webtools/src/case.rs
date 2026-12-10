//! A site's test case, in its file: the sample query `ssoxy web catalog check` runs, and what a good
//! answer to it looks like (docs/adr/0034-site-checks.md). Data, like the rest of the site.
use crate::dom;
use crate::sites::{ARTICLE, Item, Items, Journey, Kind, PRODUCT, Site, Trip, hidden};
use anyhow::{Context, Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;
use url::Url;

/// The most results a case may ask for: a results page lists a few dozen.
const MIN_MAX: usize = 100;
/// The longest sample query.
const QUERY_MAX: usize = 64;
/// A `stay`'s sample trip: the first night this many days from today, for two nights, two adults.
const STAY_IN_DAYS: i64 = 30;
const STAY_NIGHTS: i64 = 2;
const STAY_ADULTS: u8 = 2;
/// A `flight`'s sample journey: one way, this many days from today, for one adult.
const FLIGHT_IN_DAYS: i64 = 30;

/// What a good answer to a sample query looks like.
#[derive(Debug, Deserialize, JsonSchema)]
#[schemars(deny_unknown_fields)]
pub struct Case {
    /// What to search for: a place for a `stay`, a store's name for a `cashback` site, two airport
    /// codes (`GRU LIS`) for a `flight`. A `promo` site has no query.
    #[serde(default)]
    pub query: String,
    /// The fewest results a good answer has that carry every field in `fields`. Default: 1.
    #[serde(default = "one")]
    pub min: usize,
    /// The fields those results have: `title`, `url`, `price`... A `url` is an http(s) address and
    /// a price an amount above 0; any other field is any text.
    pub fields: Vec<String>,
    /// Fields of the page itself that a good answer has, as the site's `page` reads them.
    #[serde(default)]
    pub page: Vec<String>,
}

fn one() -> usize {
    1
}

/// What a results page held, against a [`Case`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    /// The results the page listed, those a store marked `related` aside: the products it shows
    /// when it found nothing for the query.
    pub results: usize,
    /// How many of them have every field the case names.
    pub complete: usize,
    /// For each field, how many results lack it.
    pub missing: BTreeMap<String, usize>,
    /// The page fields the case names that the page lacks.
    pub page: Vec<String>,
    /// Results the page lists as related, not as matches.
    pub related: usize,
}

impl Case {
    /// Catches a case that could never pass or never fail: an empty query, a field the site
    /// doesn't read.
    pub(crate) fn check(&self, site: &Site) -> Result<()> {
        let promo = site.kind == Some(Kind::Promo);
        if promo != self.query.is_empty() || self.query.chars().count() > QUERY_MAX {
            bail!(match promo {
                true => "a `promo` site takes no `query`".to_owned(),
                false => format!(
                    "`query` is 1 to {QUERY_MAX} characters, not {:?}",
                    self.query
                ),
            });
        }
        if self.query.chars().any(hidden) {
            bail!(
                "`query` has a control or invisible character: {:?}",
                self.query
            );
        }
        if site.kind == Some(Kind::Flight) {
            self.journey(jiff::civil::date(2030, 1, 1))
                .context("a `flight`'s `query` is its two airport codes, such as \"GRU LIS\"")?;
        }
        if !(1..=MIN_MAX).contains(&self.min) {
            bail!("`min` is 1 to {MIN_MAX}, not {}", self.min);
        }
        if self.fields.is_empty() {
            bail!("`fields` names the fields each result has, such as [\"title\", \"url\"]");
        }
        let (Some(kind), Some(items)) = (site.kind, &site.each) else {
            bail!("a site with only actions has nothing to search, so no `test`");
        };
        let usual: &[(&str, &[&str])] = match (items, kind) {
            (Items::Schema(_), Kind::Shop) => PRODUCT,
            (Items::Schema(_), Kind::Search | Kind::Site) => ARTICLE,
            _ => &[],
        };
        for f in &self.fields {
            if !site.fields.contains_key(f) && !usual.iter().any(|(k, _)| k == f) {
                bail!("`fields` names `{f}`, which the site's `fields` doesn't read");
            }
        }
        for f in &self.page {
            if !site.page.contains_key(f) {
                bail!("`page` names `{f}`, which the site's `page` doesn't read");
            }
        }
        Ok(())
    }

    /// The trip a `stay` site's case searches, counting from `today`.
    pub fn trip(&self, today: jiff::civil::Date) -> Result<Trip> {
        let first = today.checked_add(jiff::Span::new().days(STAY_IN_DAYS))?;
        let last = first.checked_add(jiff::Span::new().days(STAY_NIGHTS))?;
        Ok(Trip::new(first, last, STAY_ADULTS))
    }

    /// The one way journey a `flight` site's case searches, counting from `today`.
    fn journey(&self, today: jiff::civil::Date) -> Result<Journey> {
        let (from, to) = self.query.split_once(' ').context("two airport codes")?;
        let depart = today.checked_add(jiff::Span::new().days(FLIGHT_IN_DAYS))?;
        crate::tools::journey(from, to, &depart.to_string(), None, 1)
    }

    /// The results page `site`'s case searches, counting from `today`.
    pub fn url(&self, site: &Site, today: jiff::civil::Date) -> Result<Url> {
        match site.kind {
            Some(Kind::Stay) => site.stay_url(&self.query, &self.trip(today)?),
            Some(Kind::Flight) => (site.flight_url(&self.journey(today)?)?)
                .context("a one way search needs no return address"),
            _ => site.url(&self.query, 1),
        }
    }

    /// `items` and the page's own fields `about`, as `site` read them, against this case.
    pub fn judge(&self, site: &Site, items: &[Item], about: &Item) -> Verdict {
        let mut v = Verdict::default();
        for item in items {
            if item.contains_key("related") {
                v.related += 1;
                continue;
            }
            v.results += 1;
            let mut complete = true;
            for f in &self.fields {
                if !has(site, f, item.get(f)) {
                    *v.missing.entry(f.clone()).or_default() += 1;
                    complete = false;
                }
            }
            v.complete += usize::from(complete);
        }
        v.page = (self.page.iter())
            .filter(|f| !has(site, f, about.get(*f)))
            .cloned()
            .collect();
        v
    }
}

impl Verdict {
    /// Whether `case` is met.
    pub fn good(&self, case: &Case) -> bool {
        self.complete >= case.min && self.page.is_empty()
    }

    /// Why `case` isn't met, as a sentence, with the code that names it; `None` when it is.
    pub fn why_not(&self, case: &Case) -> Option<(&'static str, String)> {
        let (found, min) = (self.results, case.min);
        if self.good(case) {
            return None;
        }
        let list = |names: &[String]| {
            let names: Vec<_> = names.iter().map(|n| format!("`{n}`")).collect();
            names.join(", ")
        };
        let plural = |n: usize| if n == 1 { "result" } else { "results" };
        Some(if found == 0 && self.related > 0 {
            (
                "no_match",
                format!(
                    "the site found nothing for the sample query and listed {} other {}",
                    self.related,
                    plural(self.related)
                ),
            )
        } else if found == 0 {
            (
                "no_results",
                format!("the page loaded and listed no results; at least {min} expected"),
            )
        } else if self.complete < min {
            let lacking: Vec<String> = (self.missing.iter())
                .map(|(f, n)| format!("`{f}` on {n}"))
                .collect();
            (
                "missing_fields",
                format!(
                    "the page listed {found} {}, {} with every field ({}); at least {min} \
                     expected. Missing: {}",
                    plural(found),
                    self.complete,
                    list(&case.fields),
                    lacking.join(", ")
                ),
            )
        } else {
            (
                "missing_page_fields",
                format!("the page lacks {}", list(&self.page)),
            )
        })
    }
}

/// Whether result field `name` holds what its name says: an address for `url`, an amount above 0
/// for a price, any text otherwise.
fn has(site: &Site, name: &str, value: Option<&String>) -> bool {
    let Some(v) = value.map(|v| v.trim()).filter(|v| !v.is_empty()) else {
        return false;
    };
    match name {
        "url" => Url::parse(v).is_ok_and(|u| matches!(u.scheme(), "http" | "https")),
        "price" | "card_price" | "was_price" | "total" => {
            dom::money(v, site.style()).is_some_and(|(n, _)| n > 0.0)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sites::Sites;

    fn sites(case: &str) -> Sites {
        let json = format!(
            r#"{{"entries": [{{
                "id": "x", "name": "X", "kind": "shop", "url": "https://x.test/?q={{query}}",
                "currency": "BRL", "each": "li",
                "fields": {{ "title": "a", "url": {{ "css": "a", "attr": "href" }}, "price": "b" }},
                "page": {{ "store": "h1" }},
                "test": {case}
            }}]}}"#
        );
        Sites::parse(&json).unwrap()
    }

    fn item(pairs: &[(&str, &str)]) -> Item {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// Every price field, as results name them, holds an amount above 0.
    #[test]
    fn a_price_field_needs_an_amount_above_zero() {
        let all = sites(r#"{ "query": "x", "fields": ["title"] }"#);
        let site = all.iter().next().unwrap();
        for name in ["price", "card_price", "was_price", "total"] {
            let has = |v: &str| has(site, name, Some(&v.to_owned()));
            assert!(has("R$ 9,99"), "{name}");
            assert!(!has("R$ 0,00"), "{name}");
            assert!(!has("free"), "{name}");
        }
    }

    #[test]
    fn a_flight_names_two_airports_and_a_promo_no_query() {
        let parse = |kind: &str, url: &str, case: &str| {
            Sites::parse(&format!(
                r#"{{"entries": [{{"id": "x", "name": "X", "kind": "{kind}", "url": "{url}",
                    "each": "li", "fields": {{ "title": "a" }}, "test": {case}}}]}}"#
            ))
        };
        let flight = "https://x.test/?f={from}&t={to}&d={depart}";
        let ok = parse(
            "flight",
            flight,
            r#"{ "query": "GRU LIS", "fields": ["title"] }"#,
        )
        .unwrap();
        let site = ok.iter().next().unwrap();
        let url = site
            .test
            .as_ref()
            .unwrap()
            .url(site, jiff::civil::date(2027, 1, 1));
        assert_eq!(
            url.unwrap().as_str(),
            "https://x.test/?f=GRU&t=LIS&d=2027-01-31"
        );
        for bad in ["GRU", "GRU LISBON", "gr1 LIS"] {
            let case = format!(r#"{{ "query": "{bad}", "fields": ["title"] }}"#);
            let e = format!("{:#}", parse("flight", flight, &case).unwrap_err());
            assert!(e.contains("two airport codes"), "{bad}: {e}");
        }
        let promo = r#"{ "fields": ["title"] }"#;
        assert!(parse("promo", "https://x.test/", promo).is_ok());
        let case = r#"{ "query": "x", "fields": ["title"] }"#;
        let e = format!("{:#}", parse("promo", "https://x.test/", case).unwrap_err());
        assert!(e.contains("takes no `query`"), "{e}");
    }

    #[test]
    fn a_case_must_be_one_the_site_can_meet() {
        let bad = |case: &str, says: &str| {
            let json = format!(
                r#"{{"entries": [{{
                    "id": "x", "name": "X", "kind": "shop", "url": "https://x.test/?q={{query}}",
                    "each": "li", "fields": {{ "title": "a" }}, "test": {case}
                }}]}}"#
            );
            let e = format!("{:#}", Sites::parse(&json).unwrap_err());
            assert!(e.contains(says), "{e}");
        };
        bad(r#"{ "query": "", "fields": ["title"] }"#, "`query` is 1 to");
        bad(
            r#"{ "query": "x", "min": 0, "fields": ["title"] }"#,
            "`min` is 1 to",
        );
        bad(
            r#"{ "query": "x", "fields": [] }"#,
            "`fields` names the fields",
        );
        bad(
            r#"{ "query": "x", "fields": ["price"] }"#,
            "`price`, which the site's `fields`",
        );
        bad(
            r#"{ "query": "x", "fields": ["title"], "page": ["store"] }"#,
            "`store`, which the site's `page`",
        );
        // A key this version doesn't know is skipped with a warning, as everywhere in the catalog.
        let warned = sites(r#"{ "query": "x", "fields": ["title"], "trip": {} }"#);
        assert!(
            warned.warnings().iter().any(|w| w.contains("test.trip`")),
            "{:?}",
            warned.warnings()
        );
    }

    #[test]
    fn a_good_answer_has_enough_complete_results() {
        let all = sites(
            r#"{ "query": "tv", "min": 2, "fields": ["title", "url", "price"], "page": ["store"] }"#,
        );
        let s = all.iter().next().unwrap();
        let case = s.test.as_ref().unwrap();
        let ok = |p: &str| item(&[("title", "A"), ("url", "https://x.test/a"), ("price", p)]);
        let about = item(&[("store", "X")]);
        let v = case.judge(s, &[ok("R$ 10,00"), ok("R$ 9,99")], &about);
        assert!(v.good(case), "{v:?}");
        // A result without a price, an address that isn't one, and a price of 0 don't count: the
        // others still meet `min`.
        let bad = [
            item(&[("title", "A"), ("url", "https://x.test/a")]),
            item(&[("title", "A"), ("url", "/relative"), ("price", "R$ 5,00")]),
            item(&[
                ("title", "A"),
                ("url", "https://x.test/a"),
                ("price", "R$ 0,00"),
            ]),
        ];
        let items: Vec<_> = bad
            .iter()
            .cloned()
            .chain([ok("R$ 1,00"), ok("R$ 2,00")])
            .collect();
        let v = case.judge(s, &items, &about);
        assert_eq!((v.results, v.complete), (5, 2), "{v:?}");
        assert_eq!(v.missing["price"], 2);
        assert_eq!(v.missing["url"], 1);
        assert!(v.good(case));
        // One short of `min`, and why.
        let v = case.judge(s, &items[..4], &about);
        let (code, why) = v.why_not(case).unwrap();
        assert_eq!(code, "missing_fields");
        assert!(
            why.contains("1 with every field") && why.contains("`price` on 2"),
            "{why}"
        );
        // Nothing on the page, or the page's own field missing.
        let v = case.judge(s, &[], &about);
        assert_eq!(v.why_not(case).unwrap().0, "no_results");
        let v = case.judge(s, &items, &Item::new());
        assert_eq!(v.why_not(case).unwrap().0, "missing_page_fields");
    }

    #[test]
    fn products_a_store_shows_for_no_match_are_not_results() {
        let all = sites(r#"{ "query": "tv", "fields": ["title"] }"#);
        let s = all.iter().next().unwrap();
        let case = s.test.as_ref().unwrap();
        let related = item(&[("title", "Other"), ("related", "true")]);
        let v = case.judge(s, &[related.clone(), related], &Item::new());
        assert_eq!((v.results, v.related), (0, 2));
        assert_eq!(v.why_not(case).unwrap().0, "no_match");
    }

    #[test]
    fn the_sample_trip_starts_a_month_from_today() {
        let all = sites(r#"{ "query": "x", "fields": ["title"] }"#);
        let today: jiff::civil::Date = "2026-12-09".parse().unwrap();
        let trip = all
            .iter()
            .next()
            .unwrap()
            .test
            .as_ref()
            .unwrap()
            .trip(today)
            .unwrap();
        assert_eq!(trip.checkin.to_string(), "2027-01-08");
        assert_eq!((trip.nights(), trip.adults), (2, 2));
    }
}
