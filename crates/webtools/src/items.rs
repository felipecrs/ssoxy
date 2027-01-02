//! What the tools return: the fields a site's rules read, typed for each kind of site.
use crate::dom;
use crate::page::{address, cut, line};
use crate::sites::Item;
use crate::tools::{TITLE_MAX, URL_MAX};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use url::Url;

/// The most results, products or offers read from one page: a page can list thousands.
pub const ITEMS_MAX: usize = 100;
/// The most characters of a result's summary.
const SNIPPET_MAX: usize = 1_000;
/// The most characters of any other field a page writes: a seller, a shipping line, a date.
const FIELD_MAX: usize = 300;

/// `item`'s fields as a page may make them no longer: its `url` without a user name or password
/// and cut, its `snippet` and every other field on one line, cut.
fn capped(item: Item) -> Item {
    (item.into_iter())
        .map(|(k, v)| {
            let v = match k.as_str() {
                "url" => capped_url(&v),
                "title" => line(&v, TITLE_MAX),
                "snippet" => line(&v, SNIPPET_MAX),
                _ => line(&v, FIELD_MAX),
            };
            (k, v)
        })
        .collect()
}

/// `url` as a result shows it: without a user name or password, and cut.
fn capped_url(url: &str) -> String {
    match Url::parse(url) {
        Ok(u) => address(&u, URL_MAX),
        Err(_) => cut(url, URL_MAX),
    }
}

/// The URL `item` is listed under, when it has a title and a URL.
fn listed(item: &Item) -> Option<String> {
    item.get("title")?;
    Some(capped_url(item.get("url")?))
}

/// One search result.
#[derive(Clone, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    /// The site's summary of the page, when it shows one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
    /// Any other field the site's entry reads, such as a date or a price. Nested, so that a field
    /// an entry names never collides with one ssoxy adds to a result later.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
}

/// One product as a store's results page shows it.
#[derive(Clone, Debug, Default, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Product {
    pub title: String,
    /// Which of the product's variants this is, by its options (`Green, small`) or its offer's
    /// name, where the page lists each apart. A variant with no option values has its SKU.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// The lowest price a buyer can pay now, in `currency`: with a cash discount (PIX) when the
    /// store shows one. Absent when the store shows none, never 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    /// Why there is no `price`, when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_price: Option<NoPrice>,
    /// The price without that discount, by card or in installments, when the store shows one
    /// above `price`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_price: Option<f64>,
    /// Whether it can be bought now, as the store says: schema.org's `OutOfStock`, `InStock`,
    /// or the store's own words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub availability: Option<String>,
    /// ISO 4217 code, such as BRL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// The price before a discount, when the store shows one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub was_price: Option<f64>,
    /// The best a cashback or points program pays back at who sells it (its `store`, or its
    /// `seller` for a store that lists other stores' offers), on this price: only when the call
    /// asked for `cashback`. A rate quoted "up to" counts for nothing here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cashback: Option<Reward>,
    /// `price` less `cashback`'s `amount`: what it costs after the program pays back the rate the
    /// cashback site quotes, which the program's rules may lower. Only when the call asked for
    /// `cashback` and a program pays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_price: Option<f64>,
    /// The store searched (`stores` argument id, listed in the tool's description).
    pub store: String,
    /// Who sells it, when the store names a seller or, for Google Shopping, the merchant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seller: Option<String>,
    /// The maker, when the store names one apart from the seller.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
    pub url: String,
    /// Out of 5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    /// How many ratings or reviews.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviews: Option<u64>,
    /// Units sold, or bought recently, as the store counts them (a lower bound).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sold: Option<u64>,
    /// Delivery cost or date, as the store words it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shipping: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installments: Option<String>,
    /// A coupon code the listing gives for this price.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coupon: Option<String>,
    /// When a deal board's post of this price went up: a date, or the site's words ("4 dias
    /// atrás").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub posted: Option<String>,
    /// A deal board's score of the post: its likes less its dislikes, or its "temperature".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub votes: Option<i64>,
    /// A paid placement.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sponsored: bool,
    /// Not a match: the store found nothing for the query and shows other products.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub related: bool,
    /// The title lacks a word of the query (`sites::holds_every_word`). Set by a search
    /// across stores, for its sort by price.
    #[serde(skip)]
    pub loose: bool,
    /// The store lists what others sell (`sold_by: seller`), so `seller` says where the price
    /// is, and stays in a brief answer.
    #[serde(skip)]
    pub by_seller: bool,
}

/// Why a product comes without a price: `out_of_stock` (the store says it can't be bought now),
/// `price_in_cart` (the store's results show no price and keep it for the product page or the
/// cart) or `not_read` (ssoxy found none in the listing and the store gave no reason: `fetch` its
/// `url` to see).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NoPrice {
    OutOfStock,
    PriceInCart,
    NotRead,
}

impl std::fmt::Display for NoPrice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NoPrice::OutOfStock => "out of stock",
            NoPrice::PriceInCart => "price shown only on its page or in the cart",
            NoPrice::NotRead => "price not read",
        })
    }
}

/// Why the listing `i`, which says it is `availability`, shows no price. The store's own reason
/// comes from its site definition: a field `unavailable` (the listing says it can't be bought) or
/// `unpriced` (it sends the buyer elsewhere for the price) that holds any text; schema.org says it
/// in `availability`.
fn no_price(i: &Item, availability: Option<&str>) -> NoPrice {
    const GONE: [&str; 3] = ["OutOfStock", "SoldOut", "Discontinued"];
    if i.contains_key("unavailable") || availability.is_some_and(|a| GONE.contains(&a)) {
        NoPrice::OutOfStock
    } else if i.contains_key("unpriced") {
        NoPrice::PriceInCart
    } else {
        NoPrice::NotRead
    }
}

/// One place to stay, as a lodging site lists it for the trip asked.
#[derive(Clone, Debug, Default, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Stay {
    /// Its name.
    pub title: String,
    /// One night, in `currency`, as the site prices it for the trip; its `total` over the nights
    /// when the site shows only that. Absent when it shows none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    /// The whole stay, when the site shows it, with `taxes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<f64>,
    /// Taxes and fees the site lists apart from its price, already in `total` (and so in a `price`
    /// taken from it).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taxes: Option<f64>,
    /// ISO 4217 code, such as BRL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// The lodging site searched (`sites` argument id, listed in the tool's description).
    pub site: String,
    /// Who sells it, a booking site or the hotel itself: on a site that sells its places, and on
    /// an ad for a place the results don't list, which comes without a price.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// The best a cashback or points program pays back at its `provider`, on a night's `price`
    /// less any `taxes` listed apart: only when the call asked for `cashback`. A rate quoted
    /// "up to" counts for nothing here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cashback: Option<Reward>,
    /// `price` less `cashback`'s `amount`. Only when the call asked for `cashback` and a program
    /// pays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_price: Option<f64>,
    pub url: String,
    /// Its class, from 1 to 5 stars.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stars: Option<u8>,
    /// What guests rate it, out of 5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f64>,
    /// How many ratings or reviews.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviews: Option<u64>,
    /// A paid placement.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sponsored: bool,
    /// Where it is: the street, from its own page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The neighborhood, from its own page: all a rental says of where it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neighborhood: Option<String>,
    /// What each provider charges for the trip, cheapest first, from the place's own page: at
    /// most [`OFFERS_MAX`].
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<StayOffer>,
    /// What to check before relying on its price: an offer far below the others, offers for
    /// other guests than asked, a page that listed none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The nights the site priced, when it says: checked against the trip's.
    #[serde(skip)]
    #[schemars(skip)]
    pub nights: Option<u32>,
}

/// The most offers a place lists.
pub const OFFERS_MAX: usize = 5;

/// What one provider charges for a place on the trip.
#[derive(Clone, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct StayOffer {
    /// Who sells it: a booking site, or the hotel itself.
    pub provider: String,
    /// One night, in the place's `currency`.
    pub price: f64,
    /// The best a cashback or points program pays back at its `provider`, on this price: only when the call
    /// asked for `cashback`. A rate quoted "up to" counts for nothing here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cashback: Option<Reward>,
    /// `price` less `cashback`'s `amount`: what it costs after the program pays back the rate the
    /// cashback site quotes, which its rules may lower. Only when the call asked for `cashback` and
    /// a program pays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_price: Option<f64>,
    /// Free cancellation, as the site words it ("Cancelamento gratuito até 12 de dez."); absent
    /// when it shows none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cancellation: Option<String>,
    /// How many guests the price is for, when the page says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub guests: Option<u8>,
}

/// What a place's own page says: where it is, and every provider's offer, cheapest first.
#[derive(Debug, Default, PartialEq)]
pub struct Place {
    pub address: Option<String>,
    pub neighborhood: Option<String>,
    pub offers: Vec<StayOffer>,
}

/// How much of each product to return.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    serde::Deserialize,
    schemars::JsonSchema,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
pub enum Detail {
    /// What compares products: title, price, store, URL, rating, reviews, sponsored, and the
    /// seller of a store that lists others' offers.
    #[default]
    Brief,
    /// Also the seller, brand, units sold, shipping and installments, as each store's results
    /// show them: Mercado Livre gives brand, units sold, shipping, and the seller on an official
    /// store's listing; Amazon units sold and shipping; AliExpress units sold, shipping and
    /// installments; KaBuM! seller, brand, free shipping and installments; Magazine Luiza seller,
    /// brand and installments; Casas Bahia installments; Google Shopping seller and installments.
    #[value(help = "also the seller, brand, units sold, shipping and installments")]
    Full,
}

impl Product {
    /// Whether it is a deal whose price is gone, as a deal board marks its post.
    pub fn expired(&self) -> bool {
        self.availability.as_deref() == Some("expired")
    }

    /// Keeps only what [`Detail::Brief`] returns.
    pub fn brief(&mut self) {
        if !self.by_seller {
            self.seller = None;
        }
        self.brand = None;
        self.sold = None;
        self.shipping = None;
        self.installments = None;
    }
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Offer {
    /// The rewards site or program, such as Méliuz or Livelo.
    pub program: String,
    /// `cashback` (money back) or `points` (points or miles per real spent).
    pub kind: String,
    /// What it pays, as the comparison site words it: "2% de Cashback", "0,50 pt(s)".
    pub rate: String,
    /// The percentage for cashback, or points per real, when the wording holds a number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    /// What it paid at this store over the last 30 days: only when the call asked for `history`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_30d: Option<Recent>,
}

/// What a program paid at a store on the days of the last 30 that the site has a record for, in
/// the unit of its `value`: a percentage for cashback, points per real otherwise.
#[derive(Clone, Copy, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Recent {
    /// The median of those days.
    pub usual: f64,
    /// The highest of them.
    pub best: f64,
    /// How many days they are.
    pub days: u32,
}

/// What a cashback or points program pays back at a seller, on one price (#146).
#[derive(Clone, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Reward {
    /// The program, such as Méliuz or Livelo.
    pub program: String,
    /// `cashback` (money back) or `points` (points or miles, worth what the config's
    /// `points-value` says 1,000 points of `program` are, in reais).
    pub kind: String,
    /// What it pays, as the cashback site words it: "8% de Cashback", "2 pt(s)". A program's rules
    /// may lower it. A rate quoted as a ceiling ("até 8%") is never taken off a price, so no
    /// reward has one.
    pub rate: String,
    /// What it pays back on this price (a stay's own: less the `taxes` listed apart), in the
    /// price's currency.
    pub amount: f64,
}

/// One flight as a flight search site lists it: paid in cash (`price`), in points (`points`
/// of a `program`, plus `taxes`), or either. On a round trip it is the outbound leg, priced for
/// both ways: the return legs are not listed.
#[derive(Clone, Debug, Default, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Flight {
    /// The airline, or airlines, as the site names them.
    pub airline: String,
    /// The airport it leaves from, by IATA code, as the site says it (the outbound leg's on a
    /// round trip): a site may take a code or city it doesn't know for another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The airport it lands at, by IATA code, as `from`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The day it leaves, as the site says it: compared with the day asked, not shown.
    #[serde(skip)]
    pub date: Option<jiff::civil::Date>,
    /// What it costs in `currency`: for every passenger, and both ways on a round trip, as the
    /// site prices it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    /// The best a cashback or points program pays back at its `provider`, or else its `airline`, on this price: only when the call
    /// asked for `cashback`. A rate quoted "up to" counts for nothing here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cashback: Option<Reward>,
    /// `price` less `cashback`'s `amount`: what it costs after the program pays back the rate the
    /// cashback site quotes, which its rules may lower. Only when the call asked for `cashback` and
    /// a program pays.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective_price: Option<f64>,
    /// ISO 4217 code, such as BRL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// What it costs in points or miles of `program`, besides `taxes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub points: Option<u64>,
    /// The points program, such as Smiles or LATAM Pass.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
    /// The taxes paid in money on top of `points`, in `currency`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taxes: Option<f64>,
    /// What a thousand of its points are worth when they pay for it instead of `price`:
    /// (price − taxes) ÷ points × 1000, in `currency`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_per_1000: Option<f64>,
    /// When it leaves and lands, as the site writes them ("06:25").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depart: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arrive: Option<String>,
    /// How long, as the site writes it ("1 h 25 min").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<String>,
    /// How many stops: 0 for a direct flight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stops: Option<u8>,
    /// The flight search site searched (`sites` argument id, listed in the tool's description).
    pub site: String,
    /// Who sells it, an airline or an agency, when the site says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Where to see or book it: the results page, when the site gives it no page of its own.
    pub url: String,
    /// A paid placement.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sponsored: bool,
}

/// One points promotion, such as a bonus for moving points from a bank to an airline program.
#[derive(Clone, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Promo {
    /// The promotion as the site words it.
    pub title: String,
    /// Its kind, as the site names it: a transfer bonus, points sold at a discount.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Where the points come from, such as a bank's program.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The program they go to, or that runs it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The bonus in percent, the most it pays: the program's rules may pay less.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bonus: Option<f64>,
    /// The last day it runs, as yyyy-mm-dd.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// The promotions site searched (`sites` argument id).
    pub site: String,
    /// The promotion's own page.
    pub url: String,
}

/// The first [`ITEMS_MAX`] results with a title and a URL, each `id` (or else URL) once, and how
/// many there are in all. Results that share a page, such as a store's coupons, each need an
/// `id`.
pub fn hits(items: Vec<Item>) -> (Vec<Hit>, usize) {
    let mut out: Vec<Hit> = Vec::new();
    let mut seen = HashSet::new();
    for i in items {
        let Some(url) = listed(&i) else { continue };
        let key = i.get("id").cloned().unwrap_or(url);
        if !seen.insert(key) || out.len() == ITEMS_MAX {
            continue;
        }
        let mut i = capped(i);
        let (Some(title), Some(url)) = (i.remove("title"), i.remove("url")) else {
            continue;
        };
        let snippet = i.remove("snippet");
        out.push(Hit {
            title,
            url,
            snippet,
            fields: i,
        });
    }
    (out, seen.len())
}

/// The first [`ITEMS_MAX`] products with a title and a URL, each once, priced as `how` says the
/// store writes money, and how many there are in all. Products with the same `id`, or else URL,
/// are one: an ad for a product the results also list on their own gives way to that listing,
/// where the listing is.
pub fn products(mut items: Vec<Item>, store: &str, how: dom::Style) -> (Vec<Product>, usize) {
    // A page may describe the variant it shows again, as a product of its own: the variant (with
    // an `id`) is kept, where both URL and title say it is the same and it has a price.
    let said = |i: &Item| Some((i.get("url")?.clone(), i.get("title")?.clone()));
    let priced = |i: &&Item| i.contains_key("id") && i.contains_key("price");
    let variants: HashSet<_> = (items.iter().filter(priced)).filter_map(said).collect();
    items.retain(|i| i.contains_key("id") || !said(i).is_some_and(|s| variants.contains(&s)));
    once(items, |i| product(i, store, how), |p| p.sponsored)
}

/// The first [`ITEMS_MAX`] places to stay with a title and a URL, each once, as [`products`]
/// keeps products, and how many there are in all.
pub fn stays(items: Vec<Item>, site: &str, how: dom::Style) -> (Vec<Stay>, usize) {
    once(items, |i| stay(i, site, how), |s| s.sponsored)
}

/// The first [`ITEMS_MAX`] of `items` that `make` makes, each `id` (or else URL) once, and how
/// many there are in all. An ad, by `sponsored`, for one the results also list on their own
/// gives way to that listing, where the listing is: an ad's place on the page is paid for.
fn once<T>(
    items: Vec<Item>,
    make: impl Fn(Item) -> Option<T>,
    sponsored: impl Fn(&T) -> bool,
) -> (Vec<T>, usize) {
    // An ad that gave way leaves `None` behind, so the places `seen` holds stay right.
    let mut out: Vec<Option<T>> = Vec::new();
    let mut kept = 0;
    // Where each product is in `out`; `None` past the first ITEMS_MAX.
    let mut seen: HashMap<String, Option<usize>> = HashMap::new();
    for i in items {
        let Some(url) = listed(&i) else { continue };
        let key = i.get("id").cloned().unwrap_or(url);
        let ad = match seen.get(&key) {
            Some(Some(at))
                if out[*at].as_ref().is_some_and(&sponsored) && !i.contains_key("sponsored") =>
            {
                Some(*at)
            }
            Some(_) => continue,
            None if kept == ITEMS_MAX => {
                seen.insert(key, None);
                continue;
            }
            None => None,
        };
        let Some(p) = make(i) else {
            continue;
        };
        if let Some(at) = ad {
            out[at] = None;
            kept -= 1;
        }
        seen.insert(key, Some(out.len()));
        out.push(Some(p));
        kept += 1;
    }
    (out.into_iter().flatten().collect(), seen.len())
}

/// `i` as a product, when it has a title and a URL.
fn product(i: Item, store: &str, how: dom::Style) -> Option<Product> {
    let mut i = capped(i);
    let (title, url) = (i.remove("title")?, i.remove("url")?);
    // A price of 0 is a listing that shows none, as an unavailable one does.
    let money = |k: &str| {
        i.get(k)
            .and_then(|t| dom::money(t, how))
            .filter(|p| p.0 > 0.0)
    };
    let (mut price, mut list) = (money("price"), money("card_price"));
    // `price` is the lower of the two: a definition may read the card price first.
    if list
        .as_ref()
        .is_some_and(|l| price.as_ref().is_none_or(|p| l.0 < p.0))
    {
        std::mem::swap(&mut price, &mut list);
    }
    // A card price above what the interest-free installments add up to is a list price the
    // store struck through, not the card's: the card pays their total. The installments needn't
    // be the price divided and rounded (10x de 166,75 for 1.666,96), so 1% over is still it.
    let free = (i.get("interest_free")).and_then(|t| installments_total(t, how));
    let card_price = (list.map(|l| l.0))
        .map(|l| match free {
            Some(total) if l > total * 1.01 => total,
            _ => l,
        })
        .filter(|l| price.as_ref().is_some_and(|p| *l > p.0));
    // A price before a discount is above what the buyer pays by card too.
    let above = card_price.or(price.as_ref().map(|p| p.0));
    let was_price = (money("was_price").map(|p| p.0)).filter(|o| above.is_none_or(|a| *o > a));
    // schema.org's own URL for it, as its short name; or, where the store says only how many are
    // left, whether any is.
    let availability = i.remove("availability").map(|a| {
        (a.trim_start_matches("https://schema.org/"))
            .trim_start_matches("http://schema.org/")
            .to_owned()
    });
    let stock = i.get("stock").and_then(|t| dom::count(t, how));
    let availability = availability
        .or_else(|| stock.map(|n| if n == 0 { "OutOfStock" } else { "InStock" }.to_owned()));
    let no_price = price
        .is_none()
        .then(|| no_price(&i, availability.as_deref()));
    Some(Product {
        cashback: None,
        effective_price: None,
        title,
        variant: i.remove("variant"),
        price: price.as_ref().map(|p| p.0),
        no_price,
        card_price,
        currency: i
            .remove("currency")
            .or_else(|| price.as_ref().and_then(|p| p.1.clone())),
        was_price,
        availability,
        store: store.to_owned(),
        seller: i.remove("seller"),
        brand: i.remove("brand"),
        url,
        rating: i.get("rating").and_then(|t| dom::rating(t, how.rating_max)),
        reviews: i.get("reviews").and_then(|t| dom::count(t, how)),
        sold: i.get("sold").and_then(|t| dom::count(t, how)),
        shipping: i.remove("shipping"),
        installments: i.remove("installments"),
        coupon: i.remove("coupon"),
        posted: i.remove("posted").map(date_only),
        votes: i.get("votes").and_then(|t| votes(t)),
        sponsored: i.contains_key("sponsored"),
        related: i.contains_key("related"),
        loose: false,
        by_seller: false,
    })
}

/// A timestamp ("2027-01-01T22:58:52Z") as its date; anything else as it is.
fn date_only(text: String) -> String {
    match text.split_once('T') {
        Some((date, _)) if date.parse::<jiff::civil::Date>().is_ok() => date.to_owned(),
        _ => text,
    }
}

/// A score such as "-5" or "218°".
fn votes(text: &str) -> Option<i64> {
    let n: f64 = text.trim().trim_end_matches('°').trim().parse().ok()?;
    n.is_finite().then_some(n.round() as i64)
}

/// A product's price over the days a site recorded it.
#[derive(Clone, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct PriceHistory {
    /// The first and last days recorded.
    pub from: String,
    pub to: String,
    /// How many days have a price.
    pub days: u32,
    /// The price on `to`, in the product's currency.
    pub latest: f64,
    pub lowest: f64,
    /// The last day at `lowest`.
    pub lowest_on: String,
    pub highest: f64,
    /// The median of the days.
    pub usual: f64,
    /// The lowest price of each week (or longer, so that there are at most twelve), by its day.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lows: Vec<Low>,
    /// What the history leaves out, as the site's definition says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Low {
    pub date: String,
    pub price: f64,
}

/// The most entries [`PriceHistory::lows`] lists.
const LOWS: usize = 12;

/// `days`, each a date and a price, as a [`PriceHistory`]: `None` with no day of a date and a
/// price above 0. A date's lowest price stands for it.
pub fn price_history(days: Vec<(String, f64)>, note: Option<String>) -> Option<PriceHistory> {
    let cents = |x: f64| (x * 100.0).round() / 100.0;
    let mut by_day = std::collections::BTreeMap::new();
    for (date, price) in days {
        let Ok(date) = date_only(date).parse::<jiff::civil::Date>() else {
            continue;
        };
        if price.is_finite() && price > 0.0 {
            let price = cents(price);
            let at = by_day.entry(date.to_string()).or_insert(price);
            *at = at.min(price);
        }
    }
    let days: Vec<(String, f64)> = by_day.into_iter().collect();
    let (first, last) = (days.first()?.clone(), days.last()?.clone());
    // Of equal prices, the latest day: `min_by` keeps the first it sees, which `rev` makes that.
    let low = |of: &[(String, f64)]| of.iter().rev().min_by(|a, b| a.1.total_cmp(&b.1)).cloned();
    let (lowest_on, lowest) = low(&days)?;
    let mut prices: Vec<f64> = days.iter().map(|d| d.1).collect();
    prices.sort_by(f64::total_cmp);
    let mid = prices.len() / 2;
    let usual = match prices.len() % 2 {
        0 => cents((prices[mid - 1] + prices[mid]) / 2.0),
        _ => prices[mid],
    };
    // Weeks counted back from the last day, so that the latest one is whole.
    let week = match days.len() <= LOWS {
        true => 1,
        false => days.len().div_ceil(LOWS).max(7),
    };
    let mut lows: Vec<Low> = (days.rchunks(week).filter_map(low))
        .map(|(date, price)| Low { date, price })
        .collect();
    lows.reverse();
    Some(PriceHistory {
        from: first.0,
        to: last.0,
        days: u32::try_from(days.len()).unwrap_or(u32::MAX),
        latest: last.1,
        lowest,
        lowest_on,
        highest: *prices.last()?,
        usual,
        lows,
        note,
    })
}

/// What installments such as "12x de R$ 60,75" add up to, to the cent.
fn installments_total(text: &str, how: dom::Style) -> Option<f64> {
    let (count, each) = text.split_once('x')?;
    let count: f64 = count.split_whitespace().last()?.parse().ok()?;
    let total = count * dom::money(each, how)?.0;
    Some((total * 100.0).round() / 100.0)
}

/// The first [`ITEMS_MAX`] flights with an airline (`title`) and a URL, each `id` (or else URL)
/// once, as [`products`] keeps products, and how many there are in all.
pub fn flights(items: Vec<Item>, site: &str, how: dom::Style) -> (Vec<Flight>, usize) {
    once(items, |i| flight(i, site, how), |f| f.sponsored)
}

/// `i` as a flight, when it has an airline (`title`) and a URL.
fn flight(i: Item, site: &str, how: dom::Style) -> Option<Flight> {
    let mut i = capped(i);
    let (airline, url) = (i.remove("title")?, i.remove("url")?);
    let money = |k: &str| (i.get(k)).and_then(|t| dom::money(t, how));
    let (price, taxes) = (money("price").filter(|p| p.0 > 0.0), money("taxes"));
    let points = (i.get("points"))
        .and_then(|t| dom::count(t, how))
        .filter(|p| *p > 0);
    let value_per_1000 = match (&price, points) {
        (Some(p), Some(n)) => {
            let cash = p.0 - taxes.as_ref().map_or(0.0, |t| t.0);
            Some((cash / n as f64 * 1000.0 * 100.0).round() / 100.0).filter(|v| *v > 0.0)
        }
        _ => None,
    };
    let stops = (i.get("stops"))
        .and_then(|t| dom::number(t))
        .filter(|n| *n < 10.0);
    Some(Flight {
        cashback: None,
        effective_price: None,
        airline,
        from: i.remove("from"),
        to: i.remove("to"),
        date: i.remove("date").and_then(|d| d.parse().ok()),
        currency: (i.remove("currency"))
            .or_else(|| price.as_ref().or(taxes.as_ref()).and_then(|p| p.1.clone())),
        price: price.map(|p| p.0),
        points,
        program: i.remove("program"),
        taxes: taxes.map(|t| t.0),
        value_per_1000,
        depart: i.remove("depart"),
        arrive: i.remove("arrive"),
        duration: i.remove("duration"),
        stops: stops.map(|n| n as u8),
        site: site.to_owned(),
        provider: i.remove("provider"),
        url,
        sponsored: i.contains_key("sponsored"),
    })
}

/// The earliest date it can be today anywhere on Earth: no time zone is more than a day from
/// UTC's date, so a date before this has passed for everyone. Reads no system time zone, which
/// would cost a tz database in the binary.
// shortcut: a promotion that ended up to a day ago may still show, and a flight is accepted a day
// late; upgrade to the system time zone if that ever matters.
pub fn earliest_today() -> jiff::civil::Date {
    let today = jiff::tz::Offset::UTC
        .to_datetime(jiff::Timestamp::now())
        .date();
    today.yesterday().unwrap_or(today)
}

/// The first [`ITEMS_MAX`] promotions with a title and a URL, each once, and how many there
/// are in all, their `until` read as `dates` writes a date. Those that ended before `today` are
/// left out of both.
pub fn promos(
    items: Vec<Item>,
    site: &str,
    dates: Option<&str>,
    today: jiff::civil::Date,
) -> (Vec<Promo>, usize) {
    let all = items.into_iter().filter_map(|i| {
        let mut i = capped(i);
        let (title, url) = (i.remove("title")?, i.remove("url")?);
        let until = (i.remove("until"))
            .and_then(|u| crate::sites::read_date(&u, dates.unwrap_or("yyyy-mm-dd")));
        (until.is_none_or(|u| u >= today)).then(|| Promo {
            title,
            kind: i.remove("kind"),
            from: i.remove("from"),
            to: i.remove("to"),
            bonus: i.get("bonus").and_then(|b| dom::number(b)),
            until: until.map(|u| u.to_string()),
            site: site.to_owned(),
            url,
        })
    });
    let mut seen = HashSet::new();
    let kept: Vec<Promo> =
        (all.filter(|p| seen.insert((p.title.clone(), p.url.clone())))).collect();
    let total = kept.len();
    (kept.into_iter().take(ITEMS_MAX).collect(), total)
}

/// `i` as a place to stay, when it has a title and a URL.
fn stay(i: Item, site: &str, how: dom::Style) -> Option<Stay> {
    let mut i = capped(i);
    let (title, url) = (i.remove("title")?, i.remove("url")?);
    let money = |k: &str| {
        (i.get(k))
            .and_then(|t| dom::money(t, how))
            .filter(|p| p.0 > 0.0)
    };
    let (price, total, taxes) = (money("price"), money("total"), money("taxes"));
    let number = |k: &str| i.get(k).and_then(|t| dom::number(t));
    let stars = number("stars")
        .filter(|s| (1.0..=5.0).contains(s))
        .map(|s| s as u8);
    // A count, so a site's `units` apply: Booking's "1 semana" is 7.
    let nights = (i.get("nights").and_then(|t| dom::count(t, how)))
        .filter(|n| *n >= 1)
        .and_then(|n| u32::try_from(n).ok());
    let rating = i.get("rating").and_then(|t| dom::rating(t, how.rating_max));
    let reviews = i.get("reviews").and_then(|t| dom::count(t, how));
    let cents = |x: f64| (x * 100.0).round() / 100.0;
    let taxes = taxes.map(|t| t.0);
    let whole = total
        .as_ref()
        .map(|t| cents(t.0 + taxes.unwrap_or_default()));
    let night = (price.as_ref().map(|p| p.0)).or_else(|| Some(cents(whole? / f64::from(nights?))));
    Some(Stay {
        title,
        price: night,
        total: whole,
        // Said only when it was added to a total.
        taxes: taxes.filter(|_| whole.is_some()),
        currency: (i.remove("currency")).or_else(|| price.or(total).and_then(|p| p.1)),
        site: site.to_owned(),
        provider: i.remove("provider"),
        cashback: None,
        effective_price: None,
        url,
        stars,
        rating,
        reviews,
        nights,
        sponsored: i.contains_key("sponsored"),
        address: None,
        neighborhood: None,
        offers: Vec::new(),
        warnings: Vec::new(),
    })
}

/// A place's own page as [`Place`]: its page fields, and its offers (those with a provider and
/// a price) with the cheapest of each provider only, cheapest first.
pub fn place(offers: Vec<Item>, about: Item, how: dom::Style) -> Place {
    let mut by: Vec<StayOffer> = Vec::new();
    for i in offers.into_iter().map(capped) {
        let price = (i.get("price"))
            .and_then(|t| dom::money(t, how))
            .map(|p| p.0)
            .filter(|p| *p > 0.0);
        let (Some(provider), Some(price)) = (i.get("provider"), price) else {
            continue;
        };
        let offer = StayOffer {
            cashback: None,
            effective_price: None,
            provider: provider.clone(),
            price,
            cancellation: i.get("cancellation").cloned(),
            guests: (i.get("guests"))
                .and_then(|t| dom::number(t))
                .filter(|n| (1.0..=255.0).contains(n))
                .map(|n| n as u8),
        };
        match by.iter_mut().find(|o| o.provider == offer.provider) {
            // The cheaper wins; of equal ones, the row that says its guests.
            Some(o) if offer.price < o.price || (offer.price == o.price && o.guests.is_none()) => {
                *o = offer
            }
            Some(_) => {}
            None => by.push(offer),
        }
    }
    by.sort_by(|a, b| a.price.total_cmp(&b.price));
    let about = capped(about);
    Place {
        address: about.get("address").cloned(),
        neighborhood: about.get("neighborhood").cloned(),
        offers: by,
    }
}

/// Offers with a program and a rate, best first within each kind, at most [`ITEMS_MAX`]. A rate
/// in percent is cashback; any other, points or miles per real.
pub fn offers(items: Vec<Item>) -> Vec<Offer> {
    let mut out: Vec<Offer> = items
        .into_iter()
        .map(capped)
        .filter_map(|mut i| {
            let (program, rate) = (i.remove("program")?, i.remove("rate")?);
            Some(Offer {
                kind: if rate.contains('%') {
                    "cashback"
                } else {
                    "points"
                }
                .into(),
                value: dom::number(&rate),
                program,
                rate,
                last_30d: None,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        a.kind.cmp(&b.kind).then(
            b.value
                .unwrap_or_default()
                .total_cmp(&a.value.unwrap_or_default()),
        )
    });
    out.truncate(ITEMS_MAX);
    out
}

#[cfg(test)]
mod tests {
    //! The built-in sites against pages saved from them (`tests/fixtures`).
    use super::*;
    use crate::page::Page;
    use crate::sites::{Kind, Sites};

    fn read(kind: Kind, id: &str, fixture: &str, url: &str, query: &str) -> (Vec<Item>, Item) {
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/{fixture}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let sites = Sites::built_in().unwrap();
        sites
            .get(kind, id)
            .unwrap()
            .read(&Page::from_html(url, html), query)
            .unwrap()
    }

    fn search(id: &str, fixture: &str, query: &str) -> Vec<Hit> {
        let url = format!("https://www.{id}.com/search?q={query}");
        hits(read(Kind::Search, id, fixture, &url, query).0).0
    }

    fn shop(id: &str, fixture: &str, url: &str, query: &str) -> Vec<Product> {
        let sites = Sites::built_in().unwrap();
        let how = sites.get(Kind::Shop, id).unwrap().style();
        products(read(Kind::Shop, id, fixture, url, query).0, id, how).0
    }

    #[test]
    fn google() {
        let hits = search(
            "google",
            "google-search.html",
            "rust html to markdown crate",
        );
        assert_eq!(hits.len(), 10, "{hits:#?}");
        assert_eq!(hits[0].title, "h2m - crates.io: Rust Package Registry");
        // Google's own redirect, whose target only Google knows: fetching it loads the result
        // in a private context once the redirect leaves Google. `site` says where it leads.
        assert!(
            hits[0].url.starts_with("https://www.google.com/goto?"),
            "{}",
            hits[0].url
        );
        assert_eq!(hits[0].fields["site"], "https://crates.io › crates");
        let snippet = hits[0].snippet.as_deref().unwrap();
        assert!(snippet.contains("HTML-to-Markdown converter"), "{snippet}");
    }

    /// Where a video result has its address, Google puts its numbers (issue #405).
    #[test]
    fn a_videos_numbers_are_not_its_site() {
        let result = |href: &str, cite: &str| {
            format!(
                r#"<div class="MjjYud"><a href="{href}"><h3>T</h3><cite>{cite}</cite></a></div>"#
            )
        };
        let page = [
            result(
                "https://www.youtube.com/watch?v=od4utASNcbo",
                "Mais de 2,3 mil visualizações · há 19 horas",
            ),
            result("https://youtu.be/od4utASNcbo", "1.2K views · 3 hours ago"),
            result("https://example.com/a", "example.com › a"),
            result("/goto?url=CAES", "2 marcações \"Gostei\" · há 10 meses"),
        ];
        let page = format!(r#"<div id="rso">{}</div>"#, page.concat());
        let sites = Sites::built_in().unwrap();
        let google = sites.get(Kind::Search, "google").unwrap();
        let url = "https://www.google.com/search?q=t";
        let (items, _) = google.read(&Page::from_html(url, page), "t").unwrap();
        let site: Vec<_> = items
            .iter()
            .map(|i| i.get("site").map(String::as_str))
            .collect();
        // A `/goto` link names no target, so there is no host to give.
        assert_eq!(
            site,
            [
                Some("www.youtube.com"),
                Some("youtu.be"),
                Some("example.com › a"),
                None
            ]
        );
    }

    #[test]
    fn google_in_portuguese() {
        let hits = search("google", "google-search-pt.html", "melhor air fryer 2026");
        assert!(hits.len() >= 6, "{hits:#?}");
        assert!(hits.iter().any(|h| h.title.contains("Air Fryer")));
    }

    #[test]
    fn bing() {
        let hits = search("bing", "bing.html", "rust html to markdown crate");
        assert!(hits.len() >= 8, "{hits:#?}");
        assert_eq!(hits[0].title, "markdown - Rust - Docs.rs");
        assert!(
            hits[0].url.starts_with("https://docs.rs/"),
            "{}",
            hits[0].url
        );
        assert!(hits[0].snippet.as_deref().unwrap().contains("to_html"));
    }

    #[test]
    fn duckduckgo() {
        let html = "https://html.duckduckgo.com/html/?q=rust+html+to+markdown+crate";
        let (items, _) = read(Kind::Search, "duckduckgo", "duckduckgo.html", html, "x");
        let (hits, _) = hits(items);
        assert!(hits.len() >= 8, "{hits:#?}");
        assert_eq!(hits[0].url, "https://docs.rs/markdown/latest/markdown/");
        assert!(hits[0].snippet.is_some());
    }

    #[test]
    fn mercadolivre() {
        // Its loading screen, as a tab in the background shows it: no cards drawn, the results
        // only in the data its scripts draw them from.
        let got = shop(
            "mercadolivre",
            "mercadolivre.html",
            "https://lista.mercadolivre.com.br/dps-175v-sinalizacao-remota",
            "dps 175v sinalizacao remota",
        );
        assert_eq!(got.len(), 4, "{got:#?}");
        let ad = &got[0];
        assert!(ad.sponsored);
        // The card's label is the brand, and names no seller.
        assert_eq!(ad.brand.as_deref(), Some("CLAMPER"));
        assert_eq!(ad.seller, None);
        assert_eq!(ad.rating, Some(5.0));
        assert_eq!(ad.sold, Some(500));
        // The listing, not the click counter.
        assert_eq!(ad.url, "https://produto.mercadolivre.com.br/MLB-3656361935");
        // The second ad's listing is also a result of its own, last: one product, there.
        let also = &got[3];
        assert!(!also.sponsored);
        assert!(also.url.ends_with("/up/MLBU2222222222"), "{}", also.url);
        let p = &got[1];
        assert_eq!(p.title, "Kit 3 Dps Compact 175v 20ka 0,8kv Azul Embrastec");
        assert_eq!(
            p.url,
            "https://www.mercadolivre.com.br/kit-3-dps-compact-175v-20ka-08kv-azul-embrastec/up/MLBU5251944165"
        );
        assert_eq!(p.price, Some(92.0));
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.brand.as_deref(), Some("EMBRASTEC"));
        assert_eq!(p.shipping.as_deref(), Some("Grátis"));
        assert!(!p.sponsored);
        let discounted = &got[2];
        let (now, was) = (discounted.price.unwrap(), discounted.was_price.unwrap());
        assert!(now < was, "{now} {was}");
        // An official store's card names the seller after the brand.
        assert_eq!(discounted.brand.as_deref(), Some("CLAMPER"));
        assert_eq!(discounted.seller.as_deref(), Some("Loja Exemplo"));
    }

    #[test]
    fn kabum() {
        let got = shop(
            "kabum",
            "kabum.html",
            "https://www.kabum.com.br/busca/ssd-nvme-1tb",
            "ssd nvme 1tb",
        );
        assert_eq!(got.len(), 6, "{got:#?}");
        let p = &got[0];
        assert_eq!(
            p.url,
            "https://www.kabum.com.br/produto/621162/ssd-kingston-nv3-1-tb-m-2-2280-pcie-4-0-x4-nvme-leitura-6000-mb-s-gravacao-4000-mb-s-azul-snv3s-1000g"
        );
        // By PIX, and by card in 10 installments.
        assert_eq!((p.price, p.card_price), (Some(1149.99), Some(1352.93)));
        assert_eq!(p.was_price, None);
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.seller.as_deref(), Some("KaBuM!"));
        assert_eq!(p.brand.as_deref(), Some("Kingston"));
        assert_eq!((p.rating, p.reviews), (Some(5.0), Some(2248)));
        assert_eq!(p.installments.as_deref(), Some("10x de R$ 135,29"));
        assert_eq!(got[1].seller.as_deref(), Some("TERABYTE"));
        assert_eq!(got[1].rating, Some(4.9));
        assert_eq!(p.shipping, None);
        assert_eq!(got[2].shipping.as_deref(), Some("Frete grátis"));
        // A flash offer: the prices its card shows, under the one struck through.
        let offer = &got[4];
        assert_eq!(
            (offer.price, offer.card_price, offer.was_price),
            (Some(1199.99), Some(1411.75), Some(1529.4))
        );
        // An offer for signed-in shoppers only (its flag set by hand): the product's own prices,
        // one by PIX and by card alike.
        // And one for Prime members only (also by hand).
        for own in [&got[3], &got[5]] {
            assert_eq!(
                (own.price, own.card_price, own.was_price),
                (Some(1399.99), None, None),
                "{}",
                own.title
            );
        }
    }

    #[test]
    fn magalu() {
        let got = shop(
            "magalu",
            "magalu.html",
            "https://www.magazineluiza.com.br/busca/air+fryer/",
            "air fryer",
        );
        // An ad listed again further down is one product, where it is listed.
        assert_eq!(got.len(), 6, "{got:#?}");
        let ad = &got[0];
        assert!(ad.sponsored);
        assert_eq!(
            ad.url,
            "https://www.magazineluiza.com.br/fritadeira-eletrica-air-fryer-oven-12l-gallant-gfe12-super-family-127v/p/gghf849hj5/ep/efso/"
        );
        // By PIX, and by card; its "list" price is the card price, no discount.
        assert_eq!((ad.price, ad.card_price), (Some(605.0), Some(711.77)));
        assert_eq!(ad.was_price, None);
        assert_eq!(ad.seller.as_deref(), Some("Webcontinental"));
        assert_eq!(ad.brand.as_deref(), Some("Gallant"));
        assert_eq!((ad.rating, ad.reviews), (Some(4.89), Some(64)));
        assert_eq!(ad.installments.as_deref(), Some("10x sem juros"));
        assert!(!got[2].sponsored);
        assert_eq!(got[2].seller.as_deref(), Some("Magalu"));
        let sale = &got[1];
        assert_eq!(
            (sale.price, sale.card_price, sale.was_price),
            (Some(511.41), Some(549.9), Some(879.9))
        );
        assert_eq!(got[3].rating, None);
        // One price by PIX and by card alike.
        assert_eq!((got[4].price, got[4].card_price), (Some(559.19), None));
        // A best price by Magalu's own card (set by hand) isn't the PIX price.
        assert_eq!((got[5].price, got[5].card_price), (Some(559.19), None));
    }

    #[test]
    fn casasbahia_in_a_narrow_window() {
        let got = shop(
            "casasbahia",
            "casasbahia-mobile.html",
            "https://www.casasbahia.com.br/air-fryer-4-litros/b",
            "air fryer",
        );
        assert_eq!(got.len(), 3, "{got:#?}");
        assert_eq!(
            (got[1].price, got[1].card_price, got[1].was_price),
            (Some(269.0), Some(298.89), Some(351.16))
        );
        // Not drawn yet: no price.
        assert_eq!(got[2].price, None);
        // `ready` waits while no card has its price, as when a search opens.
        let sites = Sites::built_in().unwrap();
        let ready = sites
            .get(Kind::Shop, "casasbahia")
            .unwrap()
            .ready
            .clone()
            .unwrap();
        let html = include_str!("../tests/fixtures/casasbahia-mobile.html");
        let ready_in = |html: &str| dom_query::Document::from(html).select(&ready).exists();
        assert!(ready_in(html));
        assert!(!ready_in(&html.replace("price-section", "price-skeleton")));
    }

    #[test]
    fn casasbahia() {
        let got = shop(
            "casasbahia",
            "casasbahia.html",
            "https://www.casasbahia.com.br/air-fryer/b",
            "air fryer",
        );
        // The first ad's product is also listed further down (by hand): one product, where it is
        // listed, unsponsored.
        assert_eq!(got.len(), 5, "{got:#?}");
        let it = &got[4];
        assert!(!it.sponsored);
        assert!(!it.url.contains("idLojista"), "{}", it.url);
        assert_eq!(
            it.title,
            "Fritadeira Air Fryer Britânia Bfr46Pi 4,6L Analógico 1500W"
        );
        assert!(it.url.starts_with("https://www.casasbahia.com.br/fritadeira-air-fryer-britania-bfr46pi-46l-analogico-1500w/p/1558876004"), "{}", it.url);
        // Its card shows one price for PIX and card alike.
        assert_eq!((it.price, it.card_price), (Some(531.0), None));
        assert_eq!(it.was_price, Some(1065.15));
        assert_eq!(it.installments.as_deref(), Some("6x de R$ 88,50 sem juros"));
        assert_eq!((it.rating, it.reviews), (None, Some(0)));
        assert_eq!(it.currency.as_deref(), Some("BRL"));
        assert!(got[0].sponsored);
        assert_eq!(
            (got[0].price, got[0].card_price),
            (Some(398.05), Some(419.0))
        );
        let p = &got[1];
        assert!(!p.sponsored);
        assert_eq!(
            (p.price, p.card_price, p.was_price),
            (Some(499.0), Some(567.05), Some(660.45))
        );
        assert_eq!((p.rating, p.reviews), (Some(4.88), Some(894)));
        assert_eq!(p.installments.as_deref(), Some("12x de R$ 53,59"));
    }

    #[test]
    fn olx() {
        // Trimmed from pages a third party saved from the site, not ones ssoxy saved (see the
        // fixture): it shows that the definition reads the markup of 2026-10-23, not that OLX
        // still uses it.
        let url = "https://www.olx.com.br/brasil?q=iphone";
        let (items, _) = read(Kind::Shop, "olx", "olx.html", url, "iphone");
        // The number its address ends with.
        assert_eq!(items[0]["id"], "1542267399");
        let got = shop("olx", "olx.html", url, "iphone");
        assert_eq!(got.len(), 6, "{got:#?}");
        let p = &got[0];
        assert_eq!(p.title, "iPhone 15 no preçinho");
        // The ad's own address, on its state's host.
        assert_eq!(
            p.url,
            "https://rj.olx.com.br/rio-de-janeiro-e-regiao/celulares/iphone-15-no-precinho-1542267399"
        );
        // "R$ 2.200": the dot groups thousands, and the price is 2,200 reais.
        assert_eq!(
            (p.price, p.card_price, p.was_price),
            (Some(2200.0), None, None)
        );
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.shipping.as_deref(), Some("Frete grátis"));
        assert_eq!(p.installments.as_deref(), Some("10x de R$ 220,00"));
        assert!(!p.sponsored && !p.related);
        // Lowered by its seller, and shown first for a fee ("Destaque").
        let sale = &got[1];
        assert_eq!((sale.price, sale.was_price), (Some(1500.0), Some(1800.0)));
        assert!(sale.sponsored);
        assert_eq!(got[2].was_price, Some(4599.0));
        assert!(!got[2].sponsored);
        // An ad that takes no OLX Pay has no such pills.
        let plain = &got[3];
        assert_eq!(plain.price, Some(2100.0));
        assert_eq!(
            (plain.shipping.as_deref(), plain.installments.as_deref()),
            (None, None)
        );
        assert!(!plain.sponsored);
        // A car, on a vertical card, whose "Destaque" is not an `olx-adcard__primary-badge`: found
        // by its label.
        // Its pill ("Aceita trocas") says nothing of shipping.
        let car = &got[4];
        assert!(car.title.starts_with("BMW X1"), "{car:#?}");
        assert!(car.sponsored, "{car:#?}");
        assert_eq!(car.price, Some(119_990.0));
        assert_eq!(
            (car.shipping.as_deref(), car.installments.as_deref()),
            (None, None)
        );
        // A price in millions groups its thousands with dots twice: "R$ 1.990.000" reads as one
        // only because the entry says the decimals come after a comma. Its IPTU and condominium
        // lines are no installments.
        let flat = &got[5];
        assert_eq!(flat.price, Some(1_990_000.0));
        assert_eq!(flat.installments, None);
        assert!(!flat.sponsored);
    }

    #[test]
    fn olx_marks_what_it_shows_for_no_match_as_related() {
        let sites = Sites::built_in().unwrap();
        let olx = sites.get(Kind::Shop, "olx").unwrap();
        let card = |t: &str, n: u32| {
            format!(
                r#"<section class="olx-adcard"><a class="olx-adcard__link" href="https://sp.olx.com.br/x/{t}-{n}"><h2 class="olx-adcard__title">{t}</h2></a><h3 class="olx-adcard__price">R$ 10</h3></section>"#
            )
        };
        let related = |html: String| {
            let page = Page::from_html("https://www.olx.com.br/brasil?q=x", html);
            let got = products(olx.read(&page, "x").unwrap().0, "olx", olx.style()).0;
            got.iter().map(|p| p.related).collect::<Vec<_>>()
        };
        // Nothing found: the notice, and ads picked for the visitor under it (by hand: the page
        // draws them after it loads).
        let none = r#"<div class="AdNotFound-module-scss-module__YGp7Ka__wrapper"><span class="typo-title-large">Ops! Nenhum anúncio foi encontrado.</span></div>"#;
        assert_eq!(related(format!("{none}{}", card("Bicicleta", 1))), [true]);
        // The notice by its words alone, if its class changes.
        let words = "<p><span>Ops! Nenhum anúncio foi encontrado.</span></p>";
        assert_eq!(related(format!("{words}{}", card("Bicicleta", 1))), [true]);
        // But not a span that only mentions it.
        let tip = "<span>Dica: se Nenhum anúncio foi encontrado, tente outras palavras.</span>";
        assert_eq!(related(format!("{tip}{}", card("Bicicleta", 1))), [false]);
        // Results: all matches.
        assert_eq!(
            related(format!("{}{}", card("Bicicleta", 1), card("Bike", 2))),
            [false, false]
        );
        // A title that holds every word of the query is a match all the same, however it is
        // written (`sites::holds_every_word`).
        let shown = format!("{none}{}{}", card("SSD 1 TB", 1), card("SSD 500 GB", 2));
        let page = Page::from_html("https://www.olx.com.br/brasil?q=x", shown);
        let got = products(olx.read(&page, "ssd 1tb").unwrap().0, "olx", olx.style()).0;
        assert_eq!(
            got.iter().map(|p| p.related).collect::<Vec<_>>(),
            [false, true]
        );
    }

    #[test]
    fn facebook_marketplace() {
        // Trimmed from a page ssoxy saved on 2026-12-17 (see the fixture). The page's own address
        // is `/marketplace/<city id>/search/`, which names the account's place: nothing here does.
        let url = "https://www.facebook.com/marketplace/search/?query=bicicleta";
        let (items, _) = read(
            Kind::Shop,
            "facebook_marketplace",
            "facebook-marketplace.html",
            url,
            "bicicleta",
        );
        // The number the card's link has after `/item/`.
        assert_eq!(items[0]["id"], "100000000000001");
        let got = shop(
            "facebook_marketplace",
            "facebook-marketplace.html",
            url,
            "bicicleta",
        );
        assert_eq!(got.len(), 9, "{got:#?}");
        let p = &got[0];
        assert_eq!(p.title, "Bicicleta aro 29 usada");
        // Without the `ref` and `tracking` parameters the card's link has, on the page's host.
        assert_eq!(
            p.url,
            "https://www.facebook.com/marketplace/item/100000000000001/"
        );
        assert_eq!(
            (p.price, p.card_price, p.was_price),
            (Some(300.0), None, None)
        );
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!((p.availability.as_deref(), p.no_price), (None, None));
        assert!(!p.sponsored && !p.related);
        // The "Acabou de chegar" pill over the picture is not the title, and not the price.
        assert_eq!(got[2].title, "Bicicleta aro 20 em bom estado");
        assert_eq!(got[2].price, Some(350.0));
        // A free listing shows "Gratuito" where a price goes: 0 is no price, so it comes without
        // one, and says why.
        let free = &got[3];
        assert_eq!(free.title, "Bicicleta para doar");
        assert_eq!(
            (free.price, free.no_price, free.availability.as_deref()),
            (None, Some(NoPrice::NotRead), Some("Gratuito"))
        );
        // A lowered price shows the old one next to it, in an element of its own.
        let sale = &got[5];
        assert_eq!((sale.price, sale.was_price), (Some(750.0), Some(800.0)));
        // Prices over 999 group their thousands with a dot: "R$1.500 R$2.000" and "R$10.000".
        let sale = &got[7];
        assert_eq!(sale.title, "Bicicleta de estrada");
        assert_eq!((sale.price, sale.was_price), (Some(1500.0), Some(2000.0)));
        assert_eq!(got[8].price, Some(10_000.0));
        // Every other card is the first line of its link and nothing else.
        assert!(
            got.iter().all(|p| !p.title.contains("R$")
                && !p.title.contains("Acabou")
                && !p.title.contains(", ")),
            "{got:#?}"
        );
    }

    #[test]
    fn shopee() {
        // Hand-written from the markup Shopee documents, not saved from the site (see the
        // fixture): it shows that the definition reads that markup, not that Shopee still uses it.
        let got = shop(
            "shopee",
            "shopee.html",
            "https://shopee.com.br/search?keyword=mouse",
            "mouse",
        );
        // The ad and its listing are one product, where the listing is.
        assert_eq!(got.len(), 4, "{got:#?}");
        let mouse = &got[0];
        assert_eq!(mouse.title, "Mouse Sem Fio Exemplo 2.4G Recarregável");
        // Without the tracking parameters.
        assert_eq!(
            mouse.url,
            "https://shopee.com.br/Mouse-Sem-Fio-Exemplo-i.100200300.4000500600"
        );
        assert_eq!(mouse.price, Some(29.9));
        assert_eq!(mouse.currency.as_deref(), Some("BRL"));
        assert_eq!(mouse.sold, Some(1200));
        // A range prices at its lower end.
        assert_eq!(got[1].price, Some(189.9));
        assert_eq!(got[1].sold, Some(500));
        let phone = &got[2];
        assert_eq!(phone.price, Some(59.0));
        assert!(!phone.sponsored, "{phone:#?}");
        assert_eq!(phone.sold, Some(20));
        // "10mil+ vendidos".
        assert_eq!(got[3].sold, Some(10_000));
    }

    #[test]
    fn shopee_reads_only_the_cards_it_drew() {
        // A background tab reads Shopee before it draws most of its cards: 10 with a link among
        // 49 empty ones here (synthetic, shaped as the live page of 2026-12-10 was). Only the
        // drawn cards are results; the empty ones are skipped.
        let got = shop(
            "shopee",
            "shopee-lazy.html",
            "https://shopee.com.br/search?keyword=carregador",
            "carregador",
        );
        assert_eq!(got.len(), 10, "{got:#?}");
        assert_eq!(got[0].title, "Carregador Exemplo 1 Super Rápido USB Tipo C");
        assert_eq!(got[0].price, Some(20.99));
        assert_eq!(got[0].sold, None);
        assert_eq!(
            got[9].url,
            "https://shopee.com.br/Carregador-Exemplo-10-i.100009.2000009"
        );
    }

    /// A saved page of Shopee, as the extension read it, with `request` as what replaying the
    /// page's own request gave.
    fn shopee_page(request: Option<Result<String, String>>) -> (Vec<Product>, crate::sites::Read) {
        let file = |name: &str| {
            std::fs::read_to_string(format!(
                "{}/tests/fixtures/{name}",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap()
        };
        let sites = Sites::built_in().unwrap();
        let site = sites.get(Kind::Shop, "shopee").unwrap();
        let mut page = Page::from_html(
            "https://shopee.com.br/search?keyword=mouse",
            file("shopee-lazy.html"),
        );
        page.request = request.map(|r| r.map(|_| file("shopee-search-items.json")));
        let mut read = site.read_page(&page, "mouse").unwrap();
        let items = std::mem::take(&mut read.items);
        let got = products(items, "shopee", site.style_for(read.requested)).0;
        (got, read)
    }

    #[test]
    fn shopee_reads_the_pages_own_request_not_its_cards() {
        // The saved page draws 10 cards; its request lists 5 items, one with no id (no link).
        let (got, read) = shopee_page(Some(Ok(String::new())));
        assert!(read.requested && read.problem.is_none());
        assert_eq!(got.len(), 4, "{got:#?}");
        let mouse = &got[0];
        assert_eq!(mouse.title, "Mouse Sem Fio Exemplo 2.4G Recarregável");
        assert_eq!(
            mouse.url,
            "https://shopee.com.br/product/100200300/4000500600"
        );
        assert_eq!(mouse.price, Some(29.9));
        assert_eq!(mouse.was_price, Some(59.9));
        assert_eq!(mouse.currency.as_deref(), Some("BRL"));
        assert_eq!(mouse.sold, Some(1200));
        assert_eq!(mouse.rating, Some(4.88));
        assert_eq!(mouse.seller.as_deref(), Some("Loja Exemplo"));
        // No ad flag is read: none was verified against the page's own labels (2026-12-10).
        assert!(got.iter().all(|p| !p.sponsored));
        // `7836000` is R$ 78,36; no discount, no price before it; "10250 vendidos".
        assert_eq!(got[1].price, Some(78.36));
        assert_eq!(got[1].was_price, None);
        assert_eq!(got[1].sold, Some(10_250));
        // A rating of 0 and a sale count of 0 are none, as on a card without them.
        assert_eq!((got[2].rating, got[2].sold), (None, Some(0)));
        // An item with no price is listed without one, and one with no link is no result.
        assert_eq!(
            (got[3].title.as_str(), got[3].price),
            ("Mouse Esgotado Exemplo", None)
        );
    }

    #[test]
    fn shopee_without_the_pages_request_reads_the_cards() {
        // A browser that answered no `data` at all: the cards, and no problem of the entry's own
        // to report (the call says the browser didn't return it).
        let (got, read) = shopee_page(None);
        assert_eq!(got.len(), 10, "{got:#?}");
        assert!(!read.requested && read.problem.is_none());
        // One that did, but found no such request or was refused.
        let (got, read) = shopee_page(Some(Err("the page made no request".into())));
        assert_eq!(got.len(), 10);
        assert!(!read.requested);
        assert!(
            read.problem
                .unwrap()
                .contains("could not be read (the page made no request)")
        );
    }

    #[test]
    fn shopee_with_an_unusable_answer_says_so() {
        let sites = Sites::built_in().unwrap();
        let site = sites.get(Kind::Shop, "shopee").unwrap();
        for body in [
            "<html>blocked</html>",
            r#"{"error": 90309999}"#,
            r#"{"items": {}}"#,
        ] {
            let mut page = Page::from_html(
                "https://shopee.com.br/search?keyword=mouse",
                "<html></html>",
            );
            page.request = Some(Ok(body.into()));
            let read = site.read_page(&page, "mouse").unwrap();
            assert!(read.items.is_empty() && !read.requested, "{body}");
            assert!(
                (read.problem.unwrap()).contains("no list of results at `/items`"),
                "{body}"
            );
        }
    }

    #[test]
    fn a_requests_numbers_are_json_numbers_whatever_the_entry_writes() {
        // A site that writes `1.099,00` on its pages: its JSON price `261.81` is 261,81, not 26181.
        let sites = Sites::parse(
            r#"{"entries": [{"id": "x", "name": "X", "kind": "shop", "currency": "BRL",
                "decimal": ",", "url": "https://x.test/?q={query}", "each": "li",
                "fields": {"title": "a", "url": "a"},
                "page_request": {"path": "/api/s", "each": "/items", "fields": {
                    "title": "/n", "url": "/u", "price": "/p", "sold": "/s",
                    "was_price": {"pointer": "/w", "divide": 100000}}}}]}"#,
        )
        .unwrap();
        let site = sites.get(Kind::Shop, "x").unwrap();
        let mut page = Page::from_html("https://x.test/?q=a", "<ul></ul>");
        page.request = Some(Ok(r#"{"items": [
            {"n": "A", "u": "/a", "p": 261.81, "s": 1500, "w": 33333},
            {"n": "B", "u": "/b", "p": 1099, "s": 2, "w": 7836000}]}"#
            .into()));
        let read = site.read_page(&page, "a").unwrap();
        assert!(read.requested);
        // `divide` rounds to cents: a sub-cent quotient doesn't print all its digits.
        assert_eq!(read.items[0]["was_price"], "0.33");
        assert_eq!(read.items[1]["was_price"], "78.36");
        let got = products(read.items, "x", site.style_for(read.requested)).0;
        assert_eq!((got[0].price, got[0].sold), (Some(261.81), Some(1500)));
        assert_eq!(got[1].price, Some(1099.0));
        // Read as HTML, the same entry writes `261,81`: the page style stays the entry's.
        assert_ne!(site.style().decimal, site.style_for(true).decimal);
    }

    #[test]
    fn booking() {
        // Hand-written from the markup Booking.com documents, not saved from the site.
        let (items, _) = read(
            Kind::Site,
            "booking",
            "booking.html",
            "https://www.booking.com/searchresults.pt-br.html?ss=Hotel+Exemplo",
            "Hotel Exemplo",
        );
        let (hits, _) = hits(items);
        assert_eq!(hits.len(), 4, "{hits:#?}");
        assert_eq!(hits[0].title, "Exemplo Flat Vila Premium");
        // No session id, tracking label or dates: the property's own page.
        assert_eq!(
            hits[0].url,
            "https://www.booking.com/hotel/br/exemplo-flat-vila.pt-br.html"
        );
        assert_eq!(hits[0].snippet.as_deref(), Some("Vila Exemplo, São Paulo"));
        assert_eq!(hits[0].fields["rating"], "8,6");
        // A relative link is made absolute.
        assert_eq!(
            hits[1].url,
            "https://www.booking.com/hotel/br/exemplo-hotel-centro.pt-br.html"
        );
        // A card without a score has no rating.
        assert!(!hits[2].fields.contains_key("rating"), "{hits:#?}");
        // A score of 10 is not "1.2" from the 1.204 reviews beside it.
        assert_eq!(hits[3].fields["rating"], "10");
    }

    #[test]
    fn comparemania_lists_its_stores() {
        let sites = Sites::built_in().unwrap();
        let index = sites
            .get(Kind::Cashback, "comparemania")
            .unwrap()
            .index
            .as_ref()
            .unwrap();
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/comparemania-index.html",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let page = Page::from_html("https://www.comparemania.com.br/cashback", html);
        let (list, total) = hits(index.read(&page));
        // The cashback table and the points table list the same stores: each once.
        assert_eq!(total, list.len());
        let booking = list.iter().find(|s| s.title == "Booking").unwrap();
        assert_eq!(
            booking.url,
            "https://www.comparemania.com.br/cashback-booking"
        );
        let hotels = crate::sites::named(&list, "Hoteis.com").unwrap();
        assert_eq!(
            hotels.url,
            "https://www.comparemania.com.br/cashback-hoteiscom"
        );
        // "Booking.com" is "Booking" there; "Hoteis" is not "Hoteis.com".
        assert_eq!(crate::sites::named(&list, "Booking.com"), Some(booking));
        assert_eq!(crate::sites::named(&list, "Hoteis"), None);
        assert_eq!(crate::sites::closest(&list, "Hoteis", 3), ["Hoteis.com"]);
        assert_eq!(
            crate::sites::closest(&list, "Magazine Luisa", 3),
            ["Magazine Luiza"]
        );
        assert!(crate::sites::closest(&list, "Zzzzzz", 3).is_empty());
    }

    #[test]
    fn comparemania_empty_page_has_no_offers() {
        let (items, _) = read(
            Kind::Cashback,
            "comparemania",
            "comparemania-empty.html",
            "https://www.comparemania.com.br/cashback-booking-com",
            "Booking.com",
        );
        assert!(offers(items).is_empty());
    }

    #[test]
    fn google_hotels() {
        let url = "https://www.google.com/travel/search?q=hot%C3%A9is+em+Belo+Horizonte";
        let (items, _) = read(Kind::Stay, "google_hotels", "google-hotels.html", url, "x");
        let sites = Sites::built_in().unwrap();
        let how = sites.get(Kind::Stay, "google_hotels").unwrap().style();
        let (got, total) = stays(items, "google_hotels", how);
        let titles: Vec<_> = got.iter().map(|s| s.title.as_str()).collect();
        // Three ads first, two of them for places the page lists too: those places, where the
        // page lists them.
        assert_eq!(
            titles,
            [
                "Hotel Vivenzo",
                "Ibis Budget Savassi",
                "Mercure Belo Horizonte Lourdes Hotel",
                "Hilton Garden Inn Belo Horizonte",
                "Hotel Angely",
            ],
            "{got:#?}"
        );
        assert_eq!(total, 5);
        let hilton = &got[3];
        assert!(!hilton.sponsored);
        assert_eq!((hilton.price, hilton.total), (Some(396.0), Some(1187.0)));
        assert_eq!(hilton.currency.as_deref(), Some("BRL"));
        assert_eq!(hilton.nights, Some(3));
        assert_eq!((hilton.rating, hilton.reviews), (Some(4.5), Some(4252)));
        assert_eq!(hilton.stars, Some(3));
        assert_eq!(hilton.provider, None);
        // Google's page of the place for the trip, without its click tracking.
        assert!(
            hilton
                .url
                .starts_with("https://www.google.com/travel/search?q=")
                && hilton.url.contains("&ts=")
                && !hilton.url.contains("ved="),
            "{}",
            hilton.url
        );
        // An ad alone: who sells, no price, and Google's page of the place, not the ad click.
        let ad = &got[0];
        assert!(ad.sponsored);
        assert_eq!(ad.provider.as_deref(), Some("Booking.com"));
        assert_eq!((ad.price, ad.total), (None, None));
        assert_eq!((ad.rating, ad.reviews), (Some(4.4), Some(2833)));
        assert_eq!(
            ad.url,
            "https://www.google.com/travel/hotels/entity/CgoI7-DRm-Wlo-wNEAE?hl=pt-BR&gl=br&curr=BRL"
        );
        assert_eq!(got[4].price, Some(115.0));
    }

    #[test]
    fn google_hotels_says_what_its_date_box_priced() {
        let url = "https://www.google.com/travel/search?q=hot%C3%A9is+em+Belo+Horizonte";
        let (_, about) = read(Kind::Stay, "google_hotels", "google-hotels.html", url, "x");
        let about: Vec<_> = about
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            about,
            [
                ("adults", "2"),
                ("checkin", "2026-12-30"),
                ("checkout", "2027-01-02")
            ]
        );
        // A page of 1 adult, 2 nights: three places.
        let (items, about) = read(
            Kind::Stay,
            "google_hotels",
            "google-hotels-trip.html",
            url,
            "x",
        );
        let about: Vec<_> = about
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            about,
            [
                ("adults", "1"),
                ("checkin", "2026-12-14"),
                ("checkout", "2026-12-16")
            ]
        );
        let sites = Sites::built_in().unwrap();
        let how = sites.get(Kind::Stay, "google_hotels").unwrap().style();
        let (got, total) = stays(items, "google_hotels", how);
        assert_eq!(total, 3);
        let got: Vec<_> = got
            .iter()
            .map(|s| (s.title.as_str(), s.price, s.nights))
            .collect();
        assert_eq!(
            got,
            [
                ("Gran Chevalier Hotel", Some(330.0), Some(2)),
                ("Hotel Garden", Some(326.0), Some(2)),
                ("ibis budget São Paulo Jardins", Some(272.0), Some(2)),
            ]
        );
    }

    #[test]
    fn google_hotels_place_page_gives_its_address_and_offers_once_each() {
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/google-hotels-place.html",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let sites = Sites::built_in().unwrap();
        let site = sites.get(Kind::Stay, "google_hotels").unwrap();
        let page = Page::from_html("https://www.google.com/travel/hotels/entity/x", html);
        let (rows, about) = site.place(&page).unwrap();
        // The featured Booking.com row and the six of the list; the rooms under the first are
        // no rows of their own.
        assert_eq!(rows.len(), 7);
        let got = place(rows, about, site.style());
        assert_eq!(
            got.address.as_deref(),
            Some("R. Joaquim Floriano, 261 - Itaim Bibi, São Paulo - SP, 04534-010")
        );
        assert_eq!(got.neighborhood.as_deref(), Some("Itaim Bibi"));
        let offers: Vec<_> = (got.offers.iter())
            .map(|o| (o.provider.as_str(), o.price, o.guests))
            .collect();
        assert_eq!(
            offers,
            [
                ("Gran Chevalier Hotel", 330.0, Some(1)),
                ("Trip.com", 333.0, Some(1)),
                ("trivago.com.br", 333.0, Some(1)),
                // Its page says 2 guests, where the 1 adult asked.
                ("Decolar", 369.0, Some(2)),
                ("Booking.com", 370.0, Some(1)),
                ("Agoda", 370.0, Some(1)),
            ]
        );
        // The hotel's own offer is free of nothing; Booking.com's featured offer is, as its page
        // words it, and a room under it that is dearer doesn't change that.
        assert_eq!(got.offers[0].cancellation, None);
        assert_eq!(
            got.offers[4].cancellation.as_deref(),
            Some("Cancelamento gratuito até 11 de dez.")
        );
        // A page that lists none, such as one whose offers had not loaded: nothing, said as such.
        let empty = Page::from_html("https://www.google.com/x", "<h2>Todas as opções</h2>");
        let (rows, about) = site.place(&empty).unwrap();
        assert_eq!(place(rows, about, site.style()), Place::default());
        // Two rows with a struck-through price: the price asked is read, and a row that asks
        // none ("Ver preço") is no offer.
        let struck = Page::from_html(
            "https://www.google.com/travel/hotels/entity/x",
            include_str!("../tests/fixtures/google-hotels-discount.html"),
        );
        let (rows, about) = site.place(&struck).unwrap();
        assert_eq!(rows.len(), 2);
        let offers = place(rows, about, site.style()).offers;
        let offers: Vec<_> = (offers.iter())
            .map(|o| (o.provider.as_str(), o.price))
            .collect();
        assert_eq!(offers, [("Cambria Hotel Orlando Universal Blvd", 483.0)]);
    }

    #[test]
    fn mercadolivre_ads_go_to_their_listing_however_they_name_it() {
        let card = |id: &str, url: &str, params: &str| {
            format!(
                r#"{{"polycard": {{"metadata": {{"id": "{id}", "url": "{url}", "url_params": "{params}"}}, "components": [{{"type": "title", "title": {{"text": "Card {id}"}}}}]}}}}"#
            )
        };
        let ad = "click1.mercadolivre.com.br/count";
        let cards = [
            card("MLB1", ad, "?a=1&pdp_filters=item_id%3AMLB1"),
            card("MLB2", ad, "?a=2&pdp_filters=item_id:MLB2"),
            card("MLB3", ad, "?a=3"),
            card("MLB4", ad, "?a=4&pdp_filters=category:MLB5672,item_id:MLB4"),
            card(
                "MLB5",
                "www.mercadolivre.com.br/x/up/MLBU5",
                "?attributes=COLOR",
            ),
        ];
        let data = format!(
            r#"{{"optimizedResponse": {{"results": [{}]}}}}"#,
            cards.join(",")
        );
        let html = format!(
            "<script>_n.ctx.s[\"nr\"].q({})</script>",
            serde_json::to_string(&format!("0:{data}")).unwrap()
        );
        let sites = Sites::built_in().unwrap();
        let ml = sites.get(Kind::Shop, "mercadolivre").unwrap();
        let page = Page::from_html("https://lista.mercadolivre.com.br/x", &html);
        let (got, _) = products(ml.read(&page, "x").unwrap().0, "mercadolivre", ml.style());
        let urls: Vec<&str> = got.iter().map(|p| p.url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://produto.mercadolivre.com.br/MLB-1",
                "https://produto.mercadolivre.com.br/MLB-2",
                // No listing named: the click counter, with the query that tells the ad apart.
                "https://click1.mercadolivre.com.br/count?a=3",
                "https://produto.mercadolivre.com.br/MLB-4",
                // Not an ad: its own address, without the query.
                "https://www.mercadolivre.com.br/x/up/MLBU5",
            ]
        );
    }

    #[test]
    fn mercadolivre_marks_what_it_shows_for_no_match_as_related() {
        // Its results state with `titles`, on a page of `pages` pages: 0 when nothing, or little,
        // matches the query.
        let search = |pages: u32, query: &str, titles: &[&str]| {
            let cards: Vec<String> = (titles.iter().enumerate())
                .map(|(i, t)| {
                    format!(
                        r#"{{"polycard": {{"metadata": {{"id": "MLB{i}", "url": "www.mercadolivre.com.br/x/up/MLBU{i}"}}, "components": [{{"type": "title", "title": {{"text": "{t}"}}}}]}}}}"#
                    )
                })
                .collect();
            let data = format!(
                r#"{{"optimizedResponse": {{"results": [{}], "pagination": {{"page_count": {pages}, "first_page": {}, "selected_page": {}}}}}}}"#,
                cards.join(","),
                pages.min(1),
                pages.min(1)
            );
            let html = format!(
                "<script>_n.ctx.s[\"nr\"].q({})</script>",
                serde_json::to_string(&format!("0:{data}")).unwrap()
            );
            let sites = Sites::built_in().unwrap();
            let ml = sites.get(Kind::Shop, "mercadolivre").unwrap();
            let page = Page::from_html("https://lista.mercadolivre.com.br/x", &html);
            let got = products(ml.read(&page, query).unwrap().0, "mercadolivre", ml.style()).0;
            got.iter().map(|p| p.related).collect::<Vec<_>>()
        };
        // Nothing matches: every product is another.
        assert_eq!(search(0, "qwxz 9183", &["Bastidor de bordado"]), [true]);
        // One matches, among others: its title holds every word of the query, in any case,
        // with or without accents.
        let few = [
            "Bastidor de bordado",
            "Matriz AB1234 para bordado",
            "Linha de bordar",
        ];
        assert_eq!(search(0, "ab1234", &few), [true, false, true]);
        assert_eq!(
            search(
                0,
                "matriz sinalizacao",
                &["Matriz Sinalização", "Matriz de bordar"]
            ),
            [false, true]
        );
        // A word inside a longer one is not that word.
        assert_eq!(search(0, "ab1234", &["Matriz AB12345"]), [true]);
        // A query of no words matches no title.
        assert_eq!(search(0, "???", &["Matriz AB1234"]), [true]);
        // A page of results, however few, is all matches.
        assert_eq!(search(1, "ab1234", &["Bastidor de bordado"]), [false]);
        assert_eq!(search(4, "ab1234", &["Bastidor de bordado"]), [false]);
        // A page that says nothing of its pages is a match.
        let plain = shop(
            "mercadolivre",
            "mercadolivre.html",
            "https://lista.mercadolivre.com.br/dps-175v-sinalizacao-remota",
            "dps 175v sinalizacao remota",
        );
        assert!(plain.iter().all(|p| !p.related));
    }

    #[test]
    fn mercadolivre_sign_in_wall_has_no_results_data() {
        let url = "https://www.mercadolivre.com.br/gz/account-verification?go=x";
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/mercadolivre-signin.html",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let sites = Sites::built_in().unwrap();
        let site = sites.get(Kind::Shop, "mercadolivre").unwrap();
        // Not an empty result: the page lacks the data results come from (its marks say why).
        let read = site.read(&Page::from_html(url, html), "x");
        assert_eq!(read.err(), Some(crate::embedded::Unread::Missing));
    }

    #[test]
    fn amazon() {
        let url = "https://www.amazon.com.br/s?k=ssd+nvme+1tb";
        let got = shop("amazon", "amazon.html", url, "ssd nvme 1tb");
        assert!(got.len() >= 10, "{got:#?}");
        let p = &got[0];
        assert!(p.title.starts_with("ADATA Legend 710"), "{}", p.title);
        assert_eq!(p.url, "https://www.amazon.com.br/dp/B09YRY5MDC");
        // "à vista no Pix", with the card price (12 installments) struck through: no sale.
        assert_eq!((p.price, p.card_price), (Some(1347.5), Some(1418.42)));
        assert_eq!(p.was_price, None);
        let pix = got.iter().filter(|p| p.card_price.is_some()).count();
        let was = got.iter().filter(|p| p.was_price.is_some()).count();
        // One has the list price struck: its installments add up to 1.249,80, not 1.399,99.
        assert_eq!((pix, was), (11, 1), "{got:#?}");
        let list = got.iter().find(|p| p.was_price.is_some()).unwrap();
        assert_eq!(
            (list.price, list.card_price, list.was_price),
            (Some(1187.4), Some(1249.8), Some(1399.99))
        );
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.rating, Some(4.7));
        // As an MCP client gets it: rmcp serializes through `serde_json::to_value`.
        assert_eq!(
            serde_json::to_value(p).unwrap()["rating"].to_string(),
            "4.7"
        );
        assert!(p.sponsored);
        let shipping = p.shipping.as_deref().unwrap();
        assert!(shipping.starts_with("Entrega GRÁTIS"), "{shipping}");
        assert!(!shipping.contains("Chega"), "{shipping}");
        let patriot = got
            .iter()
            .find(|p| p.title.contains("PATRIOT P300"))
            .unwrap();
        assert_eq!(patriot.reviews, Some(5_546));
        assert_eq!(patriot.sold, Some(50));
        assert!(got.iter().all(|p| p.price.is_none_or(|v| v > 1.0)));
    }

    /// A price struck through above what the interest-free installments add up to is the list
    /// price: the card pays the installments' total.
    #[test]
    fn amazon_struck_list_price() {
        let url = "https://www.amazon.com.br/s?k=kingston+nv3+500gb";
        let got = shop(
            "amazon",
            "amazon-list-price.html",
            url,
            "kingston nv3 500gb",
        );
        let prices: Vec<_> = got
            .iter()
            .map(|p| (p.price, p.card_price, p.was_price))
            .collect();
        assert_eq!(
            prices,
            [
                (Some(692.55), Some(729.0), Some(1659.34)),
                // 12 × 90,98 is 1.091,76, over the card's 1.090,99: no list price.
                (Some(1036.44), Some(1090.99), None),
            ],
            "{got:#?}"
        );
        // Installments that fall a little short of the card price leave it, too.
        let item = Item::from_iter(
            [
                ("title", "T"),
                ("url", "https://s.example/p"),
                ("price", "R$ 1.584,64"),
                ("card_price", "R$ 1.668,04"),
                ("was_price", "R$ 1.668,04"),
                ("interest_free", "10x de R$ 166,75"),
            ]
            .map(|(k, v)| (k.into(), v.into())),
        );
        let p = &products(vec![item], "amazon", Default::default()).0[0];
        assert_eq!((p.card_price, p.was_price), (Some(1668.04), None));
    }

    #[test]
    fn aliexpress() {
        let url = "https://www.aliexpress.com/w/wholesale-ssd-nvme-1tb.html";
        let got = shop("aliexpress", "aliexpress.html", url, "ssd nvme 1tb");
        assert!(got.len() >= 12, "{got:#?}");
        let p = &got[0];
        assert!(p.title.starts_with("SSD CUSU M2 1TB"), "{}", p.title);
        assert_eq!(
            p.url,
            "https://pt.aliexpress.com/item/1005008518479099.html"
        );
        assert_eq!(p.price, Some(200.8));
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.sold, Some(40_000));
        assert_eq!(p.rating, Some(4.8));
        assert_eq!(p.shipping.as_deref(), Some("Frete grátis"));
        let kingston = got
            .iter()
            .find(|p| p.title.contains("Kingston NV3"))
            .unwrap();
        assert_eq!(kingston.price, Some(1274.15));
        // A bundle deal's card links to the deal: the item it shows instead.
        assert!(
            got.iter().all(|p| !p.url.contains("BundleDeals")),
            "{got:#?}"
        );
        let bundle = "https://www.aliexpress.com/item/1005007129568085.html";
        assert!(got.iter().any(|p| p.url == bundle), "{got:#?}");
    }

    #[test]
    fn google_shopping() {
        let url = "https://www.google.com/search?q=air+fryer+mondial&udm=28";
        let got = shop(
            "google_shopping",
            "google-shopping.html",
            url,
            "air fryer mondial",
        );
        assert!(got.len() >= 10, "{got:#?}");
        let p = &got[0];
        assert_eq!(
            p.title,
            "Fritadeira Sem Óleo Air Fryer 5L Mondial AFN-50-BI"
        );
        assert_eq!(p.price, Some(273.6));
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.seller.as_deref(), Some("Amazon.com.br - Seller"));
        assert_eq!(p.rating, Some(4.8));
        assert_eq!(p.reviews, Some(5_900));
        assert_eq!(p.installments.as_deref(), Some("6 parcelas de R$ 48"));
        assert!(
            p.url.contains("catalogid:14926386233316141604"),
            "{}",
            p.url
        );
        assert!(got.iter().all(|p| p.price.is_some()), "{got:#?}");
        // Their labels name a capacity, "3,6L" and "3,5L", before the price.
        let price = |title: &str| -> Vec<f64> {
            (got.iter())
                .filter(|p| p.title == title)
                .filter_map(|p| p.price)
                .collect()
        };
        assert!(
            price("Fritadeira Air Fryer Mondial 3,6L").contains(&206.99),
            "{got:#?}"
        );
        assert_eq!(
            price("Fritadeira Elétrica Air Fryer Mondial 3,5L"),
            [202.39]
        );
        assert!(got.iter().all(|p| p.price > Some(100.0)), "{got:#?}");
    }

    #[test]
    fn the_best_offers_stay_when_a_page_lists_too_many() {
        let items = (1..=150)
            .map(|i| {
                [
                    ("program", format!("P{i}")),
                    ("rate", format!("{i}% de Cashback")),
                ]
                .map(|(k, v)| (k.to_owned(), v))
                .into()
            })
            .collect();
        let got = offers(items);
        assert_eq!(got.len(), ITEMS_MAX);
        assert_eq!(got[0].value, Some(150.0));
    }

    #[test]
    fn booking_stays() {
        let url = "https://www.booking.com/searchresults.pt-br.html?ss=Belo+Horizonte";
        let (items, about) = read(Kind::Stay, "booking_stays", "booking-stays.html", url, "x");
        assert_eq!(about["adults"], "2");
        let sites = Sites::built_in().unwrap();
        let site = sites.get(Kind::Stay, "booking_stays").unwrap();
        let (got, total) = stays(items, "booking_stays", site.style());
        assert_eq!((got.len(), total), (3, 3));
        // The card's price is the two nights', and its taxes are beside it.
        let one = &got[0];
        assert_eq!(one.total, Some(576.0));
        assert_eq!(one.taxes, Some(58.0));
        assert_eq!(one.price, Some(288.0));
        assert_eq!(one.nights, Some(2));
        assert_eq!(one.provider.as_deref(), Some("Booking.com"));
        assert_eq!(
            got.iter().map(|s| s.sponsored).collect::<Vec<_>>(),
            [true, false, false]
        );
        assert_eq!(
            (one.stars, one.rating, one.reviews),
            (Some(3), Some(4.1), Some(2204))
        );
        assert_eq!(
            one.url,
            "https://www.booking.com/hotel/br/p1.pt-br.html?checkin=2027-03-12&checkout=2027-03-14&group_adults=2&no_rooms=1"
        );
        let two = &got[1];
        assert_eq!(
            (two.total, two.taxes, two.price),
            (Some(1255.0), None, Some(627.5))
        );
        // A rental's quality squares are no star class.
        assert_eq!((two.stars, two.rating), (None, Some(5.0)));
        // Two weeks, and taxes worded otherwise.
        let three = &got[2];
        assert_eq!(
            (three.total, three.taxes, three.nights, three.price),
            (Some(658.0), Some(58.0), Some(14), Some(47.0))
        );
    }

    #[test]
    fn comparemania() {
        let url = "https://www.comparemania.com.br/cashback-mercado-livre";
        let (items, page) = read(
            Kind::Cashback,
            "comparemania",
            "comparemania.html",
            url,
            "x",
        );
        assert_eq!(page["store"], "Mercado Livre");
        let rows: Vec<_> = offers(items)
            .into_iter()
            .map(|o| (o.program, o.kind, o.rate, o.value))
            .collect();
        let row = |p: &str, k: &str, r: &str, v| (p.into(), k.into(), r.into(), Some(v));
        assert_eq!(
            rows,
            [
                row("Dotz", "cashback", "2% de Cashback", 2.0),
                row("Cuponomia", "cashback", "1,5% de cashback", 1.5),
                row("Livelo", "points", "0,50 pt(s)", 0.5),
            ]
        );
    }

    #[test]
    fn schema_org_products_need_no_rules() {
        let sites = Sites::parse(
            r#"{"entries": [{"id": "s", "name": "S", "kind": "shop",
                 "url": "https://s.example/?q={query}", "each": {"schema": "Product"}}]}"#,
        )
        .unwrap();
        let html = r#"<script type="application/ld+json">{"@type": "Product", "name": "Kettle",
            "url": "/p/kettle", "offers": {"@type": "Offer", "price": "99.90", "priceCurrency": "BRL"},
            "aggregateRating": {"ratingValue": 4.5, "reviewCount": 120}}</script>"#;
        let page = Page::from_html("https://s.example/?q=kettle", html);
        let (items, _) = sites
            .get(Kind::Shop, "s")
            .unwrap()
            .read(&page, "kettle")
            .unwrap();
        let p = &products(items, "s", Default::default()).0[0];
        assert_eq!(p.title, "Kettle");
        assert_eq!(p.url, "https://s.example/p/kettle");
        assert_eq!(p.price, Some(99.9));
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.rating, Some(4.5));
        assert_eq!(p.reviews, Some(120));
        assert_eq!(p.availability, None);
        // An unavailable listing's offer: price 0, which means none.
        let gone = r#"<script type="application/ld+json">{"@type": "Product", "name": "Kettle",
            "url": "/p/kettle", "offers": {"@type": "Offer", "price": 0, "priceCurrency": "BRL",
            "availability": "https://schema.org/OutOfStock"}}</script>"#;
        let page = Page::from_html("https://s.example/?q=kettle", gone);
        let (items, _) = sites
            .get(Kind::Shop, "s")
            .unwrap()
            .read(&page, "kettle")
            .unwrap();
        let p = &products(items, "s", Default::default()).0[0];
        assert_eq!(p.price, None);
        assert_eq!(p.availability.as_deref(), Some("OutOfStock"));
        // schema.org says why.
        assert_eq!(p.no_price, Some(NoPrice::OutOfStock));
    }

    #[test]
    fn a_listing_without_a_price_says_why() {
        let why = |extra: &[(&str, &str)]| {
            let item = Item::from_iter(
                [("title", "T"), ("url", "https://s.example/p")]
                    .iter()
                    .chain(extra)
                    .map(|(k, v)| ((*k).into(), (*v).into())),
            );
            let p = &products(vec![item], "s", Default::default()).0[0];
            (p.price, p.no_price)
        };
        // The store's site definition names its reason with a field that holds any text.
        let gone = [("unavailable", "Atualmente indisponível.")];
        assert_eq!(why(&gone), (None, Some(NoPrice::OutOfStock)));
        let elsewhere = [("unpriced", "Ver opções de compra")];
        assert_eq!(why(&elsewhere), (None, Some(NoPrice::PriceInCart)));
        // Nothing said: ssoxy read no price, which is not the same as the store showing none.
        assert_eq!(why(&[]), (None, Some(NoPrice::NotRead)));
        // A price of 0 is no price, whatever the listing says.
        assert_eq!(why(&[("price", "R$ 0,00")]).1, Some(NoPrice::NotRead));
        // With a price there is nothing to explain.
        assert_eq!(why(&[("price", "R$ 9,90"), ("unavailable", "x")]).1, None);
        let json = serde_json::to_value(
            &products(
                vec![Item::from_iter([
                    ("title".into(), "T".into()),
                    ("url".into(), "https://s.example/p".into()),
                ])],
                "s",
                Default::default(),
            )
            .0[0],
        )
        .unwrap();
        assert_eq!(json["no_price"], "not_read");
    }

    #[test]
    fn the_lower_of_two_prices_is_the_price() {
        let prices = |price: &str, list: &str, was: &str| {
            let item = Item::from_iter(
                [
                    ("title", "T"),
                    ("url", "https://s.example/p"),
                    ("price", price),
                    ("card_price", list),
                    ("was_price", was),
                ]
                .into_iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, v)| (k.into(), v.into())),
            );
            let p = &products(vec![item], "s", Default::default()).0[0];
            (p.price, p.card_price, p.was_price)
        };
        let (pix, card) = (Some(189.99), Some(241.05));
        assert_eq!(prices("R$ 189,99", "R$ 241,05", ""), (pix, card, None));
        // Read the other way round.
        assert_eq!(prices("R$ 241,05", "R$ 189,99", ""), (pix, card, None));
        assert_eq!(prices("", "R$ 241,05", ""), (Some(241.05), None, None));
        assert_eq!(
            prices("R$ 241,05", "R$ 241,05", ""),
            (Some(241.05), None, None)
        );
        // Struck through above the price by card, or at it: no discount but PIX's.
        let was = Some(299.0);
        assert_eq!(prices("R$ 189,99", "R$ 241,05", "R$ 299"), (pix, card, was));
        assert_eq!(
            prices("R$ 189,99", "R$ 241,05", "R$ 241,05"),
            (pix, card, None)
        );
        assert_eq!(
            prices("R$ 189,99", "", "R$ 241,05"),
            (pix, None, Some(241.05))
        );
    }

    /// A deal board's posts carry what a store's results don't: when, how voted and whether it
    /// ran out.
    #[test]
    fn pelando_deals() {
        let url = "https://www.pelando.com.br/busca/air%20fryer";
        let found = shop("pelando", "pelando.html", url, "air fryer");
        // The discussion post isn't one.
        assert_eq!(found.len(), 6, "{found:#?}");
        let (first, out) = (&found[0], &found[1]);
        assert_eq!(first.price, Some(199.9));
        assert_eq!(first.posted.as_deref(), Some("2026-12-20"));
        assert_eq!(
            (first.votes, first.availability.as_deref()),
            (Some(100), None)
        );
        assert_eq!(first.seller.as_deref(), Some("KaBuM!"));
        assert_eq!(out.availability.as_deref(), Some("expired"));
        assert_eq!((out.votes, out.price), (Some(70), Some(398.05)));
    }

    #[test]
    fn promobit_deals() {
        let url = "https://www.promobit.com.br/buscar/?q=notebook";
        let found = shop("promobit", "promobit.html", url, "notebook");
        // Three on and one expired; the featured offer is neither.
        assert_eq!(found.len(), 4, "{found:#?}");
        let (first, last) = (&found[0], &found[3]);
        assert_eq!((first.price, first.was_price), (Some(2799.0), Some(3299.0)));
        assert_eq!(
            (first.seller.as_deref(), first.votes),
            (Some("kabum.com.br"), Some(12))
        );
        assert_eq!((found[1].was_price, found[1].votes), (None, Some(-1)));
        assert_eq!(first.availability, None);
        assert_eq!(last.availability.as_deref(), Some("expired"));
        assert_eq!(last.posted.as_deref(), Some("Há 2 sem"));
    }

    /// A store's coupons can all link to the store's page: their ids tell them apart.
    #[test]
    fn coupons_of_one_page_are_each_kept() {
        let coupons = |id, fixture, url| hits(read(Kind::Site, id, fixture, url, "exemplo").0);
        let (found, total) = coupons(
            "promobit_store_coupons",
            "promobit-coupons.html",
            "https://www.promobit.com.br/cupons/loja/exemplo/",
        );
        assert_eq!((found.len(), total), (6, 6), "{found:#?}");
        assert_eq!(found[0].fields["code"], "EXEMPLO1");
        assert_eq!(found[0].fields["id"], "101");
        // Pelando's last two coupons link to one post.
        let (found, total) = coupons(
            "pelando_store_coupons",
            "pelando-coupons.html",
            "https://www.pelando.com.br/cupons-de-descontos/exemplo",
        );
        assert_eq!((found.len(), total), (7, 7), "{found:#?}");
        assert_eq!(found[5].url, found[6].url);
    }

    #[test]
    fn a_brief_deal_still_names_its_seller() {
        let deal = |by_seller| {
            let mut p = Product {
                seller: Some("Amazon".into()),
                brand: Some("Exemplo".into()),
                by_seller,
                ..Default::default()
            };
            p.brief();
            (p.seller, p.brand)
        };
        assert_eq!(deal(true), (Some("Amazon".into()), None));
        assert_eq!(deal(false), (None, None));
    }

    #[test]
    fn a_price_history_says_the_lowest_the_usual_and_the_latest() {
        let day = |d: u32, price| (format!("2026-12-{d:02}"), price);
        let mut days: Vec<_> = (1..=28).map(|d| day(d, 100.0)).collect();
        days[3].1 = 79.99;
        days[27].1 = 79.99;
        // The same day twice keeps its lowest; a row with no date or price is none.
        days.push(("2026-12-28T10:00:00Z".into(), 90.0));
        days.push(("soon".into(), 1.0));
        days.push(day(29, 0.0));
        let h = price_history(days, None).unwrap();
        assert_eq!(
            (h.from.as_str(), h.to.as_str(), h.days),
            ("2026-12-01", "2026-12-28", 28)
        );
        assert_eq!(
            (h.latest, h.lowest, h.highest, h.usual),
            (79.99, 79.99, 100.0, 100.0)
        );
        // The latest day it was that low.
        assert_eq!(h.lowest_on, "2026-12-28");
        // Four weeks, counted back from the last day.
        let lows: Vec<_> = h.lows.iter().map(|l| (l.date.as_str(), l.price)).collect();
        assert_eq!(lows.len(), 4, "{lows:?}");
        assert_eq!(lows[3], ("2026-12-28", 79.99));
        assert!(price_history(Vec::new(), None).is_none());
        // A date written another way is kept as `yyyy-mm-dd`.
        let h = price_history(vec![("20261202".into(), 5.0)], None).unwrap();
        assert_eq!(h.from, "2026-12-02");
    }
}
