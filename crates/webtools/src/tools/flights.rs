//! `search_flights`: flights between two airports on a date, from the `flight` sites side by
//! side, as `search_stays` searches the lodging sites.
use super::{Answer, Loaded, Skipped, Sort, Web, at_least_one, by_price, merge, net};
use crate::browser::Browse;
use crate::failure::{Code, Failure};
use crate::items::{self, Flight};
use crate::sites::{ADULTS_MAX, Journey, Kind};
use anyhow::Result;
use futures_util::future::join_all;
use jiff::civil::Date;
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Serialize, schemars::JsonSchema)]
pub struct Flown {
    /// Every site's flights, cheapest first when sorted by price.
    pub flights: Vec<Flight>,
    /// What each flight search site answered.
    pub sites: Vec<FlightSite>,
    /// Default flight search sites left out, and why; with `cashback`, also the cashback site
    /// when a lookup there failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct FlightSite {
    pub site: String,
    /// The results page searched.
    pub url: String,
    /// How many flights it listed.
    pub flights_total: usize,
    /// It listed more than `per_source`: these are its first, or with `sort: price` its cheapest.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// How today's prices compare with the usual for this search, as the site words it
    /// ("Os preços estão baixos no momento…").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_level: Option<String>,
    /// Where its prices may not be for the journey asked, such as for other passengers, or why
    /// it may have listed none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
    /// Why the site gave no answer, and what to do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

impl Answer for Flown {
    fn markdown(&self) -> String {
        Flown::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }

    fn failed(&self) -> bool {
        Flown::failed(self)
    }

    fn partial(&self) -> bool {
        Flown::partial(self)
    }
}

impl Flown {
    /// No site answered, not even with nothing found.
    pub fn failed(&self) -> bool {
        self.flights.is_empty() && self.sites.iter().all(|s| s.error.is_some())
    }

    /// A site failed or was left out: the flights are of the others.
    pub fn partial(&self) -> bool {
        !self.skipped.is_empty() || self.sites.iter().any(|s| s.error.is_some())
    }

    pub fn markdown(&self) -> String {
        let mut out = String::new();
        for (i, f) in self.flights.iter().enumerate() {
            // A flight on its site's results page, listed below, needs no link of its own.
            match self.sites.iter().any(|s| s.url == f.url) {
                true => out += &format!("{}. {}", i + 1, net(&f.airline)),
                false => out += &format!("{}. [{}]({})", i + 1, net(&f.airline), net(&f.url)),
            }
            let cur = net(f.currency.as_deref().unwrap_or(""));
            let mut facts = Vec::new();
            if let (Some(d), Some(a)) = (&f.depart, &f.arrive) {
                facts.push(format!("{}–{}", net(d), net(a)));
            }
            facts.extend(f.duration.as_deref().map(net));
            if let (Some(from), Some(to)) = (&f.from, &f.to) {
                facts.push(format!("{}–{}", net(from), net(to)));
            }
            facts.extend(f.stops.map(|n| match n {
                0 => "direct".to_owned(),
                1 => "1 stop".to_owned(),
                n => format!("{n} stops"),
            }));
            if let Some(p) = f.price {
                let after = super::after_cashback(&f.cashback, f.effective_price);
                facts.push(format!("{cur} {p:.2}{after}").trim().to_owned());
            }
            if let Some(n) = f.points {
                let program = f.program.as_deref().map(net).unwrap_or_default();
                let mut p = format!("{n} points {program}").trim().to_owned();
                if let Some(t) = f.taxes {
                    p += &format!(" + {cur} {t:.2} taxes");
                }
                facts.push(p);
            }
            if let Some(v) = f.value_per_1000 {
                facts.push(format!("{cur} {v:.2} per 1000 points").trim().to_owned());
            }
            facts.push(net(&f.site));
            facts.extend(f.provider.as_deref().map(|p| format!("by {}", net(p))));
            if f.sponsored {
                facts.push("sponsored".into());
            }
            out += &format!(": {}\n", facts.join(" · "));
        }
        out += "\nSites:";
        for s in &self.sites {
            let (site, url) = (net(&s.site), net(&s.url));
            match &s.error {
                Some(e) => out += &format!("\n- {site}: {}", net(&e.to_string())),
                None => out += &format!("\n- {site}: {} flights ({url})", s.flights_total),
            }
            if let Some(l) = &s.price_level {
                out += &format!("\n  - {}", net(l));
            }
            for c in &s.caveats {
                out += &format!("\n  - {}", net(c));
            }
        }
        for s in &self.skipped {
            out += &format!("\n- skipped {}", net(&s.to_string()));
        }
        out
    }
}

/// The journey from `from` to `to` (IATA airport codes) on `depart`, back on `ret` when given
/// (`yyyy-mm-dd`), for `adults`, or an [`Code::InvalidInput`] failure that says what to fix.
pub fn journey(
    from: &str,
    to: &str,
    depart: &str,
    ret: Option<&str>,
    adults: u8,
) -> Result<Journey> {
    let invalid = |why: String, fix: &str| -> anyhow::Error {
        Failure::new(Code::InvalidInput, why).agent(fix).into()
    };
    let airport = |name: &str, code: &str| {
        let code = code.trim().to_ascii_uppercase();
        match code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()) {
            true => Ok(code),
            false => Err(invalid(
                format!("`{name}` {code:?} is no airport code such as GRU"),
                "Call again with the airport's three-letter IATA code.",
            )),
        }
    };
    let day = |name: &str, text: &str| {
        text.trim().parse::<Date>().map_err(|_| {
            invalid(
                format!("`{name}` {text:?} is no date written as 2026-12-30"),
                &format!("Call again with `{name}` as yyyy-mm-dd."),
            )
        })
    };
    let (from, to) = (airport("from", from)?, airport("to", to)?);
    if from == to {
        return Err(invalid(
            format!("`from` and `to` are both {from}"),
            "Call again with two airports.",
        ));
    }
    let depart = day("depart", depart)?;
    let ret = ret.map(|r| day("return", r)).transpose()?;
    let fix = "Call again with the dates or passengers fixed.";
    if depart < items::earliest_today() {
        return Err(invalid(format!("`depart` {depart} is in the past"), fix));
    }
    if let Some(r) = ret.filter(|r| *r < depart) {
        return Err(invalid(
            format!("`return` {r} is before `depart` {depart}"),
            fix,
        ));
    }
    if !(1..=ADULTS_MAX).contains(&adults) {
        return Err(invalid(
            format!("`adults` is {adults}: it is 1 to {ADULTS_MAX}"),
            fix,
        ));
    }
    Ok(Journey {
        from,
        to,
        depart,
        ret,
        adults,
    })
}

/// Where `flights` are not on what was asked, as a caveat: a site may read a code it doesn't know
/// as another place or a day as another day, and a city code (SAO) covers several airports. `of`
/// reads it from a flight, which does `verb` with that `noun`. A definition that reads it
/// (`read`) and got none says so, rather than pass the flights as checked.
fn off_asked(
    flights: &[Flight],
    read: bool,
    asked: &str,
    (noun, verb): (&str, &str),
    of: impl Fn(&Flight) -> Option<String>,
) -> Option<String> {
    let seen: BTreeSet<String> = flights.iter().filter_map(of).collect();
    if seen.is_empty() {
        return (read && !flights.is_empty()).then(|| {
            format!("its flights did not say which {noun} they {verb}: check that it is {asked}")
        });
    }
    let others: Vec<&str> = (seen.iter().map(String::as_str))
        .filter(|c| *c != asked)
        .collect();
    let which = match seen.contains(asked) {
        true => "some of its flights",
        false => "its flights",
    };
    (!others.is_empty()).then(|| {
        format!(
            "{which} {verb} {}, not {asked} as asked: check that this is the trip you meant",
            others.join(", ")
        )
    })
}

/// Why a site listed no flights, as a caveat, so that none doesn't read as "there are none".
/// `route` is what its page says it searched: a site may show no search at all for a code it
/// doesn't know.
fn none_listed(route: Option<&str>, journey: &Journey) -> String {
    let Journey {
        from, to, depart, ..
    } = journey;
    match route {
        Some(route) => format!(
            "it listed no flights for its route, {route}: there may be none on {depart}, or they \
             had not loaded; open its url to check"
        ),
        None => format!(
            "it listed no flights and its page named no route: it may not know {from} or {to} as \
             an airport (check the codes), have none on {depart}, or not have loaded them"
        ),
    }
}

impl<B: Browse + 'static> Web<B> {
    /// Searches `sites` (every default flight search site when empty) side by side for
    /// `journey`. `adults_named` says the agent asked for a number of adults, which a site whose
    /// address can't say it ignores.
    pub async fn flights(
        &self,
        journey: &Journey,
        adults_named: bool,
        sites: &[String],
        sort: Sort,
        per_site: usize,
    ) -> Result<Flown> {
        self.in_call(async {
            at_least_one("per_source", per_site)?;
            let (chosen, skipped) = self.chosen(Kind::Flight, Some(sites)).await?;
            if chosen.is_empty() {
                let none = "no flight search site is defined";
                let now = "no flight search site can be searched now";
                return Err(self.none_chosen(&skipped, none, now).into());
            }
            let route = format!("{} {}", journey.from, journey.to);
            let answers = join_all(chosen.iter().map(|s| {
                let route = &route;
                async move {
                    let Some(url) = s.flight_url(journey)? else {
                        let f = Failure::new(
                            Code::Unsupported,
                            format!("{} searches one-way flights only", s.name),
                        )
                        .agent("Search each way as a one-way flight.");
                        return anyhow::Ok((*s, None, Err(f.into())));
                    };
                    let got =
                        self.read(s, &url, route)
                            .await
                            .map(|(items, about, _, requested)| {
                                // A flight with no page of its own is on the results page.
                                let items = items.into_iter().map(|mut i| {
                                    i.entry("url".into()).or_insert_with(|| url.to_string());
                                    i
                                });
                                let style = s.style_for(requested);
                                let flights = items::flights(items.collect(), &s.id, style);
                                (flights, about, requested)
                            });
                    anyhow::Ok((*s, Some(url), got))
                }
            }))
            .await;
            let (mut lists, mut answered) = (Vec::new(), Vec::new());
            for answer in answers {
                let (s, url, got) = answer?;
                let mut caveats = Vec::new();
                caveats.extend(s.adults_caveat(journey.adults, adults_named, "passengers"));
                let (found, total, price_level, error) = match got {
                    Ok(((mut found, total), mut about, requested)) => {
                        let reads = |k: &str| s.fields.contains_key(k);
                        let leave = ("airport", "leave from");
                        caveats.extend(off_asked(
                            &found,
                            reads("from"),
                            &journey.from,
                            leave,
                            |f| f.from.clone(),
                        ));
                        let land = ("airport", "land at");
                        caveats.extend(off_asked(&found, reads("to"), &journey.to, land, |f| {
                            f.to.clone()
                        }));
                        let (day, on) = (journey.depart.to_string(), ("day", "leave on"));
                        caveats.extend(off_asked(&found, reads("date"), &day, on, |f| {
                            f.date.map(|d| d.to_string())
                        }));
                        let listed = found.iter().filter_map(|f| f.price).min_by(f64::total_cmp);
                        // The cut keeps the cheapest when sorted by price.
                        if sort == Sort::Price {
                            found.sort_by(|a, b| by_price(a.price, b.price));
                        }
                        found.truncate(per_site);
                        let mut said = |k: &str| {
                            (about.remove(k)).map(|v| crate::page::line(&v, super::TITLE_MAX))
                        };
                        // A fare the page offers elsewhere, such as under another tab.
                        if let Some(text) = said("cheapest")
                            && let Some((offered, _)) =
                                crate::dom::money(&text, s.style_for(requested))
                            && listed.is_some_and(|l| offered < l)
                        {
                            caveats.push(format!(
                                "its page offers a fare from {text}, below any it lists: open its url \
                                 to see it"
                            ));
                        }
                        if total == 0 {
                            caveats.push(none_listed(said("route").as_deref(), journey));
                        }
                        (found, total, said("price_level"), None)
                    }
                    Err(e) => (Vec::new(), 0, None, Some(Failure::of(&e).without_via())),
                };
                answered.push(FlightSite {
                    site: s.id.clone(),
                    url: url.map(String::from).unwrap_or_default(),
                    flights_total: total,
                    more: total > found.len(),
                    price_level,
                    caveats,
                    error,
                });
                lists.push(found);
            }
            Ok(Flown {
                flights: merge(lists, sort, |f| f.price),
                sites: answered,
                skipped,
                via: self.loaded().await,
                warnings: self.warnings(),
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Page;
    use crate::tools::NET;
    use crate::tools::tests::{golden_answer, netted_both, web};

    fn google_flights() -> Page {
        let html = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/google-flights.html"
        ))
        .unwrap();
        Page::from_html("about:blank", html)
    }

    /// A fare on the page's other tab, below every flight listed (2859 here), is said.
    #[tokio::test]
    async fn a_cheaper_fare_under_another_tab_is_a_caveat() {
        let trip = journey("cnf", "LIS", "2099-02-10", None, 1).unwrap();
        for (price, said) in [("2.307", true), ("2.859", false)] {
            let mut page = google_flights();
            page.html += &format!(
                r#"<div role="tab" aria-selected="false">Menores preços a partir de
                <span role="text" aria-label="2307 Reais brasileiros">R$ {price}</span></div>"#
            );
            let w = web(vec![("www.google.com", page)]);
            let got = (w.flights(&trip, false, &[], Sort::Price, 10))
                .await
                .unwrap();
            let caveats = got.sites[0].caveats.join("\n");
            assert_eq!(caveats.contains("from R$ 2.307, below"), said, "{caveats}");
        }
    }

    /// `ready` holds while the other tab still searches its fares.
    #[test]
    fn google_flights_waits_for_the_other_tab() {
        let sites = crate::sites::Sites::built_in().unwrap();
        let site = sites
            .get(crate::sites::Kind::Flight, "google_flights")
            .unwrap();
        let ready = site.ready.as_deref().unwrap();
        let ready_in = |html: &str| dom_query::Document::from(html).select(ready).exists();
        let mut html = google_flights().html;
        assert!(ready_in(&html));
        html += "<div role=tab><div aria-label='Buscando resultados'></div></div>";
        assert!(!ready_in(&html));
    }

    #[tokio::test]
    async fn flights_sort_by_price_and_say_how_prices_compare() {
        let w = web(vec![("www.google.com", google_flights())]);
        let trip = journey("cnf", "LIS", "2099-02-10", None, 1).unwrap();
        let got = (w.flights(&trip, false, &[], Sort::Price, 10))
            .await
            .unwrap();
        golden_answer("web_flights", &got);
        let site = &got.sites[0];
        assert_eq!(
            (site.site.as_str(), site.flights_total),
            ("google_flights", 3)
        );
        assert!(
            site.url.contains("LIS%20from%20CNF%20on%202099-02-10"),
            "{}",
            site.url
        );
        assert!(site.caveats.is_empty(), "{:?}", site.caveats);
        assert_eq!(
            site.price_level.as_deref(),
            Some(
                "Os preços estão baixos no momento (R$ 367 mais barato que o normal para a pesquisa)"
            )
        );
        let f = &got.flights[0];
        assert_eq!(f.airline, "Gol");
        assert_eq!(
            (f.price, f.currency.as_deref()),
            (Some(2859.0), Some("BRL"))
        );
        assert_eq!(
            (f.depart.as_deref(), f.arrive.as_deref()),
            (Some("06:05"), Some("21:45"))
        );
        assert_eq!(
            (f.duration.as_deref(), f.stops),
            (Some("12 h 40 min"), Some(1))
        );
        // A flight without a page of its own links to the results.
        assert_eq!(f.url, site.url);
        let prices: Vec<_> = got.flights.iter().filter_map(|f| f.price).collect();
        assert_eq!(prices, [2859.0, 3486.0, 3616.0]);
        assert_eq!(got.flights[1].stops, Some(0));
        // Two adults where the address can't say: its prices are for one.
        let two = journey("CNF", "LIS", "2099-02-10", None, 2).unwrap();
        let got = (w.flights(&two, true, &[], Sort::Relevance, 1))
            .await
            .unwrap();
        assert_eq!(got.flights.len(), 1);
        assert!(got.sites[0].more);
        assert_eq!(
            got.sites[0].caveats,
            ["its address can't say how many adults: its prices are for 1"]
        );
    }

    #[tokio::test]
    async fn a_price_sort_keeps_each_sites_cheapest_flights() {
        let flight = |price: u32| {
            format!(
                r#"<li><div><div role="link" aria-label="A partir de {price} Reais brasileiros. Voo direto da Azul. Sai às 06:00."></div></div></li>"#
            )
        };
        let html = [900, 500, 700].map(flight).concat();
        let w = web(vec![(
            "www.google.com",
            Page::from_html("about:blank", html),
        )]);
        let trip = journey("CNF", "LIS", "2099-02-10", None, 1).unwrap();
        let got = (w.flights(&trip, false, &[], Sort::Price, 2))
            .await
            .unwrap();
        let prices: Vec<_> = got.flights.iter().filter_map(|f| f.price).collect();
        assert_eq!(prices, [500.0, 700.0]);
    }

    /// Google read "XXQ" as a station in Budapest and listed flights from BUD.
    #[tokio::test]
    async fn flights_on_another_route_than_asked_say_so() {
        let html = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/google-flights-other-route.html"
        ))
        .unwrap();
        let w = web(vec![(
            "www.google.com",
            Page::from_html("about:blank", html),
        )]);
        let trip = journey("XXQ", "GRU", "2099-01-26", None, 1).unwrap();
        let got = (w.flights(&trip, false, &[], Sort::Price, 10))
            .await
            .unwrap();
        let f = &got.flights[0];
        assert_eq!(
            (f.from.as_deref(), f.to.as_deref()),
            (Some("BUD"), Some("GRU"))
        );
        assert_eq!(
            got.sites[0].caveats,
            [
                "its flights leave from BUD, not XXQ as asked: check that this is the trip you \
                 meant"
            ]
        );
        assert!(got.markdown().contains("BUD–GRU"), "{}", got.markdown());
    }

    /// Google shows its home page, with no search, for a code it finds no airport by.
    #[tokio::test]
    async fn no_flights_say_why() {
        let why = async |title: &str| {
            let html = format!("<title>{title}</title><main>Voos</main>");
            let w = web(vec![(
                "www.google.com",
                Page::from_html("about:blank", html),
            )]);
            let trip = journey("GRU", "ZZZ", "2099-01-26", None, 1).unwrap();
            let got = (w.flights(&trip, false, &[], Sort::Price, 10))
                .await
                .unwrap();
            assert_eq!(got.sites[0].flights_total, 0);
            got.sites[0].caveats.join("\n")
        };
        let home =
            why("Encontre voos baratos em todo o mundo e reserve sua passagem – Google Voos").await;
        assert!(
            home.contains("named no route") && home.contains("GRU or ZZZ"),
            "{home}"
        );
        let searched = why("de São Paulo a Lisboa | Google Voos").await;
        assert!(
            searched.starts_with("it listed no flights for its route, de São Paulo a Lisboa: "),
            "{searched}"
        );
    }

    #[tokio::test]
    async fn flights_on_another_day_than_asked_say_so() {
        let mut page = google_flights();
        // Whatever follows the itinerary in the link, the airport it lands at is still read.
        page.html = page.html.replace("20990210\"", "20990210&amp;x=1\"");
        let w = web(vec![("www.google.com", page)]);
        let trip = journey("CNF", "LIS", "2099-02-11", None, 1).unwrap();
        let got = (w.flights(&trip, false, &[], Sort::Price, 10))
            .await
            .unwrap();
        assert_eq!(got.flights[0].to.as_deref(), Some("LIS"));
        assert_eq!(
            got.sites[0].caveats,
            [
                "its flights leave on 2099-02-10, not 2099-02-11 as asked: check that this is the \
                 trip you meant"
            ]
        );
    }

    #[tokio::test]
    async fn flights_whose_airports_and_day_cant_be_read_say_so() {
        let mut page = google_flights();
        page.html = (page.html).replace("data-travelimpactmodelwebsiteurl", "data-gone");
        let w = web(vec![("www.google.com", page)]);
        let trip = journey("CNF", "LIS", "2099-02-10", None, 1).unwrap();
        let got = (w.flights(&trip, false, &[], Sort::Price, 10))
            .await
            .unwrap();
        assert_eq!(got.flights.len(), 3);
        assert_eq!(
            got.sites[0].caveats,
            [
                "its flights did not say which airport they leave from: check that it is CNF",
                "its flights did not say which airport they land at: check that it is LIS",
                "its flights did not say which day they leave on: check that it is 2099-02-10"
            ]
        );
    }

    #[tokio::test]
    async fn a_round_trip_uses_the_sites_round_trip_address() {
        let w = web(vec![("www.google.com", google_flights())]);
        let trip = journey("CNF", "LIS", "2099-02-10", Some("2099-02-20"), 1).unwrap();
        let got = (w.flights(&trip, false, &[], Sort::Price, 10))
            .await
            .unwrap();
        let url = &got.sites[0].url;
        assert!(
            url.contains("on%202099-02-10%20through%202099-02-20"),
            "{url}"
        );
    }

    #[test]
    fn a_flight_with_points_says_what_a_thousand_are_worth() {
        let item = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let style = crate::dom::Style {
            currency: Some("BRL"),
            decimal: Some(','),
            thousands: None,
            units: None,
            rating_max: None,
        };
        let (got, _) = items::flights(
            vec![item(&[
                ("title", "LATAM"),
                ("url", "https://s.test/f"),
                ("price", "R$ 1.200,00"),
                ("points", "45.000 pontos"),
                ("program", "LATAM Pass"),
                ("taxes", "R$ 75,00"),
            ])],
            "s",
            style,
        );
        // (1200 − 75) ÷ 45000 × 1000.
        assert_eq!(got[0].value_per_1000, Some(25.0));
        assert_eq!((got[0].points, got[0].taxes), (Some(45_000), Some(75.0)));
    }

    #[test]
    fn a_journey_that_cannot_be_says_what_to_fix() {
        let why = |from, to, depart, ret, adults| {
            let e = journey(from, to, depart, ret, adults).err().unwrap();
            let f = Failure::of(&e);
            assert_eq!(f.code, Code::InvalidInput);
            f.message
        };
        assert!(why("Belo Horizonte", "GRU", "2099-01-01", None, 1).contains("airport code"));
        assert!(why("GRU", "GRU", "2099-01-01", None, 1).contains("both GRU"));
        assert!(why("CNF", "GRU", "01/01/2099", None, 1).contains("as 2026-12-30"));
        assert!(why("CNF", "GRU", "2020-01-01", None, 1).contains("in the past"));
        assert!(why("CNF", "GRU", "2099-01-02", Some("2099-01-01"), 1).contains("before"));
        assert!(why("CNF", "GRU", "2099-01-01", None, 0).contains("1 to 20"));
        let ok = journey(" cnf ", "gru", "2099-01-01", Some("2099-01-01"), 1).unwrap();
        assert_eq!((ok.from.as_str(), ok.to.as_str()), ("CNF", "GRU"));
    }

    #[test]
    fn every_flight_is_cut_and_still_the_result() {
        let long = "q".repeat(2 * NET);
        let got = Flown {
            flights: vec![Flight {
                airline: long.clone(),
                url: format!("https://s.test/?q={long}"),
                price: Some(393.0),
                currency: Some("BRL".into()),
                site: "google_flights".into(),
                duration: Some(long.clone()),
                ..Flight::default()
            }],
            sites: vec![FlightSite {
                site: "google_flights".into(),
                url: format!("https://s.test/?q={long}"),
                flights_total: 1,
                more: false,
                price_level: Some(long.clone()),
                caveats: vec![long.clone()],
                error: None,
            }],
            skipped: vec![Skipped {
                site: "s".into(),
                error: Failure::new(Code::Other, long.clone()),
            }],
            via: Default::default(),
            warnings: Vec::new(),
        };
        netted_both(&got, got.markdown());
    }

    #[test]
    fn flight_lines_say_times_stops_prices_and_points() {
        let got = Flown {
            flights: vec![Flight {
                airline: "LATAM".into(),
                url: "https://s.test/".into(),
                price: Some(1200.0),
                currency: Some("BRL".into()),
                points: Some(45_000),
                program: Some("LATAM Pass".into()),
                taxes: Some(75.0),
                value_per_1000: Some(25.0),
                depart: Some("06:25".into()),
                arrive: Some("07:50".into()),
                duration: Some("1 h 25 min".into()),
                stops: Some(0),
                site: "s".into(),
                ..Flight::default()
            }],
            sites: vec![FlightSite {
                site: "s".into(),
                url: "https://s.test/".into(),
                flights_total: 1,
                more: false,
                price_level: Some("Os preços estão normais".into()),
                caveats: Vec::new(),
                error: None,
            }],
            skipped: Vec::new(),
            via: Default::default(),
            warnings: Vec::new(),
        };
        assert_eq!(
            got.markdown(),
            "1. LATAM: 06:25–07:50 · 1 h 25 min · direct · BRL 1200.00 · \
             45000 points LATAM Pass + BRL 75.00 taxes · BRL 25.00 per 1000 points · s\n\
             \nSites:\n- s: 1 flights (https://s.test/)\n  - Os preços estão normais"
        );
    }
}
