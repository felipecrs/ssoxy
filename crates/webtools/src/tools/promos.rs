//! `points_promos`: points promotions that still run, such as a bonus for moving points from a
//! bank to an airline, from the `promo` sites.
use super::{Answer, Loaded, Skipped, Web, net};
use crate::browser::Browse;
use crate::failure::Failure;
use crate::items::{self, Promo};
use crate::sites::Kind;
use anyhow::Result;
use futures_util::future::join_all;
use serde::Serialize;

#[derive(Serialize, schemars::JsonSchema)]
pub struct Promos {
    /// Every site's promotions that haven't ended, in the sites' order.
    pub promos: Vec<Promo>,
    /// What each promotions site answered.
    pub sites: Vec<PromoSite>,
    /// Default promotions sites left out, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<Skipped>,
    /// How the pages were loaded.
    pub via: Loaded,
    /// Something to know about this run, said once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct PromoSite {
    pub site: String,
    /// The page read.
    pub url: String,
    /// How many of its promotions still run and match `program`.
    pub promos_total: usize,
    /// Why the site gave no answer, and what to do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Failure>,
}

impl Answer for Promos {
    fn markdown(&self) -> String {
        Promos::markdown(self)
    }

    fn warnings(&self) -> &[String] {
        &self.warnings
    }

    fn failed(&self) -> bool {
        Promos::failed(self)
    }

    fn partial(&self) -> bool {
        Promos::partial(self)
    }
}

impl Promos {
    /// No site answered, not even with nothing found.
    pub fn failed(&self) -> bool {
        self.promos.is_empty() && self.sites.iter().all(|s| s.error.is_some())
    }

    /// A site failed or was left out: the promos are of the others.
    pub fn partial(&self) -> bool {
        !self.skipped.is_empty() || self.sites.iter().any(|s| s.error.is_some())
    }

    pub fn markdown(&self) -> String {
        let mut out = String::new();
        for (i, p) in self.promos.iter().enumerate() {
            out += &format!("{}. [{}]({})", i + 1, net(&p.title), net(&p.url));
            let mut facts = Vec::new();
            match (&p.from, &p.to) {
                (Some(f), Some(t)) => facts.push(format!("{} → {}", net(f), net(t))),
                (f, t) => facts.extend(f.as_deref().or(t.as_deref()).map(net)),
            }
            facts.extend(p.bonus.map(|b| format!("up to {b}% bonus")));
            facts.extend(p.until.as_deref().map(|u| format!("until {}", net(u))));
            facts.extend(p.kind.as_deref().map(net));
            facts.push(net(&p.site));
            out += &format!(": {}\n", facts.join(" · "));
        }
        out += "\nSites:";
        for s in &self.sites {
            let (site, url) = (net(&s.site), net(&s.url));
            match &s.error {
                Some(e) => out += &format!("\n- {site}: {}", net(&e.to_string())),
                None => out += &format!("\n- {site}: {} promotions ({url})", s.promos_total),
            }
        }
        for s in &self.skipped {
            out += &format!("\n- skipped {}", net(&s.to_string()));
        }
        out
    }
}

impl<B: Browse + 'static> Web<B> {
    /// The promotions that still run on `sites` (every default promotions site when empty),
    /// only those that name `program` when given.
    pub async fn promos(&self, program: Option<&str>, sites: &[String]) -> Result<Promos> {
        self.in_call(async {
            let (chosen, skipped) = self.chosen(Kind::Promo, Some(sites)).await?;
            if chosen.is_empty() {
                let none = "no points promotions site is defined";
                let now = "no points promotions site can be read now";
                return Err(self.none_chosen(&skipped, none, now).into());
            }
            let wanted = program
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_lowercase);
            // A promotion runs through its last day, where the user is.
            let today = jiff::ZonedDateTime::now().date();
            let answers = join_all(chosen.iter().map(|s| async move {
                let url = s.url("", 1)?;
                let got = self.read(s, &url, "").await;
                anyhow::Ok((*s, url, got))
            }))
            .await;
            let (mut promos, mut answered) = (Vec::new(), Vec::new());
            for answer in answers {
                let (s, url, got) = answer?;
                let (mut found, error) = match got {
                    Ok((items, ..)) => (
                        items::promos(items, &s.id, s.dates.as_deref(), today).0,
                        None,
                    ),
                    Err(e) => (Vec::new(), Some(Failure::of(&e).without_via())),
                };
                if let Some(w) = &wanted {
                    found.retain(|p| {
                        [Some(&p.title), p.from.as_ref(), p.to.as_ref()]
                            .into_iter()
                            .flatten()
                            .any(|t| t.to_lowercase().contains(w.as_str()))
                    });
                }
                answered.push(PromoSite {
                    site: s.id.clone(),
                    url: url.into(),
                    promos_total: found.len(),
                    error,
                });
                promos.extend(found);
            }
            Ok(Promos {
                promos,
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
    use crate::failure::Code;
    use crate::page::Page;
    use crate::tools::NET;
    use crate::tools::tests::{golden_answer, netted_both, web};

    fn comparemania_promos() -> Page {
        let html = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/comparemania-promos.html"
        ))
        .unwrap();
        Page::from_html("about:blank", html)
    }

    #[test]
    fn a_promo_runs_through_its_last_day_where_the_user_is() {
        // 23:30 in Brazil on 2026-12-09 is already 2026-12-10 in UTC.
        let brt = jiff::tz::TimeZone::fixed(jiff::tz::offset(-3));
        let now = jiff::civil::date(2026, 12, 9)
            .at(23, 30, 0, 0)
            .to_zoned_datetime(brt)
            .unwrap();
        let promo = |until: &str| -> crate::sites::Item {
            [("title", "T"), ("url", "https://p.test/"), ("until", until)]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect()
        };
        let kept = |until: &str| {
            !items::promos(vec![promo(until)], "s", Some("dd/mm/yyyy"), now.date())
                .0
                .is_empty()
        };
        assert!(kept("09/12/2026"));
        assert!(!kept("08/12/2026"));
    }

    #[tokio::test]
    async fn promos_that_ended_are_left_out() {
        let w = web(vec![("www.comparemania.com.br", comparemania_promos())]);
        let got = w.promos(None, &[]).await.unwrap();
        golden_answer("web_promos", &got);
        // The fixture's dates are in 2099, but for one that ended in 2026.
        let titles: Vec<_> = got.promos.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Transfira seus pontos na promoção: PicPay e LATAM Pass e ganhe até 25% de bônus.",
                "Transfira seus pontos na promoção: C6 BANK e Azul Fidelidade e ganhe até 100% de bônus."
            ]
        );
        let p = &got.promos[0];
        assert_eq!(
            (p.from.as_deref(), p.to.as_deref()),
            (Some("PicPay"), Some("LATAM Pass"))
        );
        assert_eq!(
            (p.bonus, p.until.as_deref()),
            (Some(25.0), Some("2099-12-06"))
        );
        assert_eq!(p.kind.as_deref(), Some("Transferências bonificadas"));
        assert_eq!(
            p.url,
            "https://latampass.latam.com/br/pt/promocoes/picpay-milhas-extras"
        );
        assert_eq!(
            (got.sites[0].site.as_str(), got.sites[0].promos_total),
            ("comparemania_promos", 2)
        );
        // Only those that name a program.
        let azul = w.promos(Some("azul"), &[]).await.unwrap();
        assert_eq!(azul.promos.len(), 1);
        assert_eq!(azul.promos[0].bonus, Some(100.0));
    }

    #[test]
    fn every_promo_is_cut_and_still_the_result() {
        let long = "q".repeat(2 * NET);
        let got = Promos {
            promos: vec![Promo {
                title: long.clone(),
                kind: Some(long.clone()),
                from: Some(long.clone()),
                to: Some(long.clone()),
                bonus: Some(25.0),
                until: Some("2099-12-06".into()),
                site: "s".into(),
                url: format!("https://s.test/?q={long}"),
            }],
            sites: vec![PromoSite {
                site: "s".into(),
                url: format!("https://s.test/?q={long}"),
                promos_total: 1,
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
}
