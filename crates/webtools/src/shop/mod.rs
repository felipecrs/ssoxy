//! Product search across stores: each store's results page read into the same [`Product`] rows.
//! One file per store behind [`Store`]; adding a store is one file and one entry in [`STORES`].
mod aliexpress;
mod amazon;
mod google_shopping;
mod mercadolivre;

use crate::browser::Load;
use crate::page::Page;
use serde::Serialize;
use url::Url;

/// One product as a store's results page shows it.
#[derive(Clone, Debug, Default, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Product {
    pub title: String,
    /// The price now, in `currency`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price: Option<f64>,
    /// ISO 4217 code, such as BRL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// The price before a discount, when the store shows one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_price: Option<f64>,
    /// The store searched (`store` argument id), such as `mercadolivre`.
    pub store: String,
    /// Who sells it, when the store names a seller or, for Google Shopping, the merchant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seller: Option<String>,
    pub url: String,
    /// Out of 5.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rating: Option<f32>,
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
    /// A paid placement.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sponsored: bool,
}

pub trait Store: Sync {
    /// The id the `stores` argument takes.
    fn id(&self) -> &'static str;
    /// The name people know it by.
    fn name(&self) -> &'static str;
    fn search_url(&self, query: &str) -> Url;
    fn load(&self) -> Load;
    fn parse(&self, page: &Page) -> Vec<Product>;
}

pub const STORES: &[&dyn Store] = &[
    &mercadolivre::MercadoLivre,
    &amazon::AmazonBr,
    &aliexpress::AliExpress,
    &google_shopping::GoogleShopping,
];

pub fn store(id: &str) -> Option<&'static dyn Store> {
    STORES.iter().copied().find(|s| s.id() == id)
}

/// Sets the price and currency of `p` from money text such as `R$ 1.274,15`.
fn set_price(p: &mut Product, text: &str) {
    if let Some((v, c)) = crate::dom::money(text) {
        p.price = Some(v);
        p.currency = c.map(str::to_owned);
    }
}

#[cfg(test)]
fn fixture(name: &str, url: &str) -> Page {
    let html = std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    Page::from_html(url, html)
}
