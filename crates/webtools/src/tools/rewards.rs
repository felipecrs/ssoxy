//! Cashback-aware prices (#146): what a product, a stay's offer or a flight costs after the best
//! cashback or points program pays back at its seller, from the `cashback` tool's own lookup.
use super::{NOTICES, Shopped, Sort, Web, merge};
use crate::browser::Browse;
use crate::failure::{Code, Failure};
use crate::items::{Flight, Offer, Reward};
use crate::tools::{Flown, Stayed};
use std::collections::{BTreeMap, HashMap};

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
    /// What it pays back on `price`, and the price after that, both to the cent.
    fn on(&self, price: f64) -> (Option<Reward>, Option<f64>) {
        let cents = |x: f64| (x * 100.0).round() / 100.0;
        let amount = cents(price * self.share);
        let reward = Reward {
            program: self.offer.program.clone(),
            kind: self.offer.kind.clone(),
            rate: self.offer.rate.clone(),
            amount,
        };
        (Some(reward), Some(cents(price - amount)))
    }
}

/// The offer that pays back the largest share: a cashback's percentage, or a points offer's
/// points per real at what `points_value` says a point of its program is worth. A points offer
/// whose program has no value there counts for nothing.
fn best(offers: &[Offer], points_value: &BTreeMap<String, f64>) -> Option<Best> {
    let worth = |program: &str| {
        let program = program.to_lowercase();
        (points_value.iter())
            .find(|(p, _)| p.to_lowercase() == program)
            .map(|(_, v)| *v)
    };
    (offers.iter())
        .filter_map(|o| {
            let share = match o.kind.as_str() {
                "cashback" => o.value? / 100.0,
                _ => o.value? * worth(&o.program)?,
            };
            (share > 0.0 && share < 1.0).then(|| Best {
                offer: o.clone(),
                share,
            })
        })
        .max_by(|a, b| a.share.total_cmp(&b.share))
}

/// Who sells a flight, as the cashback site would name it.
fn seller(f: &Flight) -> String {
    f.provider.clone().unwrap_or_else(|| f.airline.clone())
}

impl<B: Browse> Web<B> {
    /// Each of `sellers`' best program, each looked up once, in order, at most [`LOOKUPS`] of
    /// them, and what to tell the agent about the lookups. A seller the cashback site has no page
    /// for has none. A lookup that fails otherwise (a check, a sign-in, a site that is down) stops
    /// the rest, as the `cashback` tool stops at it.
    async fn best_at(&self, sellers: Vec<String>) -> (HashMap<String, Best>, Vec<String>) {
        let mut names: Vec<String> = Vec::new();
        for s in sellers {
            if !s.trim().is_empty() && !names.contains(&s) {
                names.push(s);
            }
        }
        let lookups = async {
            let mut found = HashMap::new();
            let mut warnings = Vec::new();
            if names.len() > LOOKUPS {
                warnings.push(format!(
                    "Cashback was looked up at the first {LOOKUPS} sellers only, not at {}.",
                    names[LOOKUPS..].join(", ")
                ));
                names.truncate(LOOKUPS);
            }
            for (i, name) in names.iter().enumerate() {
                // Boxed: the lookup's future is large, and each search that prices holds it.
                match Box::pin(self.offers_at(name)).await {
                    Ok((_, _, offers)) => {
                        let b = best(&offers, &self.points_value);
                        found.extend(b.map(|b| (name.clone(), b)));
                    }
                    Err(e) if Failure::of(&e).code == Code::NotFound => {}
                    Err(e) => {
                        warnings.push(format!(
                            "No cashback for {}: the lookup failed ({}).",
                            names[i..].join(", "),
                            Failure::of(&e).message
                        ));
                        break;
                    }
                }
            }
            // What the lookups' page loads noted, such as a page read in a private context.
            warnings.extend(self.warnings());
            (found, warnings)
        };
        NOTICES.scope(Default::default(), lookups).await
    }

    /// `got`'s products, each with its store's best cashback or points program and the price
    /// after it; sorted by that price when `sort` is by price.
    pub async fn shop_cashback(&self, got: &mut Shopped, sort: Sort) {
        let stores = (got.products.iter())
            .filter(|p| p.price.is_some())
            .map(|p| p.store.clone());
        let (best, warnings) = self.best_at(stores.collect()).await;
        for p in &mut got.products {
            if let (Some(price), Some(b)) = (p.price, best.get(&p.store)) {
                (p.cashback, p.effective_price) = b.on(price);
            }
        }
        let products = std::mem::take(&mut got.products);
        got.products = merge(vec![products], sort, |p| p.effective_price.or(p.price));
        got.warnings.extend(warnings);
    }

    /// `got`'s stays, each offer from a place's own page with its provider's best cashback or
    /// points program and the night's price after it.
    pub async fn stays_cashback(&self, got: &mut Stayed) {
        let providers =
            (got.stays.iter()).flat_map(|s| s.offers.iter().map(|o| o.provider.clone()));
        let (best, warnings) = self.best_at(providers.collect()).await;
        for o in got.stays.iter_mut().flat_map(|s| s.offers.iter_mut()) {
            if let Some(b) = best.get(&o.provider) {
                (o.cashback, o.effective_price) = b.on(o.price);
            }
        }
        got.warnings.extend(warnings);
    }

    /// `got`'s flights, each with the best cashback or points program of who sells it (its
    /// `provider`, or else its airline) and the price after it; sorted by that price when `sort`
    /// is by price.
    pub async fn flights_cashback(&self, got: &mut Flown, sort: Sort) {
        let sellers = (got.flights.iter())
            .filter(|f| f.price.is_some())
            .map(seller);
        let (best, warnings) = self.best_at(sellers.collect()).await;
        for f in &mut got.flights {
            if let (Some(price), Some(b)) = (f.price, best.get(&seller(f))) {
                (f.cashback, f.effective_price) = b.on(price);
            }
        }
        let flights = std::mem::take(&mut got.flights);
        got.flights = merge(vec![flights], sort, |f| f.effective_price.or(f.price));
        got.warnings.extend(warnings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(program: &str, rate: &str) -> Offer {
        let item = [("program", program), ("rate", rate)]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        crate::items::offers(vec![item]).remove(0)
    }

    #[tokio::test]
    async fn flights_sort_by_the_price_after_cashback_and_name_who_pays_it() {
        use crate::tools::tests::{fixture, web};
        let at = |store: &str| format!("https://www.comparemania.com.br/cashback-{store}");
        let (booking, ml) = (at("booking"), at("mercado-livre"));
        let w = web(vec![
            (
                booking.clone().leak(),
                fixture("comparemania-booking.html", &booking),
            ),
            (ml.clone().leak(), fixture("comparemania.html", &ml)),
        ]);
        let flight = |airline: &str, price: f64| Flight {
            airline: airline.into(),
            price: Some(price),
            ..Flight::default()
        };
        let mut got = Flown {
            // Mercado Livre's best is 2% and Booking's 6%: 95.06 and 94.00 after them.
            flights: vec![flight("Mercado Livre", 97.0), flight("Booking", 100.0)],
            sites: Vec::new(),
            skipped: Vec::new(),
            via: Default::default(),
            warnings: Vec::new(),
        };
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
        assert!(
            got.markdown().contains("100.00 (94.00 after "),
            "{}",
            got.markdown()
        );
        assert!(got.warnings.is_empty(), "{:?}", got.warnings);
    }

    #[test]
    fn the_best_program_pays_back_the_largest_share() {
        let offers = [
            offer("Méliuz", "até 5% de Cashback"),
            offer("Inter", "8% de Cashback"),
            offer("Livelo", "3 pt(s)"),
        ];
        // Livelo's points are worth nothing until the config says what a point is.
        let b = best(&offers, &BTreeMap::new()).unwrap();
        assert_eq!(b.offer.program, "Inter");
        let (reward, after) = b.on(199.90);
        let reward = reward.unwrap();
        assert_eq!((reward.amount, after), (15.99, Some(183.91)));
        assert_eq!(reward.rate, "8% de Cashback");
        // At R$ 0.035 a point, 3 points per real pay back 10.5%.
        let worth = BTreeMap::from([("livelo".to_owned(), 0.035)]);
        let b = best(&offers, &worth).unwrap();
        assert_eq!(
            (b.offer.program.as_str(), b.offer.kind.as_str()),
            ("Livelo", "points")
        );
        assert_eq!(b.on(100.0).1, Some(89.5));
        // No offer, or none that reads as a number, pays nothing.
        assert_eq!(best(&[], &worth), None);
        assert_eq!(best(&[offer("X", "Cashback")], &worth), None);
    }
}
