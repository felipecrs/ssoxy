//! `cashback` with `history`: what each program paid at a store over the last days, from the
//! cashback site's page of it, which its definition's `history` says how to find and read.
use super::{TIERS, Web, server_error};
use crate::browser::{Browse, Load, Via};
use crate::failure::{Code, Failure, Reason};
use crate::items::{Offer, Recent};
use crate::page::Tier;
use crate::sites::{History, Site, lookup};
use anyhow::Result;
use dom_query::Document;
use jiff::civil::Date;
use serde_json::Value;
use std::collections::BTreeMap;
use url::Url;

/// The days `history` covers, today's included.
const DAYS: i64 = 30;

/// The UTC day: a site west of it is a few hours short of it, which asks for no record yet.
fn today() -> Date {
    jiff::tz::Offset::UTC
        .to_datetime(jiff::Timestamp::now())
        .date()
}

/// What each of `offers` paid on each day of `page`'s record from `from` through `to`, the
/// highest of a day's entries (CompareMania writes several): none for a program the page has no
/// record of.
fn paid(history: &History, page: &str, offers: &[Offer], from: Date, to: Date) -> Vec<Vec<f64>> {
    let doc = Document::from(page);
    let day = |d: &Value| {
        let date = lookup(d, &history.date)?.as_str()?.get(..10)?;
        let date = date.parse::<Date>().ok()?;
        let value = lookup(d, &history.value)?;
        let value = value.as_f64().or_else(|| value.as_str()?.parse().ok())?;
        (from..=to).contains(&date).then_some((date, value))
    };
    (offers.iter())
        .map(|o| {
            let pattern = match o.kind.as_str() {
                "cashback" => &history.cashback,
                _ => &history.points,
            };
            let path = format!("/{}", o.program.replace('~', "~0").replace('/', "~1"));
            let data = crate::embedded::data(&doc, pattern, &path).ok();
            let entries = data.as_ref().and_then(|v| lookup(v, &path)?.as_array());
            let mut days: BTreeMap<Date, f64> = BTreeMap::new();
            for (date, value) in entries.into_iter().flatten().filter_map(day) {
                days.entry(date)
                    .and_modify(|best| *best = best.max(value))
                    .or_insert(value);
            }
            days.into_values().collect()
        })
        .collect()
}

/// The middle and the highest of `paid`; nothing for no day.
fn recent(mut paid: Vec<f64>) -> Option<Recent> {
    paid.sort_by(f64::total_cmp);
    let best = *paid.last()?;
    let mid = paid.len() / 2;
    let usual = match paid.len() % 2 {
        0 => (paid[mid - 1] + paid[mid]) / 2.0,
        _ => paid[mid],
    };
    let cents = |x: f64| (x * 100.0).round() / 100.0;
    Some(Recent {
        usual: cents(usual),
        best: cents(best),
        days: u32::try_from(paid.len()).unwrap_or(u32::MAX),
    })
}

impl<B: Browse> Web<B> {
    /// Fills each of `offers`' `last_30d` from the history page that the store's page at
    /// `store_page` links to (`link`), as `source`'s `history` reads it.
    pub(crate) async fn history(
        &self,
        source: &Site,
        store_page: &Url,
        link: Option<&str>,
        offers: &mut [Offer],
    ) -> Result<()> {
        let Some(history) = &source.history else {
            let f = Failure::new(
                Code::Unsupported,
                format!("{} keeps no rate history ssoxy can read", source.name),
            );
            return Err(f.into());
        };
        // Only the store page's own host: the link is what a page says.
        let link = (link.and_then(|l| store_page.join(l).ok()))
            .filter(|l| l.host_str() == store_page.host_str() && l.scheme() == store_page.scheme());
        let Some(link) = link else {
            return Err(self.no_link(source, store_page).await);
        };
        let to = today();
        let from = to.saturating_sub(jiff::Span::new().days(DAYS - 1));
        let url = history.url(&link, from, to);
        let load = Load {
            // The address is on the page the site's own definition read.
            vetted: true,
            ..Load::default()
        };
        let (days, page) = self
            .visit(&url, load, source.browser, |p| {
                let days = paid(history, &p.html, offers, from, to);
                let found = days.iter().any(|d| !d.is_empty());
                (days, Ok(found))
            })
            .await?;
        if days.iter().all(Vec::is_empty) {
            if let Some(f) = server_error(&page, &url) {
                return Err(self.loaded_failure(f).await.into());
            }
            // A site that shows its history to signed-in visitors only sends others away.
            if page.url.path() != url.path() {
                let why = "sent the browser away from its rate history, as it does a visitor \
                           who isn't signed in";
                return Err(self.signed_out(source, &url, why).await);
            }
            let f = Failure::new(
                Code::Unfinished,
                format!(
                    "{}'s page of the store's rate history held none",
                    source.name
                ),
            )
            .agent("Use the offers without their history.");
            return Err(self.loaded_failure(f).await.into());
        }
        for (offer, days) in offers.iter_mut().zip(days) {
            offer.last_30d = recent(days);
        }
        Ok(())
    }
}

impl<B: Browse> Web<B> {
    /// Why the store page at `page` had no link to the history: without the user's session it has
    /// none, and with it the page may have changed.
    async fn no_link(&self, source: &Site, page: &Url) -> anyhow::Error {
        let (host, name) = (page.host_str().unwrap_or_default(), &source.name);
        let f = if self.browser.via() == Via::Own {
            // It copies the session in only for a sign-in wall, which a missing link is not.
            Failure::new(
                Code::ExtensionRequired,
                format!(
                    "{name} shows no link to its rate history to ssoxy's own browser, which \
                     reads that page without the user's session"
                ),
            )
            .user(format!(
                "For {name}'s rate history, sign in to {host} in your browser and use the \
                 `extension` method with no `render`."
            ))
        } else if !TIERS
            .try_with(|t| t.borrow().contains(&(Tier::Browser, false)))
            .unwrap_or_default()
        {
            Failure::new(
                Code::SiteNotAllowed,
                format!(
                    "{host} isn't allowed in the ssoxy extension, so its page came without the \
                     user's session and without the link to its rate history"
                ),
            )
            .user(format!(
                "Open {host} in your browser, click the ssoxy extension icon and click \"Allow\"."
            ))
        } else {
            let why = "shows no link to its rate history, as to a visitor who isn't signed in \
                       (or its page changed)";
            return self.signed_out(source, page, why).await;
        };
        let f = f
            .host(host)
            .agent("Use the offers without their history, or ask the user (see `user`).");
        self.loaded_failure(f).await.into()
    }

    /// Why `source` gave no history: it asks for the user's session at `page`.
    async fn signed_out(&self, source: &Site, page: &Url, why: &str) -> anyhow::Error {
        let host = page.host_str().unwrap_or_default();
        let f = Failure::needs_user(Reason::SignIn, format!("{} {why}", source.name))
            .host(host)
            .agent("Use the offers without their history, or ask the user and call again.")
            .user(match self.browser.via() {
                Via::User => format!(
                    "Sign in to {host} in your browser, and allow it in the ssoxy extension."
                ),
                Via::Own => {
                    format!("Sign in to {host} in your browser, and run `ssoxy allow add {host}`.")
                }
            });
        self.loaded_failure(f).await.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Page;
    use crate::sites::{Kind, Sites};
    use crate::tools::Answer;
    use crate::tools::tests::{fixture, gated, web, web_user};

    fn offer(program: &str, kind: &str) -> Offer {
        Offer {
            program: program.into(),
            kind: kind.into(),
            rate: String::new(),
            value: None,
            last_30d: None,
        }
    }

    #[test]
    fn a_program_is_read_from_its_kind_s_days_in_the_period() {
        let history: History = serde_json::from_value(serde_json::json!({
            "link": "a", "query": "de={from}&ate={to}",
            "cashback": "var money = ", "points": "var miles = ",
            "date": "/Label", "value": "/Y"
        }))
        .unwrap();
        let page = r#"<script>
            var money = {"Méliuz": [{"Label": "2026-12-01", "Y": 9}, {"Label": "2026-12-02", "Y": 1.5},
                {"Label": "2026-12-03", "Y": 3}, {"Label": "2026-12-04T00:00:00", "Y": "2"},
                {"Label": "2026-12-03", "Y": 1}]};
            var miles = {"Livelo": [{"Label": "2026-12-04", "Y": 4.0}]};
        </script>"#;
        let offers = [
            offer("Méliuz", "cashback"),
            offer("Livelo", "points"),
            // Read from its own kind's data: a points program is not in the cashback one.
            offer("Livelo", "cashback"),
        ];
        let day = |d: &str| d.parse::<Date>().unwrap();
        let got = paid(
            &history,
            page,
            &offers,
            day("2026-12-02"),
            day("2026-12-31"),
        );
        assert_eq!(got, [vec![1.5, 3.0, 2.0], vec![4.0], vec![]]);
        let stats: Vec<_> = got.into_iter().map(recent).collect();
        let is = |usual, best, days| Some(Recent { usual, best, days });
        assert_eq!(stats, [is(2.0, 3.0, 3), is(4.0, 4.0, 1), None]);
        assert_eq!(recent(vec![1.0, 2.0]).unwrap().usual, 1.5);
    }

    const STORE: &str = "https://www.comparemania.com.br/cashback-mercado-livre";

    /// The history page's address today, as CompareMania's definition builds it.
    fn history_url() -> &'static str {
        let sites = Sites::built_in().unwrap();
        let site = sites.get(Kind::Cashback, "comparemania").unwrap();
        let link = "https://www.comparemania.com.br/promocao/graficohistorico/mercado-livre";
        let to = today();
        let from = to.saturating_sub(jiff::Span::new().days(DAYS - 1));
        let url = site
            .history
            .as_ref()
            .unwrap()
            .url(&link.parse().unwrap(), from, to);
        String::from(url).leak()
    }

    #[tokio::test]
    async fn each_program_has_what_it_paid_of_late() {
        let url = history_url();
        assert!(
            url.contains("?dataInicial=20") && url.contains("&dataFinal=20"),
            "{url}"
        );
        let day = |back: i64| {
            let d = today().saturating_sub(jiff::Span::new().days(back));
            d.to_string()
        };
        let mut page = fixture("comparemania-history.html", url);
        for (name, back) in [("{d0}", 0), ("{d1}", 1), ("{d2}", 2)] {
            page.html = page.html.replace(name, &day(back));
        }
        let w = web(vec![
            (STORE, fixture("comparemania.html", STORE)),
            (url, page),
        ]);
        let got = w.cashback("mercadolivre", true).await.unwrap();
        assert!(
            !got.partial(),
            "{:?}",
            got.skipped.first().map(|s| &s.error)
        );
        let is = |usual, best, days| Some(Recent { usual, best, days });
        let of = |p: &str| got.offers.iter().find(|o| o.program == p).unwrap().last_30d;
        assert_eq!(of("Dotz"), is(2.0, 4.0, 3));
        assert_eq!(of("Cuponomia"), is(1.5, 1.5, 1));
        assert_eq!(of("Livelo"), is(0.5, 0.5, 2));
        let text = got.markdown();
        assert!(
            text.contains("last 30 days: usual 2, best 4 (3 days)"),
            "{text}"
        );
        // Without `history`, only the store's page loads.
        let got = w.cashback("mercadolivre", false).await.unwrap();
        assert!(got.offers.iter().all(|o| o.last_30d.is_none()));
    }

    /// The store's page as a visitor who isn't signed in gets it.
    fn no_link() -> Page {
        let mut page = fixture("comparemania.html", STORE);
        page.html = page
            .html
            .replace("/promocao/graficohistorico/", "/elsewhere/");
        page
    }

    #[tokio::test]
    async fn a_store_page_without_the_link_says_why_by_who_loaded_it() {
        let got = (web_user(vec![(STORE, no_link())]).cashback("mercadolivre", true))
            .await
            .unwrap();
        let e = &got.skipped[0].error;
        assert_eq!(
            (e.code, e.reason),
            (Code::NeedsUser, Some(Reason::SignIn)),
            "{e}"
        );
        assert_eq!(got.offers.len(), 3);
        // ssoxy's own browser reads the page with no session: signing in would not change that.
        let got = (web(vec![(STORE, no_link())]).cashback("mercadolivre", true))
            .await
            .unwrap();
        let e = &got.skipped[0].error;
        assert_eq!(e.code, Code::ExtensionRequired, "{e}");
        assert_eq!(got.offers.len(), 3);
        // Nor does the extension's quiet read of a site it hasn't been allowed.
        let w = gated("www.comparemania.com.br", vec![], no_link());
        let got = w.cashback("mercadolivre", true).await.unwrap();
        let e = &got.skipped[0].error;
        assert_eq!(e.code, Code::SiteNotAllowed, "{e}");
        assert_eq!(got.offers.len(), 3);
    }

    #[tokio::test]
    async fn a_visitor_sent_away_from_the_history_keeps_the_offers() {
        let url = history_url();
        let away = Page::from_html("https://www.comparemania.com.br/", "<h1>Comparemania</h1>");
        let w = web(vec![
            (STORE, fixture("comparemania.html", STORE)),
            (url, away),
        ]);
        let got = w.cashback("mercadolivre", true).await.unwrap();
        assert!(got.partial());
        assert_eq!(got.offers.len(), 3);
        let e = &got.skipped[0].error;
        assert_eq!(
            (e.code, e.reason),
            (Code::NeedsUser, Some(Reason::SignIn)),
            "{e}"
        );
    }
}
