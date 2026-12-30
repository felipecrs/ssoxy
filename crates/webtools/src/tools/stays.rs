//! `search_stays`: places to stay for a trip, from the `stay` sites side by side, as
//! `search_products` searches the stores.
use super::{
    Answer, Loaded, Skipped, Sort, Web, at_least_one, by_price, given, merge, net, note,
    server_error,
};
use crate::browser::{Browse, Load};
use crate::failure::{Code, Failure};
use crate::items::{self, OFFERS_MAX, Stay, StayOffer};
use crate::mcp::{STAYS_OPENED_MAX, STAYS_PER_SITE_MAX};
use crate::sites::{ADULTS_MAX, Item, Kind, Rules, Site, Trip};
use anyhow::Result;
use futures_util::future::join_all;
use jiff::civil::Date;
use serde::Serialize;
use std::collections::BTreeMap;
use url::Url;

/// A place's cheapest offer is flagged when it is under this share of the median of the other
/// offers'. Providers price one room within a few percent of each other: a place read on
/// 2026-12-09 had 16 offers from R$ 330 to R$ 370, its cheapest at 0.89 of the others' median.
/// The outlier of #154 was R$ 337 against R$ 816, 841 and 926, at 0.40. 0.7 flags a price the
/// others are over 43% above (1 / 0.7).
const OUTLIER: f64 = 0.7;

#[derive(Serialize, schemars::JsonSchema)]
pub struct Stayed {
    /// The trip asked for. Each site's `observed` says what it priced.
    pub requested: Requested,
    /// Every site's places, cheapest night first when sorted by price.
    pub stays: Vec<Stay>,
    /// What each lodging site answered.
    pub sites: Vec<SiteAnswer>,
    /// Default lodging sites left out, and why; with `cashback`, also the cashback site when a
    /// lookup there failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// The trip a search asked for.
#[derive(Serialize, schemars::JsonSchema, PartialEq, Debug)]
pub struct Requested {
    /// The first night, `yyyy-mm-dd`.
    pub checkin: String,
    /// The day of leaving, `yyyy-mm-dd`.
    pub checkout: String,
    pub nights: i32,
    pub adults: u8,
}

/// What a site's results page says it priced: the dates and the guests, which may differ from
/// the trip asked when the site did not take them.
#[derive(Serialize, schemars::JsonSchema, Default, PartialEq, Debug)]
pub struct Observed {
    /// The first night it priced, `yyyy-mm-dd`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkin: Option<String>,
    /// The day of leaving it priced, `yyyy-mm-dd`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkout: Option<String>,
    /// How many adults it priced for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adults: Option<u8>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct SiteAnswer {
    pub site: String,
    /// The results page searched.
    pub url: String,
    /// How many places it listed.
    pub stays_total: usize,
    /// It listed more than `per_source`: these are its first, or with `sort: price` its cheapest.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub more: bool,
    /// The dates and guests its page says it priced, when it says: compare them with
    /// `requested`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed: Option<Observed>,
    /// Where its prices may not be for the trip asked: other nights, or its own guests.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
    /// Why the site gave no answer, and what to do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

impl Answer for Stayed {
    fn markdown(&self) -> String {
        Stayed::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }

    fn failed(&self) -> bool {
        Stayed::failed(self)
    }

    fn partial(&self) -> bool {
        Stayed::partial(self)
    }
}

impl Stayed {
    /// No site answered, not even with nothing found.
    pub fn failed(&self) -> bool {
        self.stays.is_empty() && self.sites.iter().all(|s| s.error.is_some())
    }

    /// A site failed or was left out: the stays are of the others.
    pub fn partial(&self) -> bool {
        !self.skipped.is_empty() || self.sites.iter().any(|s| s.error.is_some())
    }

    pub fn markdown(&self) -> String {
        let r = &self.requested;
        let mut out = format!(
            "Asked: {} to {} ({} night{}), {}\n\n",
            r.checkin,
            r.checkout,
            r.nights,
            if r.nights == 1 { "" } else { "s" },
            adults(r.adults)
        );
        for (i, s) in self.stays.iter().enumerate() {
            out += &format!("{}. [{}]({})", i + 1, net(&s.title), net(&s.url));
            let cur = net(s.currency.as_deref().unwrap_or(""));
            let mut facts = Vec::new();
            if let Some(p) = s.price {
                facts.push(format!("{cur} {p:.2} a night").trim().to_owned());
            }
            if let Some(t) = s.total {
                let taxes = (s.taxes).map_or(String::new(), |x| format!(" with {x:.2} of taxes"));
                facts.push(format!("{cur} {t:.2} in all{taxes}").trim().to_owned());
            }
            facts.push(net(&s.site));
            let after = super::after_cashback(&s.cashback, s.effective_price);
            facts.extend((s.provider.as_deref()).map(|p| format!("by {}{after}", net(p))));
            facts.extend(s.stars.map(|n| format!("{n} stars")));
            if let Some(r) = s.rating {
                let n = (s.reviews).map_or(String::new(), |n| format!(", {n} reviews"));
                facts.push(format!("rated {r}/5{n}"));
            }
            if s.sponsored {
                facts.push("sponsored".into());
            }
            out += &format!(": {}\n", facts.join(" · "));
            let place = [s.address.as_deref(), s.neighborhood.as_deref()];
            let place: Vec<_> = place.into_iter().flatten().map(net).collect();
            if !place.is_empty() {
                out += &format!("   Where: {}\n", place.join(" · "));
            }
            if !s.offers.is_empty() {
                let offers: Vec<String> = (s.offers.iter())
                    .map(|o| {
                        let mut t = format!("{} {cur} {:.2}", net(&o.provider), o.price);
                        t += &super::after_cashback(&o.cashback, o.effective_price);
                        let more = [
                            o.guests.map(|g| format!("{g} guest{}", plural(g))),
                            o.cancellation.as_deref().map(net),
                        ];
                        let more: Vec<_> = more.into_iter().flatten().collect();
                        if !more.is_empty() {
                            t += &format!(" ({})", more.join(", "));
                        }
                        t
                    })
                    .collect();
                out += &format!("   Offers a night: {}\n", offers.join("; "));
            }
            for w in &s.warnings {
                out += &format!("   Warning: {}\n", net(w));
            }
        }
        out += "\nSites:";
        for s in &self.sites {
            let (site, url) = (net(&s.site), net(&s.url));
            match &s.error {
                Some(e) => out += &format!("\n- {site}: {}", net(&e.to_string())),
                None => {
                    out += &format!("\n- {site}: {} places ({url})", s.stays_total);
                    if let Some(o) = &s.observed {
                        let dates = match (&o.checkin, &o.checkout) {
                            (Some(a), Some(b)) => Some(format!("{a} to {b}")),
                            _ => None,
                        };
                        let seen: Vec<String> = [dates, o.adults.map(adults)]
                            .into_iter()
                            .flatten()
                            .collect();
                        if !seen.is_empty() {
                            out += &format!(", priced for {}", net(&seen.join(", ")));
                        }
                    }
                }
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

fn plural(n: u8) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn adults(n: u8) -> String {
    format!("{n} adult{}", plural(n))
}

/// The trip `checkin` to `checkout` (`yyyy-mm-dd`) for `adults`, or an
/// [`Code::InvalidInput`] failure that says what to fix.
pub fn trip(checkin: &str, checkout: &str, adults: u8) -> Result<Trip> {
    let day = |name: &str, text: &str| {
        text.trim().parse::<Date>().map_err(|_| {
            Failure::new(
                Code::InvalidInput,
                format!("`{name}` {text:?} is no date written as 2026-12-30"),
            )
            .agent(format!("Call again with `{name}` as yyyy-mm-dd."))
        })
    };
    let (checkin, checkout) = (day("checkin", checkin)?, day("checkout", checkout)?);
    let invalid = |why: String| -> anyhow::Error {
        let f = Failure::new(Code::InvalidInput, why);
        f.agent("Call again with the dates or guests fixed.").into()
    };
    if checkin < items::earliest_today() {
        return Err(invalid(format!("`checkin` {checkin} is in the past")));
    }
    if checkout <= checkin {
        return Err(invalid(format!(
            "`checkout` {checkout} is not after `checkin` {checkin}"
        )));
    }
    if !(1..=ADULTS_MAX).contains(&adults) {
        return Err(invalid(format!(
            "`adults` is {adults}: it is 1 to {ADULTS_MAX}"
        )));
    }
    Ok(Trip::new(checkin, checkout, adults))
}

/// What a page says it priced, read with the rules `reads` (a results page's, or a place's own):
/// nothing for a definition that reads none of the trip.
fn observed(
    reads: &BTreeMap<String, Rules>,
    assumed: Option<u8>,
    about: &Item,
) -> Option<Observed> {
    if !["checkin", "checkout", "adults"]
        .iter()
        .any(|k| reads.contains_key(*k))
    {
        return None;
    }
    // A page that names its dates but not its guests means the guests the site assumes.
    let adults = (about.get("adults").and_then(|n| n.parse().ok()))
        .or_else(|| about.contains_key("checkin").then_some(assumed).flatten());
    Some(Observed {
        checkin: about.get("checkin").cloned(),
        checkout: about.get("checkout").cloned(),
        adults,
    })
}

/// Where the prices of `page` ("its page") are not for the trip asked.
fn differences(
    page: &str,
    trip: &Trip,
    reads: &BTreeMap<String, Rules>,
    o: &Observed,
) -> Vec<String> {
    let mut out = Vec::new();
    let (checkin, checkout) = (trip.checkin.to_string(), trip.checkout.to_string());
    let differs = |seen: &Option<String>, asked: &String| seen.as_ref().is_some_and(|d| d != asked);
    if differs(&o.checkin, &checkin) || differs(&o.checkout, &checkout) {
        let day = |d: &Option<String>| d.clone().unwrap_or_else(|| "?".into());
        out.push(format!(
            "{page} priced {} to {}, not the {checkin} to {checkout} asked: its prices are \
             for other nights",
            day(&o.checkin),
            day(&o.checkout)
        ));
    }
    if let Some(n) = o.adults.filter(|n| *n != trip.adults) {
        out.push(format!(
            "{page} priced {}, not the {} asked",
            adults(n),
            adults(trip.adults)
        ));
    }
    if reads.contains_key("checkin") && o.checkin.is_none() {
        out.push(format!("{page} did not say which dates it priced"));
    }
    if reads.contains_key("adults") && o.adults.is_none() {
        out.push(format!("{page} did not say how many adults it priced for"));
    }
    out
}

/// What to check before relying on a place's price, from its offers (cheapest first) and the
/// adults asked.
fn warnings(offers: &[StayOffer], currency: &str, adults: u8) -> Vec<String> {
    let mut out = Vec::new();
    let (Some(cheapest), others) = (offers.first(), offers.get(1..).unwrap_or_default()) else {
        return out;
    };
    // Offers priced for other guests than asked say nothing about this one's price.
    let others: Vec<&StayOffer> = (others.iter())
        .filter(|o| o.guests.is_none_or(|g| g == adults))
        .collect();
    if others.len() >= 2 {
        let mid = others.len() / 2;
        let median = match others.len() % 2 {
            0 => (others[mid - 1].price + others[mid].price) / 2.0,
            _ => others[mid].price,
        };
        if cheapest.price < OUTLIER * median {
            out.push(format!(
                "its cheapest offer, {currency} {:.0} on {}, is {:.0}% below the median {currency} \
                 {median:.0} of the other {} offers: check it on the provider's page before \
                 relying on it",
                cheapest.price,
                cheapest.provider,
                (1.0 - cheapest.price / median) * 100.0,
                others.len()
            ));
        }
    }
    if let Some(g) = cheapest.guests.filter(|g| *g != adults) {
        out.push(format!(
            "its cheapest offer is priced for {g} guest{}, not the {} asked",
            plural(g),
            self::adults(adults)
        ));
    }
    out
}

/// `per_site` places from each site and `offers` places opened, held to the most `search_stays`
/// takes: each place opened is a page load in the user's browser.
fn capped(per_site: usize, offers: usize) -> (usize, usize) {
    (
        per_site.min(STAYS_PER_SITE_MAX),
        offers.min(STAYS_OPENED_MAX),
    )
}

impl<B: Browse + 'static> Web<B> {
    /// Searches `sites` (every default lodging site when empty) side by side for places to stay
    /// at `place` on `trip`. `adults_named` says the agent asked for a number of adults, which
    /// a site whose address can't say it ignores. The first `offers` places with a page of their
    /// own, after sorting, are opened for every provider's offer and their address.
    #[expect(clippy::too_many_arguments)]
    pub async fn stays(
        &self,
        place: &str,
        trip: &Trip,
        adults_named: bool,
        sites: &[String],
        sort: Sort,
        per_site: usize,
        offers: usize,
    ) -> Result<Stayed> {
        self.in_call(async {
            given(place)?;
            at_least_one("per_source", per_site)?;
            let kept = capped(per_site, offers);
            if kept != (per_site, offers) {
                note(format!(
                    "`per_source` is at most {STAYS_PER_SITE_MAX} and `offers` at most \
                     {STAYS_OPENED_MAX}: ssoxy used those"
                ));
            }
            let (per_site, offers) = kept;
            let (chosen, skipped) = self.chosen(Kind::Stay, Some(sites)).await?;
            if chosen.is_empty() {
                let none = "no lodging site is defined";
                let now = "no lodging site can be searched now";
                return Err(self.none_chosen(&skipped, none, now).into());
            }
            let answers = join_all(chosen.iter().map(|s| async move {
                let url = s.stay_url(place, trip)?;
                let got = self.read(s, &url, place).await;
                anyhow::Ok((
                    *s,
                    url,
                    got.map(|(items, about, _, requested)| {
                        (items::stays(items, &s.id, s.style_for(requested)), about)
                    }),
                ))
            }))
            .await;
            let (mut lists, mut answered) = (Vec::new(), Vec::new());
            for answer in answers {
                let (s, url, got) = answer?;
                let mut caveats = Vec::new();
                let mut seen = None;
                let (mut found, total, error) = match got {
                    Ok(((mut found, total), about)) => {
                        let off: Vec<u32> = (found.iter())
                            .filter_map(|s| s.nights)
                            .filter(|n| i64::from(*n) != i64::from(trip.nights()))
                            .collect();
                        if let Some(n) = off.first() {
                            caveats.push(format!(
                                "{} of its places are priced for {n} nights, not the {} asked: \
                                 it may not have taken the dates",
                                off.len(),
                                trip.nights()
                            ));
                        }
                        // A total with no night count gives no price for a night.
                        let unpriced = (found.iter())
                            .filter(|s| s.total.is_some() && s.price.is_none())
                            .count();
                        if unpriced > 0 {
                            caveats.push(format!(
                                "{unpriced} of its places have a total but no night count ssoxy \
                                 could read, so no price for a night"
                            ));
                        }
                        seen = observed(&s.page, s.adults, &about);
                        if let Some(o) = &seen {
                            caveats.extend(differences("its page", trip, &s.page, o));
                        }
                        // The cut keeps the cheapest when sorted by price, or else places with a
                        // price before those without (ads alone, which Google lists first), in
                        // the site's order.
                        match sort {
                            Sort::Price => found.sort_by(|a, b| by_price(a.price, b.price)),
                            Sort::Relevance => found.sort_by_key(|s| s.price.is_none()),
                        }
                        found.truncate(per_site);
                        (found, total, None)
                    }
                    Err(e) => (Vec::new(), 0, Some(Failure::of(&e).without_via())),
                };
                // Prices for other guests than asked: only a site that can't be told says so,
                // unless it prices for as many as asked.
                caveats.extend(s.adults_caveat(trip.adults, adults_named, "guests"));
                // The site's caveats are said once, but an agent may read only `stays`.
                if !caveats.is_empty() {
                    for stay in &mut found {
                        stay.warnings.push(
                            "its site's prices may not be for the trip asked: see its caveats"
                                .into(),
                        );
                    }
                }
                answered.push(SiteAnswer {
                    site: s.id.clone(),
                    url: url.into(),
                    stays_total: total,
                    more: total > found.len(),
                    observed: seen,
                    caveats,
                    error,
                });
                lists.push(found);
            }
            let mut stays = merge(lists, sort, |s| s.price);
            self.open(&chosen, trip, &mut stays, offers).await;
            Ok(Stayed {
                requested: Requested {
                    checkin: trip.checkin.to_string(),
                    checkout: trip.checkout.to_string(),
                    nights: trip.nights(),
                    adults: trip.adults,
                },
                stays,
                sites: answered,
                skipped,
                via: self.loaded().await,
                warnings: self.warnings(),
            })
        })
        .await
    }

    /// Opens the first `most` of `stays` that have a page of their own, for the address and every
    /// provider's offer. A page that listed none, or didn't load, is a warning on its place.
    async fn open(&self, sites: &[&Site], trip: &Trip, stays: &mut [Stay], most: usize) {
        let chosen: Vec<_> = (stays.iter_mut())
            .filter_map(|stay| {
                // An ad alone has no price, and links to its place for the site's own dates, not
                // the trip's: its offers would be for other nights.
                stay.price?;
                // A site with no place page, as Booking, takes none of the `most` turns.
                let site = sites
                    .iter()
                    .find(|s| s.id == stay.site && s.place.is_some())?;
                Some((*site, stay))
            })
            .take(most)
            .collect();
        let reads =
            join_all((chosen.iter()).map(|(site, stay)| self.place_page(site, &stay.url))).await;
        for ((site, stay), read) in chosen.into_iter().zip(reads) {
            // Where the place's page priced another trip than asked.
            let mut off = Vec::new();
            let place = match read {
                Ok((offers, about)) => {
                    if let Some(p) = &site.place
                        && let Some(o) = observed(&p.page, site.adults, &about)
                    {
                        off = differences("its own page", trip, &p.page, &o);
                    }
                    items::place(offers, about, site.style())
                }
                Err(e) => {
                    let why = Failure::of(&e).message;
                    stay.warnings
                        .push(format!("its own page did not load, so no offers: {why}"));
                    continue;
                }
            };
            stay.address = place.address;
            stay.neighborhood = place.neighborhood;
            if place.offers.is_empty() {
                stay.warnings.push(
                    "its own page listed no offers (it may not have finished loading): its price \
                     is the results' alone, not checked against other providers"
                        .into(),
                );
                continue;
            }
            stay.warnings.append(&mut off);
            let currency = stay.currency.clone().unwrap_or_default();
            stay.warnings
                .extend(warnings(&place.offers, &currency, trip.adults));
            stay.offers = place.offers.into_iter().take(OFFERS_MAX).collect();
        }
    }

    /// The offers and the page fields of the place page at `url`, read with `site`'s `place`.
    async fn place_page(&self, site: &Site, url: &str) -> Result<(Vec<Item>, Item)> {
        let url = Url::parse(url)?;
        let wait = (site.place.as_ref()).and_then(|p| p.ready.clone());
        let load = Load {
            ready: wait,
            // The site's file read the address off its results, so no look before the tab.
            vetted: true,
            ..Load::default()
        };
        let (got, page) = self
            .visit(&url, load, site.browser, |p| {
                let got = site.place(p).unwrap_or_default();
                let found = !got.0.is_empty();
                (got, Ok(found))
            })
            .await?;
        // A site that failed to serve the page shows no offers: that failure is the answer.
        if got.0.is_empty()
            && let Some(f) = server_error(&page, &url)
        {
            return Err(self.loaded_failure(f).await.into());
        }
        Ok(got)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Page;
    use crate::tools::NET;
    use crate::tools::tests::{golden_answer, netted_both, web};

    fn fixture(name: &str) -> Page {
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        Page::from_html("about:blank", html)
    }

    /// A trip on the dates the saved pages priced: `trip` takes none in the past.
    fn on(checkin: &str, checkout: &str, adults: u8) -> Trip {
        Trip::new(checkin.parse().unwrap(), checkout.parse().unwrap(), adults)
    }

    fn seen(checkin: &str, checkout: &str, adults: u8) -> Option<Observed> {
        Some(Observed {
            checkin: Some(checkin.into()),
            checkout: Some(checkout.into()),
            adults: Some(adults),
        })
    }

    /// What a page holds is too few places to show a missing clamp, so the clamp is its own check.
    #[test]
    fn the_places_asked_for_and_opened_are_held_to_the_most_allowed() {
        let (per_site, opened) = (STAYS_PER_SITE_MAX, STAYS_OPENED_MAX);
        assert_eq!(capped(1, 0), (1, 0));
        assert_eq!(capped(per_site, opened), (per_site, opened));
        assert_eq!(capped(per_site + 1, opened + 1), (per_site, opened));
        assert_eq!(capped(100_000, 1 << 30), (per_site, opened));
        // Each on its own: one within its cap stays as asked.
        assert_eq!(capped(per_site + 1, 3), (per_site, 3));
        assert_eq!(capped(10, opened + 1), (10, opened));
    }

    #[tokio::test]
    async fn the_places_asked_for_and_opened_have_a_cap_that_the_answer_says() {
        let w = web(vec![("www.google.com", fixture("google-hotels.html"))]);
        let three = on("2026-12-30", "2027-01-02", 2);
        let ask = |per_site, offers| {
            w.stays(
                "Belo Horizonte",
                &three,
                false,
                &[],
                Sort::Price,
                per_site,
                offers,
            )
        };
        let within = ask(STAYS_PER_SITE_MAX, STAYS_OPENED_MAX).await.unwrap();
        assert!(within.warnings.is_empty(), "{:?}", within.warnings);
        let over = ask(100_000, 1 << 30).await.unwrap();
        assert_eq!(over.stays.len(), within.stays.len());
        let said = over.warnings.join("\n");
        assert!(
            said.contains("at most 50") && said.contains("at most 20"),
            "{said}"
        );
    }

    #[tokio::test]
    async fn stays_sort_by_a_night_and_say_what_the_page_priced_instead() {
        let w = web(vec![("www.google.com", fixture("google-hotels.html"))]);
        // The page priced 30 December to 2 January, 3 nights, for the 2 adults it defaults to.
        let three = on("2026-12-30", "2027-01-02", 2);
        let got = (w.stays("Belo Horizonte", &three, false, &[], Sort::Price, 10, 0))
            .await
            .unwrap();
        golden_answer("web_stays", &got);
        let prices: Vec<f64> = got.stays.iter().filter_map(|s| s.price).collect();
        assert_eq!(prices, [115.0, 192.0, 343.0, 396.0]);
        // The ad alone, unpriced, last.
        assert!(got.stays[4].sponsored);
        assert_eq!(
            got.requested,
            Requested {
                checkin: "2026-12-30".into(),
                checkout: "2027-01-02".into(),
                nights: 3,
                adults: 2
            }
        );
        let site = &got.sites[0];
        assert_eq!((site.site.as_str(), site.stays_total), ("google_hotels", 5));
        // The trip goes to Google in its `ts`, and the page's date box says what it priced.
        assert!(site.url.contains("&ts=CAES"), "{}", site.url);
        assert_eq!(site.observed, seen("2026-12-30", "2027-01-02", 2));
        assert!(site.caveats.is_empty(), "{:?}", site.caveats);
        // An ad alone links to its place for Google's own dates: its page isn't opened for offers.
        let opened = (w.stays("Belo Horizonte", &three, false, &[], Sort::Price, 10, 10))
            .await
            .unwrap();
        let said: Vec<usize> = opened.stays.iter().map(|s| s.warnings.len()).collect();
        assert_eq!(said, [1, 1, 1, 1, 0]);
        // Other nights than the page priced, and more adults.
        let two = on("2026-12-30", "2027-01-01", 3);
        let got = (w.stays("Belo Horizonte", &two, true, &[], Sort::Relevance, 2, 0))
            .await
            .unwrap();
        // The ad alone, first on the page, makes way for places with a price; the ads for
        // places the page lists are those places, where the page lists them.
        let titles: Vec<_> = got.stays.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Ibis Budget Savassi",
                "Mercure Belo Horizonte Lourdes Hotel"
            ]
        );
        let site = &got.sites[0];
        assert!(site.more);
        assert_eq!(site.observed, seen("2026-12-30", "2027-01-02", 2));
        let said: Vec<&str> = site.caveats.iter().map(String::as_str).collect();
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(said[0].starts_with("4 of its places are priced for 3 nights, not the 2"));
        assert_eq!(
            said[1],
            "its page priced 2026-12-30 to 2027-01-02, not the 2026-12-30 to 2027-01-01 asked: \
             its prices are for other nights"
        );
        // Google takes the adults, so its address has nothing to say about them.
        assert_eq!(said[2], "its page priced 2 adults, not the 3 adults asked");
        // A reader of `stays` alone sees it on each place too.
        for s in &got.stays {
            assert!(
                s.warnings.iter().any(|w| w.contains("see its caveats")),
                "{:?}",
                s.warnings
            );
        }
    }

    #[tokio::test]
    async fn a_price_sort_keeps_each_sites_cheapest_places() {
        let w = web(vec![("www.google.com", fixture("google-hotels.html"))]);
        let three = on("2026-12-30", "2027-01-02", 2);
        // The page lists 192, 343, 396 and 115, in that order.
        let got = (w.stays("Belo Horizonte", &three, false, &[], Sort::Price, 2, 0))
            .await
            .unwrap();
        let prices: Vec<f64> = got.stays.iter().filter_map(|s| s.price).collect();
        assert_eq!(prices, [115.0, 192.0]);
        assert!(got.sites[0].more);
    }

    #[tokio::test]
    async fn a_page_that_does_not_say_what_it_priced_is_said_not_to() {
        // A page with places but no date box or guest picker to read the trip from.
        let html = r#"<li data-entity-key="k"><a data-href="/entity/k" aria-label="Hotel X"
            href="/travel/search?q=x"></a><a aria-label="Preços a partir de R$ 100, Hotel X"></a></li>"#;
        let w = web(vec![(
            "www.google.com",
            Page::from_html("about:blank", html),
        )]);
        let trip = on("2026-12-14", "2026-12-16", 1);
        let got = (w.stays("x", &trip, true, &[], Sort::Price, 10, 0))
            .await
            .unwrap();
        let site = &got.sites[0];
        assert_eq!(site.stays_total, 1, "{:?}", site.error);
        assert_eq!(site.observed, Some(Observed::default()));
        assert_eq!(
            site.caveats,
            [
                "its page did not say which dates it priced",
                "its page did not say how many adults it priced for"
            ]
        );
    }

    #[tokio::test]
    async fn a_site_that_fails_is_a_site_answer_and_the_result_says_how_it_loaded() {
        let mut refused = Page::from_html("about:blank", "");
        refused.status = 403;
        let w = web(vec![("www.google.com", refused)]);
        let trip = on("2026-12-30", "2027-01-02", 2);
        let got = (w.stays("x", &trip, false, &[], Sort::Price, 10, 3))
            .await
            .unwrap();
        let e = got.sites[0].error.as_ref().unwrap();
        assert_eq!((e.code, e.status), (Code::HttpStatus, Some(403)));
        assert!(e.via.is_none() && got.via.method != "extension");
    }

    #[tokio::test]
    async fn a_place_with_a_total_and_no_night_count_is_said_to_have_no_price() {
        let mut page = fixture("booking-stays.html");
        page.html = page.html.replacen("2 diárias", "1 mês", 1);
        let w = web(vec![("www.booking.com", page)]);
        let trip = on("2027-03-12", "2027-03-14", 2);
        let sites = ["booking_stays".to_owned()];
        let got = (w.stays("Belo Horizonte", &trip, true, &sites, Sort::Price, 10, 0))
            .await
            .unwrap();
        let caveats = &got.sites[0].caveats;
        assert!(
            caveats
                .iter()
                .any(|c| c.starts_with("1 of its places have a total but no night count")),
            "{caveats:?}"
        );
    }

    #[tokio::test]
    async fn a_site_with_no_place_page_takes_no_turn_to_be_opened() {
        let w = web(vec![
            ("www.google.com", fixture("google-hotels-trip.html")),
            (GRAN, fixture("google-hotels-place.html")),
            ("www.booking.com", fixture("booking-stays.html")),
        ]);
        let trip = on("2026-12-14", "2026-12-16", 1);
        let sites = ["google_hotels".to_owned(), "booking_stays".to_owned()];
        let got = (w.stays("Itaim Bibi", &trip, true, &sites, Sort::Price, 10, 3))
            .await
            .unwrap();
        // Booking's places sort among Google's, and have no page of their own to open.
        let gran = got.stays.iter().position(|s| s.url == GRAN).unwrap();
        assert!(gran >= 3, "no Booking place sorts before it: {gran}");
        assert!(got.stays[gran].address.is_some());
    }

    /// Google could not take the dates asked (they had passed) and priced other nights, but the
    /// links it built went on saying the dates asked: only its date box says what it priced.
    #[tokio::test]
    async fn a_page_that_priced_other_nights_than_its_links_say_is_said_to() {
        let w = web(vec![(
            "www.google.com",
            fixture("google-hotels-other-dates.html"),
        )]);
        let trip = on("2026-01-10", "2026-01-12", 1);
        let got = (w.stays("Itaim Bibi", &trip, true, &[], Sort::Price, 10, 0))
            .await
            .unwrap();
        let site = &got.sites[0];
        assert_eq!(site.observed, seen("2027-01-27", "2027-01-28", 1));
        assert!(
            (site.caveats.iter())
                .any(|c| c.starts_with("its page priced 2027-01-27 to 2027-01-28, not the")),
            "{:?}",
            site.caveats
        );
    }

    #[tokio::test]
    async fn a_place_page_that_priced_other_nights_says_so_on_its_place() {
        let mut place = fixture("google-hotels-place.html");
        place.html = place
            .html
            .replace("2026-12-14,2026-12-16", "2027-03-23,2027-03-25");
        let w = web(vec![
            ("www.google.com", fixture("google-hotels-trip.html")),
            (GRAN, place),
        ]);
        let trip = on("2026-12-14", "2026-12-16", 1);
        let got = (w.stays("Itaim Bibi", &trip, true, &[], Sort::Price, 10, 3))
            .await
            .unwrap();
        // The results priced the trip; only the place's own page did not.
        assert!(got.sites[0].caveats.is_empty());
        let gran = &got.stays[2];
        assert_eq!(
            gran.warnings,
            [
                "its own page priced 2027-03-23 to 2027-03-25, not the 2026-12-14 to 2026-12-16 \
                 asked: its prices are for other nights"
            ]
        );
        // The results and the place's page alike: their addresses are the site file's.
        assert!(w.browser.vetted.lock().unwrap().iter().all(|v| *v));
    }

    /// The address the saved list gives Gran Chevalier Hotel, which the saved place page is for.
    const GRAN: &str = "https://www.google.com/travel/hotels/entity/ChgI0ciG5vyu68qOARoLL2cvMXRmNTkwMmYQAQ?q=hot%C3%A9is+em+Itaim+Bibi,+S%C3%A3o+Paulo&hl=pt-BR&gl=br&curr=BRL&ts=CAESBgoCCAMQARocEhoSFAoHCOoPEAwYDhIHCOoPEAwYEBgCMgIIAQ";

    #[tokio::test]
    async fn a_place_s_own_page_adds_its_address_and_every_provider_s_offer() {
        let w = web(vec![
            ("www.google.com", fixture("google-hotels-trip.html")),
            (GRAN, fixture("google-hotels-place.html")),
        ]);
        let trip = on("2026-12-14", "2026-12-16", 1);
        let got = (w.stays("Itaim Bibi", &trip, true, &[], Sort::Price, 10, 3))
            .await
            .unwrap();
        // The page priced what was asked: nothing to say.
        let site = &got.sites[0];
        assert_eq!(site.observed, seen("2026-12-14", "2026-12-16", 1));
        assert!(site.caveats.is_empty(), "{:?}", site.caveats);
        let titles: Vec<_> = got.stays.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "ibis budget São Paulo Jardins",
                "Hotel Garden",
                "Gran Chevalier Hotel"
            ]
        );
        let gran = &got.stays[2];
        assert_eq!(gran.url, GRAN);
        assert_eq!(
            gran.address.as_deref(),
            Some("R. Joaquim Floriano, 261 - Itaim Bibi, São Paulo - SP, 04534-010")
        );
        assert_eq!(gran.neighborhood.as_deref(), Some("Itaim Bibi"));
        // Each provider once, cheapest first, the first five: Booking.com's featured offer is
        // the one it lists, not the rooms under it.
        let offers: Vec<_> = (gran.offers.iter())
            .map(|o| (o.provider.as_str(), o.price))
            .collect();
        assert_eq!(
            offers,
            [
                ("Gran Chevalier Hotel", 330.0),
                ("Trip.com", 333.0),
                ("trivago.com.br", 333.0),
                ("Decolar", 369.0),
                ("Booking.com", 370.0),
            ]
        );
        assert_eq!(
            gran.offers[1].cancellation.as_deref(),
            Some("Cancelamento gratuito até 12 de dez.")
        );
        assert_eq!(gran.offers[2].cancellation, None);
        assert_eq!(gran.offers[3].guests, Some(2));
        assert!(gran.warnings.is_empty(), "{:?}", gran.warnings);
        // The other two opened the results page again, which lists no offers: said so, not a
        // success with nothing.
        for s in &got.stays[..2] {
            assert!(s.offers.is_empty() && s.address.is_none());
            assert_eq!(s.warnings.len(), 1, "{:?}", s.warnings);
            assert!(s.warnings[0].starts_with("its own page listed no offers"));
        }
        // None asked for, none opened.
        let got = (w.stays("Itaim Bibi", &trip, true, &[], Sort::Price, 10, 0))
            .await
            .unwrap();
        assert!(
            (got.stays.iter()).all(|s| s.offers.is_empty() && s.warnings.is_empty()),
            "{:?}",
            got.stays
        );
    }

    #[test]
    fn a_price_far_below_the_other_offers_is_flagged() {
        let offer = |provider: &str, price: f64, guests: Option<u8>| StayOffer {
            cashback: None,
            effective_price: None,
            provider: provider.into(),
            price,
            cancellation: None,
            guests,
        };
        // #154: R$ 337 on Agoda against R$ 816, 841 and 926 for the same night.
        let outlier = [
            offer("Agoda", 337.0, Some(2)),
            offer("trivago", 816.0, Some(2)),
            offer("the hotel", 841.0, Some(2)),
            offer("Booking.com", 926.0, Some(2)),
        ];
        let got = warnings(&outlier, "BRL", 2);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(
            got[0].starts_with(
                "its cheapest offer, BRL 337 on Agoda, is 60% below the median BRL 841 of the \
                 other 3 offers: check it"
            ),
            "{got:?}"
        );
        // Sixteen offers of a place that measured R$ 330 to R$ 370: ordinary.
        let spread: Vec<_> = [330.0, 333.0, 333.0, 369.0, 370.0, 370.0, 370.0]
            .iter()
            .map(|p| offer("p", *p, Some(1)))
            .collect();
        assert!(warnings(&spread, "BRL", 1).is_empty());
        // Three offers are enough to compare, two are not.
        assert_eq!(warnings(&outlier[..3], "BRL", 2).len(), 1);
        assert!(warnings(&outlier[..2], "BRL", 2).is_empty());
        // Offers for other guests than asked.
        let got = warnings(&spread, "BRL", 3);
        assert_eq!(
            got,
            ["its cheapest offer is priced for 1 guest, not the 3 adults asked"]
        );
        assert!(warnings(&[], "BRL", 2).is_empty());
        // Offers for one guest don't set the median for two.
        let mixed = [
            offer("Agoda", 337.0, Some(2)),
            offer("a", 340.0, Some(1)),
            offer("b", 345.0, Some(1)),
            offer("c", 350.0, Some(1)),
            offer("trivago", 816.0, Some(2)),
            offer("the hotel", 841.0, Some(2)),
        ];
        let got = warnings(&mixed, "BRL", 2);
        assert!(got[0].contains("BRL 828 of the other 2 offers"), "{got:?}");
    }

    fn stay(title: &str) -> Stay {
        Stay {
            title: title.into(),
            price: Some(343.0),
            total: Some(1028.0),
            taxes: Some(58.0),
            currency: Some("BRL".into()),
            site: "google_hotels".into(),
            provider: Some("Booking.com".into()),
            cashback: None,
            effective_price: None,
            url: "https://s.test/h".into(),
            stars: Some(4),
            rating: Some(4.5),
            reviews: Some(6714),
            sponsored: true,
            address: Some("Rua A, 1".into()),
            neighborhood: Some("Savassi".into()),
            offers: vec![
                StayOffer {
                    cashback: None,
                    effective_price: None,
                    provider: "Booking.com".into(),
                    price: 343.0,
                    cancellation: Some("Cancelamento gratuito até 12 de dez.".into()),
                    guests: Some(2),
                },
                StayOffer {
                    cashback: None,
                    effective_price: None,
                    provider: "Agoda".into(),
                    price: 350.0,
                    cancellation: None,
                    guests: None,
                },
            ],
            warnings: vec!["check the price".into()],
            nights: None,
        }
    }

    fn requested() -> Requested {
        Requested {
            checkin: "2026-12-30".into(),
            checkout: "2027-01-02".into(),
            nights: 3,
            adults: 2,
        }
    }

    #[test]
    fn stay_lines_say_a_night_the_total_and_who_sells_it() {
        let got = Stayed {
            via: Default::default(),
            requested: requested(),
            stays: vec![stay("Mercure")],
            sites: vec![SiteAnswer {
                site: "google_hotels".into(),
                url: "https://s.test/".into(),
                stays_total: 1,
                more: false,
                observed: seen("2026-12-30", "2027-01-02", 2),
                caveats: vec!["its prices are for 2".into()],
                error: None,
            }],
            skipped: Vec::new(),
            warnings: Vec::new(),
        };
        assert_eq!(
            got.markdown(),
            "Asked: 2026-12-30 to 2027-01-02 (3 nights), 2 adults\n\n\
             1. [Mercure](https://s.test/h): BRL 343.00 a night · BRL 1028.00 in all with 58.00 of taxes · \
             google_hotels · by Booking.com · 4 stars · rated 4.5/5, 6714 reviews · sponsored\n\
             \x20  Where: Rua A, 1 · Savassi\n\
             \x20  Offers a night: Booking.com BRL 343.00 (2 guests, Cancelamento gratuito até 12 \
             de dez.); Agoda BRL 350.00\n\
             \x20  Warning: check the price\n\
             \nSites:\n- google_hotels: 1 places (https://s.test/), priced for 2026-12-30 to \
             2027-01-02, 2 adults\n  - its prices are for 2"
        );
    }

    #[test]
    fn every_stay_is_cut_and_still_the_result() {
        let long = "q".repeat(2 * NET);
        let mut place = stay(&long);
        place.address = Some(long.clone());
        place.offers[0].provider = long.clone();
        place.offers[0].cancellation = Some(long.clone());
        place.warnings = vec![long.clone()];
        let got = Stayed {
            via: Default::default(),
            requested: requested(),
            stays: vec![place],
            sites: vec![SiteAnswer {
                site: "google_hotels".into(),
                url: format!("https://s.test/?q={long}"),
                stays_total: 1,
                more: false,
                observed: None,
                caveats: vec![long.clone()],
                error: None,
            }],
            skipped: vec![Skipped {
                site: "s".into(),
                error: Failure::new(Code::Other, long.clone()),
            }],
            warnings: Vec::new(),
        };
        netted_both(&got, got.markdown());
    }

    #[test]
    fn a_trip_that_cannot_be_says_what_to_fix() {
        let why = |checkin, checkout, adults| {
            let e = trip(checkin, checkout, adults).err().unwrap();
            let f = Failure::of(&e);
            assert_eq!(f.code, Code::InvalidInput);
            f.message
        };
        assert!(why("30/12/2099", "2100-01-02", 2).contains("as 2026-12-30"));
        assert!(why("2020-01-01", "2020-01-02", 2).contains("in the past"));
        assert!(why("2099-12-30", "2099-12-30", 2).contains("not after"));
        assert!(why("2099-12-30", "2099-12-31", 0).contains("1 to 20"));
        assert!(why("2099-12-30", "2099-12-31", 21).contains("1 to 20"));
        assert_eq!(trip("2099-12-30", "2100-01-02", 2).unwrap().nights(), 3);
    }
}
