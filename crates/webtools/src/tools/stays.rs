//! `search_stays`: places to stay for a trip, from the `stay` sites side by side, as
//! `search_products` searches the stores.
use super::{Loaded, Sort, Web, at_least_one, given, merge, net, noted};
use crate::browser::Browse;
use crate::failure::{Code, Failure};
use crate::items::{self, Stay};
use crate::sites::{ADULTS_MAX, Kind, Trip};
use anyhow::Result;
use futures_util::future::join_all;
use jiff::civil::Date;
use serde::Serialize;

#[derive(Serialize, schemars::JsonSchema)]
pub struct Stayed {
    /// Every site's places, cheapest night first when sorted by price.
    pub stays: Vec<Stay>,
    /// What each lodging site answered.
    pub sites: Vec<SiteAnswer>,
    /// Default lodging sites left out, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// How the pages were loaded.
    pub via: Loaded,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct SiteAnswer {
    pub site: String,
    /// The results page searched.
    pub url: String,
    /// How many places it listed.
    pub found: usize,
    /// It listed more than `per_site`: these are its first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// Where its prices may not be for the trip asked: other nights, or its own guests.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub caveats: Vec<String>,
    /// Why the site gave no answer, and what to do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

impl Stayed {
    /// No site answered, not even with nothing found.
    pub fn failed(&self) -> bool {
        self.stays.is_empty() && self.sites.iter().all(|s| s.error.is_some())
    }

    pub fn markdown(&self) -> String {
        let mut out = String::new();
        for (i, s) in self.stays.iter().enumerate() {
            out += &format!("{}. [{}]({})", i + 1, net(&s.title), net(&s.url));
            let cur = net(s.currency.as_deref().unwrap_or(""));
            let mut facts = Vec::new();
            if let Some(p) = s.price {
                facts.push(format!("{cur} {p:.2} a night").trim().to_owned());
            }
            if let Some(t) = s.total {
                facts.push(format!("{cur} {t:.2} in all").trim().to_owned());
            }
            facts.push(net(&s.site));
            facts.extend(s.provider.as_deref().map(|p| format!("by {}", net(p))));
            facts.extend(s.stars.map(|n| format!("{n} stars")));
            if let Some(r) = s.rating {
                let n = (s.reviews).map_or(String::new(), |n| format!(", {n} reviews"));
                facts.push(format!("rated {r}/5{n}"));
            }
            if s.sponsored {
                facts.push("sponsored".into());
            }
            out += &format!(": {}\n", facts.join(" · "));
        }
        out += "\nSites:";
        for s in &self.sites {
            let (site, url) = (net(&s.site), net(&s.url));
            match &s.error {
                Some(e) => out += &format!("\n- {site}: {}", net(&e.to_string())),
                None => out += &format!("\n- {site}: {} places ({url})", s.found),
            }
            for c in &s.caveats {
                out += &format!("\n  - {}", net(c));
            }
        }
        for s in &self.skipped {
            out += &format!("\n- skipped {}", net(s));
        }
        noted(out, &self.notice)
    }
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
    // Today somewhere on Earth: no time zone is more than a day from UTC's date.
    let today = (jiff::tz::Offset::UTC.to_datetime(jiff::Timestamp::now())).date();
    if checkin < today.yesterday().unwrap_or(today) {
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

impl<B: Browse + 'static> Web<B> {
    /// Searches `sites` (every default lodging site when empty) side by side for places to stay
    /// at `place` on `trip`. `adults_named` says the agent asked for a number of adults, which
    /// a site whose address can't say it ignores.
    pub async fn stays(
        &self,
        place: &str,
        trip: &Trip,
        adults_named: bool,
        sites: &[String],
        sort: Sort,
        per_site: usize,
    ) -> Result<Stayed> {
        self.in_call(async {
            given(place)?;
            at_least_one("per_site", per_site)?;
            let (chosen, skipped) = self.chosen(Kind::Stay, Some(sites)).await?;
            if chosen.is_empty() {
                let code = match skipped.is_empty() {
                    true => Code::Other,
                    false => self.no_user_browser_code(),
                };
                let why = match skipped.is_empty() {
                    true => "no lodging site is defined".to_owned(),
                    false => format!(
                        "no lodging site can be searched now:\n{}",
                        skipped.join("\n")
                    ),
                };
                return Err(Failure::new(code, why).into());
            }
            let answers = join_all(chosen.iter().map(|s| async move {
                let url = s.stay_url(place, trip)?;
                let got = self.read(s, &url, place).await;
                anyhow::Ok((
                    *s,
                    url,
                    got.map(|(items, ..)| items::stays(items, &s.id, s.style())),
                ))
            }))
            .await;
            let (mut lists, mut answered) = (Vec::new(), Vec::new());
            for answer in answers {
                let (s, url, got) = answer?;
                let mut caveats = Vec::new();
                let (found, truncated, error) = match got {
                    Ok((mut found, total)) => {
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
                        // Places with a price before those without (ads alone, which Google
                        // lists first), kept in order.
                        found.sort_by_key(|s| s.price.is_none());
                        found.truncate(per_site);
                        (found, total > per_site, None)
                    }
                    Err(e) => (Vec::new(), false, Some(Failure::of(&e))),
                };
                // Prices for other guests than asked: only a site that can't be told says so,
                // unless it prices for as many as asked.
                if adults_named && !s.url.contains("{adults}") && s.adults != Some(trip.adults) {
                    caveats.push(match s.adults {
                        Some(n) => {
                            format!("its address can't say how many adults: its prices are for {n}")
                        }
                        None => "its address can't say how many adults: its prices are for the \
                                 guests it assumes"
                            .into(),
                    });
                }
                answered.push(SiteAnswer {
                    site: s.id.clone(),
                    url: url.into(),
                    found: found.len(),
                    truncated,
                    caveats,
                    error,
                });
                lists.push(found);
            }
            Ok(Stayed {
                stays: merge(lists, sort, |s| s.price),
                sites: answered,
                skipped,
                via: self.loaded().await,
                notice: self.notice(),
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
    use crate::tools::tests::{netted_both, web};

    fn google_hotels() -> Page {
        let html = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/google-hotels.html"
        ))
        .unwrap();
        Page::from_html("about:blank", html)
    }

    #[tokio::test]
    async fn stays_sort_by_a_night_and_say_what_the_site_did_not_take() {
        let w = web(vec![("www.google.com", google_hotels())]);
        // The page priced 3 nights.
        let three = trip("2099-12-30", "2100-01-02", 2).unwrap();
        let got = (w.stays("Belo Horizonte", &three, false, &[], Sort::Price, 10))
            .await
            .unwrap();
        let prices: Vec<f64> = got.stays.iter().filter_map(|s| s.price).collect();
        assert_eq!(prices, [115.0, 192.0, 343.0, 396.0]);
        // The ad alone, unpriced, last.
        assert!(got.stays[4].sponsored);
        let site = &got.sites[0];
        assert_eq!((site.site.as_str(), site.found), ("google_hotels", 5));
        assert!(site.url.contains("30%2F12%2F2099"), "{}", site.url);
        assert!(site.caveats.is_empty(), "{:?}", site.caveats);
        // Other nights than the page priced, and adults the address can't say.
        let two = trip("2099-12-30", "2100-01-01", 3).unwrap();
        let got = (w.stays("Belo Horizonte", &two, true, &[], Sort::Relevance, 2))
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
        assert!(site.truncated);
        assert_eq!(site.caveats.len(), 2, "{:?}", site.caveats);
        assert!(site.caveats[0].starts_with("4 of its places are priced for 3 nights, not the 2"));
        assert_eq!(
            site.caveats[1],
            "its address can't say how many adults: its prices are for 2"
        );
        // As many adults as the site prices for: nothing to say.
        let named = trip("2099-12-30", "2100-01-02", 2).unwrap();
        let got = (w.stays("Belo Horizonte", &named, true, &[], Sort::Price, 10))
            .await
            .unwrap();
        assert!(
            got.sites[0].caveats.is_empty(),
            "{:?}",
            got.sites[0].caveats
        );
    }

    fn stay(title: &str) -> Stay {
        Stay {
            title: title.into(),
            price: Some(343.0),
            total: Some(1028.0),
            currency: Some("BRL".into()),
            site: "google_hotels".into(),
            provider: Some("Booking.com".into()),
            url: "https://s.test/h".into(),
            stars: Some(4),
            rating: Some(4.5),
            reviews: Some(6714),
            sponsored: true,
            nights: None,
        }
    }

    #[test]
    fn stay_lines_say_a_night_the_total_and_who_sells_it() {
        let got = Stayed {
            via: Default::default(),
            stays: vec![stay("Mercure")],
            sites: vec![SiteAnswer {
                site: "google_hotels".into(),
                url: "https://s.test/".into(),
                found: 1,
                truncated: false,
                caveats: vec!["its prices are for 2".into()],
                error: None,
            }],
            skipped: Vec::new(),
            notice: None,
        };
        assert_eq!(
            got.markdown(),
            "1. [Mercure](https://s.test/h): BRL 343.00 a night · BRL 1028.00 in all · \
             google_hotels · by Booking.com · 4 stars · rated 4.5/5, 6714 reviews · sponsored\n\
             \nSites:\n- google_hotels: 1 places (https://s.test/)\n  - its prices are for 2"
        );
    }

    #[test]
    fn every_stay_is_cut_and_still_the_result() {
        let long = "q".repeat(2 * NET);
        let got = Stayed {
            via: Default::default(),
            stays: vec![stay(&long)],
            sites: vec![SiteAnswer {
                site: "google_hotels".into(),
                url: format!("https://s.test/?q={long}"),
                found: 1,
                truncated: false,
                caveats: vec![long.clone()],
                error: None,
            }],
            skipped: vec![long.clone()],
            notice: None,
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
