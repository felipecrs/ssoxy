//! Cashback-aware prices (#146): what a product, a stay's offer or a flight costs after the best
//! cashback or points program pays back at its seller, from the `cashback` tool's own lookup.
use super::{NOTICES, Shopped, Skipped, Sort, Web, merge, merge_products};
use crate::browser::Browse;
use crate::failure::{Code, Failure};
use crate::items::{Detail, Flight, Offer, Product, Reward};
use crate::sites::{Kind, SoldBy};
use crate::tools::{Flown, Stayed};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The most sellers one call looks up: each costs a page of the cashback site, or a few when the
/// site names the seller otherwise.
const LOOKUPS: usize = 6;

/// A seller's best program, as the share of a price it pays back.
#[derive(Clone, Debug, PartialEq)]
struct Best {
    offer: Offer,
    share: f64,
}

impl Best {
    /// What it pays back on `paid_on`, the part of `price` it counts, and `price` less that,
    /// both to the cent.
    fn on(&self, price: f64, paid_on: f64) -> (Option<Reward>, Option<f64>) {
        let cents = |x: f64| (x * 100.0).round() / 100.0;
        let amount = cents(paid_on * self.share);
        let reward = Reward {
            program: self.offer.program.clone(),
            kind: self.offer.kind.clone(),
            rate: self.offer.rate.clone(),
            amount,
        };
        (Some(reward), Some(cents(price - amount)))
    }
}

/// Whether `rate` is quoted as a ceiling ("até 12%"), not as what a purchase earns: "até" or
/// "up to" before a percentage or money, or right before a number that is no date. "5% até 31/12"
/// says until when. Letters may touch the word, as the page reader puts no space between two
/// elements' text. A doubt leaves the rate off the price, so none takes off more than is paid.
// shortcut: the words in Portuguese and English: add another language's with a cashback site in it.
fn up_to(rate: &str) -> bool {
    let rate = rate.to_lowercase();
    ["até", "up to"].iter().any(|word| {
        rate.split(word).skip(1).any(|after| {
            let after =
                after.trim_start_matches(|c: char| !c.is_alphanumeric() && !"$€£".contains(c));
            let rest = after.trim_start_matches(|c: char| c.is_ascii_digit() || ".,".contains(c));
            let number = rest.len() < after.len();
            let date = rest.starts_with('/') || rest.trim_start().starts_with("de ");
            after.contains(['%', '$', '€', '£']) || (number && !date)
        })
    })
}

/// The offers [`best`] picks from a seller's.
struct Picked {
    /// The one that pays back the largest share, of those whose rate is no ceiling ([`up_to`]):
    /// the only kind taken off a price.
    best: Option<Best>,
    /// A ceiling above `best`, the largest: said, as it may pay more.
    ceiling: Option<Offer>,
    /// The programs of points offers that count for nothing: `points-value` gives them no value.
    unvalued: Vec<String>,
}

/// The shares offers pay back: a cashback's percentage, or a points offer's points per real at
/// what `points_value` says 1,000 points of its program are worth.
fn best(offers: &[Offer], points_value: &BTreeMap<String, f64>) -> Picked {
    let worth = |program: &str| {
        let program = program.to_lowercase();
        (points_value.iter())
            .find(|(p, _)| p.to_lowercase() == program)
            .map(|(_, v)| *v / 1000.0)
    };
    let mut unvalued = Vec::new();
    let shares: Vec<Best> = (offers.iter())
        .filter_map(|o| {
            let share = match o.kind.as_str() {
                "cashback" => o.value? / 100.0,
                _ => match worth(&o.program) {
                    Some(w) => o.value? * w,
                    None => {
                        unvalued.push(o.program.clone());
                        return None;
                    }
                },
            };
            (share > 0.0 && share < 1.0).then(|| Best {
                offer: o.clone(),
                share,
            })
        })
        .collect();
    let largest = |ceiling: bool| {
        (shares.iter())
            .filter(|b| up_to(&b.offer.rate) == ceiling)
            .max_by(|a, b| a.share.total_cmp(&b.share))
    };
    let best = largest(false).cloned();
    let ceiling = largest(true)
        .filter(|c| best.as_ref().is_none_or(|b| c.share > b.share))
        .map(|c| c.offer.clone());
    Picked {
        best,
        ceiling,
        unvalued,
    }
}

/// Who sells a flight, as the cashback site would name it.
fn seller(f: &Flight) -> String {
    f.provider.clone().unwrap_or_else(|| f.airline.clone())
}

/// `site`, left out of a call for `e`.
fn skipped(site: &str, e: &anyhow::Error) -> Skipped {
    Skipped {
        site: site.to_owned(),
        // The answer's own `via` says how its pages loaded.
        error: Failure::of(e).without_via(),
    }
}

/// What the lookups found, and what the answer says about them.
#[derive(Default)]
struct Lookups {
    /// Each seller's best program, by the seller's name.
    best: HashMap<String, Best>,
    warnings: Vec<String>,
    /// The cashback site, when a lookup there failed or it can't be read: the answer is
    /// partial.
    skipped: Vec<Skipped>,
}

impl<B: Browse> Web<B> {
    /// Each of `sellers`' best program, each looked up once, the most frequent first (a seller
    /// of more of the results is worth more), at most [`LOOKUPS`] of them. A seller the cashback
    /// site has no page for has none, and the warnings name it. A lookup that fails otherwise (a
    /// check, a sign-in, a site that is down) stops the rest, as the `cashback` tool stops at it,
    /// and its failure leaves the cashback site `skipped`.
    async fn best_at(&self, sellers: Vec<String>) -> Lookups {
        let mut names: Vec<(String, usize)> = Vec::new();
        for s in sellers.into_iter().filter(|s| !s.trim().is_empty()) {
            match names.iter_mut().find(|(n, _)| *n == s) {
                Some((_, count)) => *count += 1,
                None => names.push((s, 1)),
            }
        }
        // Stable: sellers as frequent keep the results' order.
        names.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let mut names: Vec<String> = names.into_iter().map(|(n, _)| n).collect();
        let lookups = async {
            let mut got = Lookups::default();
            if names.is_empty() {
                return got;
            }
            // The site `cashback` reads; one left out (its browser is not there) says why.
            let (sites, left_out) = match self.chosen(Kind::Cashback, None).await {
                Ok(chosen) => chosen,
                Err(e) => (Vec::new(), vec![skipped("cashback", &e)]),
            };
            let Some(source) = sites.first().copied() else {
                got.skipped = match left_out.is_empty() {
                    true => {
                        let none = anyhow::anyhow!(Failure::new(
                            Code::Other,
                            "no cashback site is defined"
                        ));
                        vec![skipped("cashback", &none)]
                    }
                    false => left_out,
                };
                got.warnings.push(format!(
                    "No cashback for {}: no cashback site can be read, see `skipped`.",
                    names.join(", ")
                ));
                return got;
            };
            if names.len() > LOOKUPS {
                got.warnings.push(format!(
                    "Cashback was looked up at the {LOOKUPS} sellers with the most results only, \
                     not at {}.",
                    names[LOOKUPS..].join(", ")
                ));
                names.truncate(LOOKUPS);
            }
            let (mut absent, mut unvalued) = (Vec::new(), BTreeSet::new());
            let mut ceilings = Vec::new();
            for (i, name) in names.iter().enumerate() {
                // Boxed: the lookup's future is large, and each search that prices holds it.
                match Box::pin(self.offers_at(source, name)).await {
                    Ok((_, _, _, offers)) => {
                        let picked = best(&offers, &self.points_value);
                        got.best.extend(picked.best.map(|b| (name.clone(), b)));
                        ceilings.extend(
                            (picked.ceiling)
                                .map(|o| format!("{} at {name} ({})", o.program, o.rate)),
                        );
                        unvalued.extend(picked.unvalued);
                    }
                    Err(e) if Failure::of(&e).code == Code::NotFound => absent.push(name.clone()),
                    Err(e) => {
                        got.warnings.push(format!(
                            "No cashback for {}: the cashback site's lookup failed, see `skipped`.",
                            names[i..].join(", ")
                        ));
                        got.skipped.push(skipped(&source.id, &e));
                        break;
                    }
                }
            }
            if !absent.is_empty() {
                got.warnings.push(format!(
                    "No cashback at {}: the cashback site has no page for them.",
                    absent.join(", ")
                ));
            }
            if !ceilings.is_empty() {
                got.warnings.push(format!(
                    "A rate quoted \"up to\" is not counted in `effective_price`, as a purchase \
                     may earn less: {}. Check the program's page.",
                    ceilings.join("; ")
                ));
            }
            if !unvalued.is_empty() {
                let programs: Vec<_> = unvalued.into_iter().collect();
                got.warnings.push(format!(
                    "Points of {} counted for nothing: `points-value` in the config gives them \
                     no value.",
                    programs.join(", ")
                ));
            }
            // What the lookups' page loads noted, such as a page read in a private context.
            got.warnings.extend(self.warnings());
            got
        };
        super::TIERS
            .scope(
                Default::default(),
                NOTICES.scope(Default::default(), lookups),
            )
            .await
    }

    /// [`Web::shop`]'s products, priced after cashback when `cashback` asks, at `detail`. The
    /// pricing comes first: `Detail::Brief` drops the `seller` a product may be priced at.
    pub async fn shop_at(
        &self,
        query: &str,
        sources: &[String],
        sort: Sort,
        per_source: usize,
        cashback: bool,
        detail: Detail,
    ) -> anyhow::Result<Shopped> {
        let mut got = self.shop(query, sources, sort, per_source).await?;
        if cashback {
            self.shop_cashback(&mut got, sort).await;
        }
        Ok(got.at(detail))
    }

    /// `got`'s products, each with its seller's best cashback or points program and the price
    /// after it; sorted by that price when `sort` is by price. The seller is the product's
    /// `store`, or its `seller` where the store's entry says it lists other stores' offers
    /// (`sold_by`). Call it before [`Shopped::at`] drops the `seller`.
    pub async fn shop_cashback(&self, got: &mut Shopped, sort: Sort) {
        let seller = |p: &Product| match self.sites.get(Kind::Shop, &p.store) {
            Ok(s) if s.sold_by == SoldBy::Seller => p.seller.clone(),
            _ => Some(p.store.clone()),
        };
        // An expired deal's price is gone, and so is what a program would pay on it.
        let buyable = |p: &Product| p.price.filter(|_| !p.expired());
        let sellers = (got.products.iter())
            .filter(|p| buyable(p).is_some())
            .filter_map(seller);
        let l = self.best_at(sellers.collect()).await;
        for p in &mut got.products {
            let b = seller(p).and_then(|s| l.best.get(&s));
            if let (Some(price), Some(b)) = (buyable(p), b) {
                (p.cashback, p.effective_price) = b.on(price, price);
            }
        }
        let products = std::mem::take(&mut got.products);
        got.products = merge_products(vec![products], sort, |p| p.effective_price.or(p.price));
        got.warnings.extend(l.warnings);
        got.skipped.extend(l.skipped);
    }

    /// `got`'s stays, each offer from a place's own page with its provider's best cashback or
    /// points program and the night's price after it, and each stay that names its own provider
    /// the same.
    pub async fn stays_cashback(&self, got: &mut Stayed) {
        let own = (got.stays.iter())
            .filter(|s| s.price.is_some())
            .filter_map(|s| s.provider.clone());
        let offered = (got.stays.iter()).flat_map(|s| s.offers.iter().map(|o| o.provider.clone()));
        let l = self.best_at(offered.chain(own).collect()).await;
        for s in &mut got.stays {
            for o in &mut s.offers {
                if let Some(b) = l.best.get(&o.provider) {
                    (o.cashback, o.effective_price) = b.on(o.price, o.price);
                }
            }
            let best = s.provider.as_ref().and_then(|p| l.best.get(p));
            if let (Some(price), Some(b)) = (s.price, best) {
                // A program may pay nothing on taxes and fees (Méliuz: "o total pago menos taxas
                // e encargos"), so those the site lists apart are taken out of the night first.
                let untaxed = match (s.total, s.taxes, s.nights) {
                    (Some(total), Some(taxes), Some(n)) => {
                        price.min((total - taxes) / f64::from(n))
                    }
                    _ => price,
                };
                (s.cashback, s.effective_price) = b.on(price, untaxed);
            }
        }
        got.warnings.extend(l.warnings);
        got.skipped.extend(l.skipped);
    }

    /// `got`'s flights, each with the best cashback or points program of who sells it (its
    /// `provider`, or else its airline) and the price after it; sorted by that price when `sort`
    /// is by price.
    pub async fn flights_cashback(&self, got: &mut Flown, sort: Sort) {
        let sellers = (got.flights.iter())
            .filter(|f| f.price.is_some())
            .map(seller);
        let l = self.best_at(sellers.collect()).await;
        for f in &mut got.flights {
            if let (Some(price), Some(b)) = (f.price, l.best.get(&seller(f))) {
                (f.cashback, f.effective_price) = b.on(price, price);
            }
        }
        let flights = std::mem::take(&mut got.flights);
        got.flights = merge(vec![flights], sort, |f| f.effective_price.or(f.price));
        got.warnings.extend(l.warnings);
        got.skipped.extend(l.skipped);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::items::{Stay, StayOffer};
    use crate::tools::StoreAnswer;
    use crate::tools::Via;
    use crate::tools::stays::Requested;
    use crate::tools::tests::{Fake, fixture, loads, web, web_with};

    fn offer(program: &str, rate: &str) -> Offer {
        let item = [("program", program), ("rate", rate)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        crate::items::offers(vec![item]).remove(0)
    }

    const HOST: &str = "www.comparemania.com.br";

    /// The cashback site's page of `store`, as its own address answers it.
    fn page(store: &str, fixture_name: &str) -> (&'static str, crate::page::Page) {
        let url = format!("https://{HOST}/cashback-{store}");
        let page = fixture(fixture_name, &url);
        (url.leak(), page)
    }

    fn flight(airline: &str, price: f64) -> Flight {
        Flight {
            airline: airline.into(),
            price: Some(price),
            ..Flight::default()
        }
    }

    fn flown(flights: Vec<Flight>) -> Flown {
        Flown {
            flights,
            sites: Vec::new(),
            skipped: Vec::new(),
            via: Default::default(),
            warnings: Vec::new(),
        }
    }

    /// How many pages of the cashback site the lookups loaded.
    fn lookups(w: &Web<Fake>) -> usize {
        loads(w).iter().filter(|(h, _)| h == HOST).count()
    }

    #[tokio::test]
    async fn flights_sort_by_the_price_after_cashback_and_name_who_pays_it() {
        let w = web(vec![
            page("booking", "comparemania-booking.html"),
            page("mercado-livre", "comparemania.html"),
        ]);
        // Mercado Livre's best is 2% and Booking's 6%: 95.06 and 94.00 after them.
        let mut got = flown(vec![
            flight("Mercado Livre", 97.0),
            flight("Booking", 100.0),
        ]);
        w.flights_cashback(&mut got, Sort::Price).await;
        let seen: Vec<_> = (got.flights.iter())
            .map(|f| (f.airline.as_str(), f.effective_price))
            .collect();
        assert_eq!(
            seen,
            [("Booking", Some(94.0)), ("Mercado Livre", Some(95.06))]
        );
        let reward = got.flights[0].cashback.as_ref().unwrap();
        assert_eq!(
            (reward.rate.as_str(), reward.amount),
            ("6% de cashback", 6.0)
        );
        let text = got.markdown();
        assert!(text.contains("100.00 (94.00 after "), "{text}");
        // Its points programs have no value in the config: said once.
        let points = "Points of Esfera, LATAM Pass, Livelo counted for nothing";
        assert!(
            got.warnings.iter().any(|w| w.starts_with(points)),
            "{:?}",
            got.warnings
        );
        assert_eq!(got.warnings.len(), 1, "{:?}", got.warnings);
        assert!(!got.partial());
    }

    #[tokio::test]
    async fn stay_offers_get_their_providers_cashback_and_the_place_keeps_its_price() {
        let w = web(vec![page("booking", "comparemania-booking.html")]);
        let at = |provider: &str, price: f64| StayOffer {
            provider: provider.into(),
            price,
            cashback: None,
            effective_price: None,
            cancellation: None,
            guests: None,
        };
        let stay = Stay {
            price: Some(200.0),
            offers: vec![at("Booking", 200.0)],
            ..Stay::default()
        };
        let mut got = Stayed {
            requested: Requested {
                checkin: "2027-01-10".into(),
                checkout: "2027-01-12".into(),
                nights: 2,
                adults: 2,
            },
            stays: vec![stay],
            sites: Vec::new(),
            skipped: Vec::new(),
            via: Default::default(),
            warnings: Vec::new(),
        };
        w.stays_cashback(&mut got).await;
        let s = &got.stays[0];
        assert_eq!(s.offers[0].effective_price, Some(188.0));
        assert_eq!(s.offers[0].cashback.as_ref().unwrap().amount, 12.0);
        // The place's own price names no seller.
        assert_eq!(s.price, Some(200.0));
        assert!(
            got.markdown().contains("200.00 (188.00 after "),
            "{}",
            got.markdown()
        );
        // Taxes listed apart earn nothing: 6% of the R$ 518 before them, over two nights.
        let s = &mut got.stays[0];
        (s.provider, s.price) = (Some("Booking".into()), Some(288.0));
        (s.total, s.taxes, s.nights) = (Some(576.0), Some(58.0), Some(2));
        w.stays_cashback(&mut got).await;
        let s = &got.stays[0];
        assert_eq!(s.cashback.as_ref().unwrap().amount, 15.54);
        assert_eq!(s.effective_price, Some(272.46));
    }

    #[tokio::test]
    async fn the_six_sellers_with_the_most_results_are_looked_up_and_the_rest_named() {
        // The cashback site has a page for none of them.
        let w = web(vec![(
            HOST,
            fixture("comparemania-empty.html", "about:blank"),
        )]);
        let mut flights: Vec<_> = ["A", "B", "C", "D", "E", "F", "G"]
            .iter()
            .map(|a| flight(a, 100.0))
            .collect();
        // G sells two of them: it is looked up before the last of the others, F.
        flights.push(flight("G", 120.0));
        let mut got = flown(flights);
        w.flights_cashback(&mut got, Sort::Relevance).await;
        let cap = got
            .warnings
            .iter()
            .find(|w| w.contains("most results only"));
        assert!(
            cap.is_some_and(|w| w.ends_with("not at F.")),
            "{:?}",
            got.warnings
        );
        // None has a page: that is no failure, and the warning names them once.
        let absent = got
            .warnings
            .iter()
            .find(|w| w.starts_with("No cashback at"));
        assert_eq!(
            absent.map(String::as_str),
            Some("No cashback at G, A, B, C, D, E: the cashback site has no page for them.")
        );
        assert!(!got.partial() && got.skipped.is_empty());
        assert!(got.flights.iter().all(|f| f.effective_price.is_none()));
    }

    #[tokio::test]
    async fn a_failed_lookup_ends_the_rest_and_leaves_the_answer_partial() {
        let mut down = fixture("comparemania-500.html", "about:blank");
        down.status = 500;
        let w = web(vec![(HOST, down)]);
        let mut got = flown(vec![flight("A", 100.0), flight("B", 90.0)]);
        w.flights_cashback(&mut got, Sort::Price).await;
        // One page, then no more: the second seller isn't tried.
        assert_eq!(lookups(&w), 1);
        let skipped = &got.skipped[..];
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert_eq!(skipped[0].site, "comparemania");
        assert_eq!(
            (skipped[0].error.code, skipped[0].error.status),
            (Code::HttpStatus, Some(500))
        );
        // The answer's `via` says how its pages loaded: one inside it repeats none.
        assert!(skipped[0].error.via.is_none(), "{:?}", skipped[0].error);
        assert!(got.partial());
        assert!(
            got.warnings
                .iter()
                .any(|w| w.starts_with("No cashback for A, B:"))
        );
        // The flights are there, by their own price.
        assert_eq!(got.flights[0].airline, "B");
    }

    #[tokio::test]
    async fn a_product_of_a_shop_that_lists_other_stores_is_priced_at_its_seller() {
        let w = web(vec![page("mercado-livre", "comparemania.html")]);
        let product = |store: &str, seller: &str| Product {
            title: "SSD".into(),
            price: Some(100.0),
            store: store.into(),
            seller: Some(seller.into()),
            ..Product::default()
        };
        let mut got = Shopped {
            // Google Shopping's entry says `sold_by: seller`; Mercado Livre's is its own store,
            // whatever a seller of its marketplace is called.
            products: vec![
                product("google_shopping", "Mercado Livre"),
                product("mercadolivre", "Loja X"),
                // An expired deal: nothing is paid on a price that is gone.
                Product {
                    availability: Some("expired".into()),
                    ..product("google_shopping", "Mercado Livre")
                },
            ],
            stores: Vec::<StoreAnswer>::new(),
            skipped: Vec::new(),
            via: Default::default(),
            warnings: Vec::new(),
        };
        w.shop_cashback(&mut got, Sort::Relevance).await;
        let after: Vec<_> = got.products.iter().map(|p| p.effective_price).collect();
        assert_eq!(after, [Some(98.0), Some(98.0), None]);
    }

    #[tokio::test]
    async fn brief_products_of_a_shop_that_lists_other_stores_keep_their_sellers_cashback() {
        // Google Shopping loads in the user's browser; every store's page on the cashback site
        // is Mercado Livre's, whose best is 2%.
        let mut fake = Fake::default();
        fake.pages = [
            (
                "www.google.com",
                fixture("google-shopping.html", "about:blank"),
            ),
            (HOST, fixture("comparemania.html", "about:blank")),
        ]
        .into();
        let w = web_with(Via::User, fake);
        let gs = ["google_shopping".to_owned()];
        let got = w.shop_at("air fryer", &gs, Sort::Relevance, 3, true, Detail::Brief);
        let got = got.await.unwrap();
        assert_eq!(got.products.len(), 3);
        // Priced at their sellers, then brief: the `seller`, the store the price is at, stays.
        for p in &got.products {
            assert!(p.seller.is_some(), "{p:?}");
            let price = p.price.unwrap();
            let after = (price * 98.0).round() / 100.0;
            assert_eq!(p.effective_price, Some(after), "{p:?}");
        }
        assert!(!got.partial(), "{:?}", got.skipped);
    }

    /// The rates KaBuM!'s page showed on 2026-12-28.
    #[tokio::test]
    async fn a_rate_quoted_up_to_is_said_and_not_taken_off_a_price() {
        let html = r#"<h1>Cashback na KaBuM!</h1><table><tbody>
            <tr><td>Cuponomia</td><td>até 12% de cashback</td></tr>
            <tr><td>Opera</td><td>2,3% de Cashback</td></tr></tbody></table>"#;
        let w = web(vec![(
            HOST,
            crate::page::Page::from_html("about:blank", html),
        )]);
        let mut got = flown(vec![flight("KaBuM", 100.0)]);
        w.flights_cashback(&mut got, Sort::Price).await;
        let f = &got.flights[0];
        assert_eq!(f.effective_price, Some(97.7));
        assert_eq!(f.cashback.as_ref().unwrap().program, "Opera");
        assert_eq!(
            got.warnings,
            [
                "A rate quoted \"up to\" is not counted in `effective_price`, as a purchase may earn \
              less: Cuponomia at KaBuM (até 12% de cashback). Check the program's page."
            ]
        );
    }

    #[test]
    fn up_to_before_an_amount_is_a_ceiling_and_before_a_date_is_not() {
        for rate in [
            "até 12% de cashback",
            "Até 12,5 % de cashback",
            "up to 12% cashback",
            "(até 12%)",
            "até: 12%",
            "até12%",
            // Two elements' text, which the page reader joins with no space.
            "Cashbackaté 12%",
            "até R$ 30 de volta",
            "até 10 pt(s)",
            "Até 31/12: 5% de cashback",
            "até no máximo 12%",
            "up to an extra 12%",
            "5% de cashback até US$ 50",
        ] {
            assert!(up_to(rate), "{rate}");
        }
        for rate in [
            "5% de cashback",
            "5% de cashback até 31/12",
            "5% até 31/12/2027",
            "5% de cashback até 31 de dezembro",
            "5% de cashback até o fim do mês",
        ] {
            assert!(!up_to(rate), "{rate}");
        }
    }

    #[test]
    fn the_best_program_pays_back_the_largest_share() {
        let offers = [
            offer("Méliuz", "até 5% de Cashback"),
            offer("Inter", "8% de Cashback"),
            offer("Livelo", "3 pt(s)"),
        ];
        // Livelo's points are worth nothing until the config says what they are.
        let Picked {
            best: b,
            ceiling,
            unvalued,
        } = best(&offers, &BTreeMap::new());
        let b = b.unwrap();
        // Méliuz's "up to 5%" is under what Inter pays: nothing to say of it.
        assert_eq!(ceiling, None);
        assert_eq!(
            (b.offer.program.as_str(), &unvalued[..]),
            ("Inter", &["Livelo".to_owned()][..])
        );
        let (reward, after) = b.on(199.90, 199.90);
        let reward = reward.unwrap();
        assert_eq!((reward.amount, after), (15.99, Some(183.91)));
        assert_eq!(reward.rate, "8% de Cashback");
        // At R$ 35 per 1,000 points, 3 points per real pay back 10.5%.
        let worth = BTreeMap::from([("livelo".to_owned(), 35.0)]);
        let Picked {
            best: b, unvalued, ..
        } = best(&offers, &worth);
        let b = b.unwrap();
        assert_eq!(
            (b.offer.program.as_str(), b.offer.kind.as_str()),
            ("Livelo", "points")
        );
        assert!(unvalued.is_empty());
        assert_eq!(b.on(100.0, 100.0).1, Some(89.5));
        // No offer, or none that reads as a number, pays nothing.
        assert_eq!(best(&[], &worth).best, None);
        assert_eq!(best(&[offer("X", "Cashback")], &worth).best, None);
        // A ceiling alone pays nothing for sure, in either language.
        for rate in ["Até 12% de cashback", "up to 12% cashback"] {
            let picked = best(&[offer("X", rate)], &worth);
            assert_eq!(
                (picked.best, picked.ceiling.unwrap().rate.as_str()),
                (None, rate)
            );
        }
    }
}
