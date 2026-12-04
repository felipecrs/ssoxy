//! AliExpress: `aliexpress.com/w/wholesale-<query>.html`. Its class names carry build hashes
//! (`new--titleText--3nYC...`), so cards are read by the stable part of each name and by what
//! the text looks like.
use super::{Product, Store, set_price};
use crate::browser::Load;
use crate::dom::{self, count, first_text, rating};
use crate::page::Page;
use dom_query::{Document, Selection};
use url::Url;

pub struct AliExpress;

impl Store for AliExpress {
    fn id(&self) -> &'static str {
        "aliexpress"
    }

    fn name(&self) -> &'static str {
        "AliExpress"
    }

    fn search_url(&self, query: &str) -> Url {
        let slug: String = query
            .split_whitespace()
            .map(|w| url::form_urlencoded::byte_serialize(w.as_bytes()).collect::<String>())
            .collect::<Vec<_>>()
            .join("-");
        Url::parse(&format!(
            "https://www.aliexpress.com/w/wholesale-{slug}.html"
        ))
        .expect("a valid URL")
    }

    /// Cards past the first screen load as the page scrolls.
    fn load(&self) -> Load {
        Load {
            ready: Some("a.search-card-item"),
            scroll: 3,
        }
    }

    fn parse(&self, page: &Page) -> Vec<Product> {
        let doc = Document::from(page.html.as_str());
        let mut out = Vec::new();
        for card in doc.select("a.search-card-item").nodes() {
            let Some(title) = first_text(card, "h3, [class*=titleText]") else {
                continue;
            };
            let Some(mut url) = card.attr("href").and_then(|h| page.url.join(&h).ok()) else {
                continue;
            };
            // The query only tracks the search.
            url.set_query(None);
            let leaves: Vec<String> = Selection::from(*card)
                .select("span, div")
                .nodes()
                .iter()
                .filter(|n| n.element_children().is_empty())
                .map(dom::text)
                .filter(|t| !t.is_empty())
                .collect();
            let mut p = Product {
                title,
                store: self.id().into(),
                url: url.into(),
                sold: first_text(card, "[class*=trade]").and_then(|t| count(&t)),
                rating: first_text(card, "[class*=starRating], [class*=evaluation]")
                    .and_then(|r| rating(&r)),
                shipping: leaves
                    .iter()
                    .find(|t| t.contains("Frete") || t.contains("shipping"))
                    .cloned(),
                installments: leaves
                    .iter()
                    .find(|t| t.contains("parcelas") || t.contains(" X R$"))
                    .cloned(),
                ..Product::default()
            };
            // The price is the first element whose whole text is an amount: its digits sit in
            // separate spans, so the leaves alone never hold it.
            let amounts: Vec<String> = Selection::from(*card)
                .select("div, span")
                .nodes()
                .iter()
                .map(dom::text)
                .filter(|t| is_amount(t))
                .collect();
            if let Some(now) = amounts.first() {
                set_price(&mut p, now);
            }
            p.original_price =
                first_text(card, "[class*=price--originalText], [style*=line-through]")
                    .and_then(|t| dom::money(&t).map(|m| m.0));
            out.push(p);
        }
        out
    }
}

/// Text that is an amount and nothing else, such as `R$1.274,15` or `US $12.34`.
fn is_amount(t: &str) -> bool {
    let rest = t
        .trim_start_matches("R$")
        .trim_start_matches("US $")
        .trim_start_matches('€')
        .trim();
    rest.len() < t.len()
        && !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == ',')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shop::fixture;

    #[test]
    fn reads_cards() {
        let page = fixture(
            "aliexpress.html",
            "https://www.aliexpress.com/w/wholesale-ssd-nvme-1tb.html",
        );
        let got = AliExpress.parse(&page);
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
    }

    #[test]
    fn builds_the_search_url() {
        assert_eq!(
            AliExpress.search_url("usb c cable").as_str(),
            "https://www.aliexpress.com/w/wholesale-usb-c-cable.html"
        );
    }
}
