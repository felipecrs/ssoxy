//! `ssoxy web catalog check`: a site's test case, run for real through the browser the config picked.
use super::Web;
use crate::browser::Browse;
use crate::case::Case;
use crate::check::{Checked, Env, Status, today};
use crate::failure::{Code, Failure};
use crate::sites::Site;
use anyhow::{Context, Result};
use std::time::Instant;

impl<B: Browse> Web<B> {
    /// Why the browser that loads the pages can't be reached, when it can't be: nothing is
    /// checked then.
    pub async fn browser_problem(&self) -> Option<Failure> {
        let why = self.browser.unreachable().await?;
        let said = "ssoxy can't reach your browser, so nothing was checked";
        Some(Failure::new(Code::ExtensionNotConnected, said).user(why))
    }

    /// How this run loads pages, for a report: the config's method, and the browser that loads
    /// them when ssoxy knows which (the one the extension answers in, or its own).
    pub async fn env(&self) -> Env {
        let how = self.loaded().await;
        Env::here(&how.method, how.browser, how.started_by)
    }

    /// Loads `site`'s results page for its case's sample query, once, as a tool call does, and
    /// judges what the site's definition reads from it. It is one page load, by the same path
    /// as every tool's: in the user's browser under the extension, never by another way. It
    /// waits for no one to answer a page: a check is a site that needs the user, which is its
    /// result, and the caller runs sites one at a time.
    pub async fn check(&self, site: &Site) -> Result<Checked> {
        let case = site.test.as_ref();
        let case = case.with_context(|| format!("`{}` has no `test`", site.id))?;
        let mut checked = Checked::new(site).context("a site with a `test`")?;
        let started = Instant::now();
        let read = match case.url(site, today()) {
            Ok(url) => self.read(site, &url, &case.query).await,
            // A definition whose address can't be built is broken, not a reason to stop.
            Err(e) => Err(Failure::new(Code::InvalidInput, format!("{e:#}")).into()),
        };
        checked.took_ms = started.elapsed().as_millis() as u64;
        Ok(match read {
            Ok((items, about, ..)) => judged(checked, site, case, &items, &about),
            Err(e) => checked.failed(&Failure::of(&e)),
        })
    }
}

/// `site`'s case run against `html`, a page saved for it (`ssoxy web catalog new` saves one): the
/// same judgment as a real run, with no browser and no network.
pub fn saved(site: &Site, html: &str) -> Result<Checked> {
    let case = site.test.as_ref();
    let case = case.with_context(|| format!("`{}` has no `test`", site.id))?;
    let checked = Checked::new(site).context("a site with a `test`")?;
    let started = Instant::now();
    let url = case.url(site, today())?;
    let page = crate::page::Page::from_html(url.as_str(), html);
    let mut checked = match site.read(&page, &case.query) {
        Ok((items, about)) => judged(checked, site, case, &items, &about),
        Err(_) => {
            let mut c = checked;
            c.code = Some(Code::Unfinished.as_str().to_owned());
            c.why = "the saved page has no list where the entry's `each` looks".to_owned();
            c
        }
    };
    checked.took_ms = started.elapsed().as_millis() as u64;
    Ok(checked)
}

/// `checked` with what `case` finds in the results the site's definition read.
fn judged(
    mut checked: Checked,
    site: &Site,
    case: &Case,
    items: &[crate::sites::Item],
    about: &crate::sites::Item,
) -> Checked {
    let verdict = case.judge(site, items, about);
    checked.results = Some(verdict.results);
    checked.complete = Some(verdict.complete);
    checked.missing = verdict.missing.clone();
    match verdict.why_not(case) {
        None => checked.status = Status::Works,
        Some((code, why)) => {
            checked.status = Status::Broken;
            checked.code = Some(code.to_owned());
            checked.why = why;
        }
    }
    checked
}

#[cfg(test)]
mod tests {
    use super::super::tests::web;
    use crate::check::Status;
    use crate::failure::Reason;
    use crate::page::Page;
    use crate::sites::Sites;

    fn saved(name: &str, url: &str) -> Page {
        let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
        Page::from_html(url, std::fs::read_to_string(path).unwrap())
    }

    async fn checked(id: &str, host: &'static str, page: Page) -> crate::check::Checked {
        let w = web(vec![(host, page)]);
        let site = w.sites().iter().find(|s| s.id == id).unwrap();
        w.check(site).await.unwrap()
    }

    #[tokio::test]
    async fn a_page_with_the_results_the_case_asks_for_works() {
        let page = saved("bing.html", "about:blank");
        let got = checked("bing", "www.bing.com", page).await;
        assert_eq!(got.status, Status::Works, "{got:?}");
        assert_eq!((got.results, got.complete), (Some(10), Some(10)));
        assert!(got.line().starts_with("works       bing"), "{}", got.line());
    }

    #[tokio::test]
    async fn a_page_that_loads_without_results_is_broken() {
        let page = Page::from_html(
            "about:blank",
            "<html><body><div id='b_results'><p>Nothing here</p></div></body></html>",
        );
        let got = checked("bing", "www.bing.com", page).await;
        assert_eq!(got.status, Status::Broken, "{got:?}");
        assert_eq!(got.code.as_deref(), Some("no_results"), "{got:?}");
        assert_eq!(got.results, Some(0));
    }

    #[tokio::test]
    async fn a_captcha_or_a_sign_in_page_says_nothing_of_the_definition() {
        let sorry = saved(
            "google-sorry.html",
            "https://www.bing.com/sorry/index?continue=x",
        );
        let got = checked("bing", "www.bing.com", sorry).await;
        assert_eq!(
            (got.status, got.code.as_deref(), got.reason),
            (Status::Blocked, Some("needs_user"), Some(Reason::Captcha))
        );
        let wall = saved(
            "mercadolivre-signin.html",
            "https://www.mercadolivre.com.br/gz/account-verification?go=x",
        );
        let got = checked("mercadolivre", "lista.mercadolivre.com.br", wall).await;
        assert_eq!(
            (got.status, got.code.as_deref(), got.reason),
            (Status::SignIn, Some("needs_user"), Some(Reason::SignIn))
        );
        // What the page's address holds stays out of the answer, as text and as JSON.
        let json = serde_json::to_string(&got).unwrap();
        for out in [got.why.clone(), got.line(), json] {
            assert!(!out.contains("account-verification"), "{out}");
            assert!(!out.contains("go=x"), "{out}");
        }
    }

    #[tokio::test]
    async fn a_page_that_never_loads_says_nothing_of_the_definition() {
        // The fake browser has no page for the host, as a real one has none with the network
        // down: a plain error, with no failure attached.
        let w = web(vec![]);
        let site = w.sites().iter().find(|s| s.id == "bing").unwrap();
        let got = w.check(site).await.unwrap();
        assert_eq!(
            (got.status, got.code.as_deref()),
            (Status::Unreachable, Some("other")),
            "{got:?}"
        );
    }

    #[tokio::test]
    async fn flights_and_promotions_are_checked_too() {
        let page = saved("google-flights.html", "about:blank");
        let got = checked("google_flights", "www.google.com", page).await;
        assert_eq!(got.status, Status::Works, "{got:?}");
        let page = saved("comparemania-promos.html", "about:blank");
        let got = checked("comparemania_promos", "www.comparemania.com.br", page).await;
        assert_eq!(got.status, Status::Works, "{got:?}");
        assert_eq!(got.query, "");
    }

    #[tokio::test]
    async fn only_a_site_with_a_case_can_be_checked() {
        let w = web(vec![]);
        let mine = Sites::parse(
            r#"{"entries": [{"id": "mine", "name": "Mine", "kind": "site",
                "url": "https://mine.test/?q={query}", "each": "li", "fields": {"title": "a"}}]}"#,
        )
        .unwrap();
        let e = w.check(mine.iter().next().unwrap()).await.unwrap_err();
        assert_eq!(e.to_string(), "`mine` has no `test`");
    }

    #[tokio::test]
    async fn a_stay_is_checked_for_a_trip_a_month_ahead() {
        let page = saved("google-hotels.html", "about:blank");
        let got = checked("google_hotels", "www.google.com", page).await;
        assert_eq!(got.status, Status::Works, "{got:?}");
        // The ads on top of its list come without a price: the places count.
        assert_eq!((got.results, got.complete), (Some(7), Some(4)), "{got:?}");
        assert_eq!(got.missing["price"], 3);
    }

    /// A report says whose browser loaded the pages as the browser does, not by a default: under
    /// `extension` that is the user's, unless `render` has ssoxy's own do it.
    #[tokio::test]
    async fn the_report_says_whose_browser_loaded_the_pages() {
        use super::super::tests::{Fake, web_with};
        use crate::browser::Via;
        use crate::tools::StartedBy;
        for (via, started_by) in [(Via::Own, StartedBy::Ssoxy), (Via::User, StartedBy::User)] {
            let w = web_with(via, Fake::default()).with_method("extension");
            let env = w.env().await;
            assert_eq!(
                (env.method.as_str(), env.started_by),
                ("extension", started_by)
            );
        }
    }
}
