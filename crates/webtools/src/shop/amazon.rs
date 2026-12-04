//! Amazon Brazil: `amazon.com.br/s`, one card per `s-search-result`.
use super::{Product, Store, set_price};
use crate::browser::Load;
use crate::dom::{self, count, first_attr, first_text, rating};
use crate::page::Page;
use dom_query::{Document, Selection};
use url::Url;

pub struct AmazonBr;

impl Store for AmazonBr {
    fn id(&self) -> &'static str {
        "amazon"
    }

    fn name(&self) -> &'static str {
        "Amazon.com.br"
    }

    fn search_url(&self, query: &str) -> Url {
        let mut u = Url::parse("https://www.amazon.com.br/s").expect("a valid URL");
        u.query_pairs_mut().append_pair("k", query);
        u
    }

    fn load(&self) -> Load {
        Load {
            ready: Some("[data-component-type=s-search-result]"),
            scroll: 0,
        }
    }

    fn parse(&self, page: &Page) -> Vec<Product> {
        let doc = Document::from(page.html.as_str());
        let mut out = Vec::new();
        for card in doc.select("[data-component-type=s-search-result]").nodes() {
            let asin = card.attr("data-asin").unwrap_or_default();
            let Some(title) = first_text(card, "h2") else {
                continue;
            };
            if asin.is_empty() {
                continue;
            }
            // Sponsored cards say so in the heading's label, and link through a click tracker:
            // the product page by its ASIN is the same page, without it.
            let label = first_attr(card, "h2", "aria-label").unwrap_or_default();
            let mut p = Product {
                title,
                store: self.id().into(),
                url: format!("https://www.amazon.com.br/dp/{asin}"),
                rating: first_text(card, ".a-icon-alt").and_then(|r| rating(&r)),
                reviews: Selection::from(*card)
                    .select("[aria-label]")
                    .nodes()
                    .iter()
                    .filter_map(|n| n.attr("aria-label"))
                    .find(|l| l.ends_with("classificações") || l.ends_with("ratings"))
                    .and_then(|l| count(&l)),
                sold: Selection::from(*card)
                    .select("span")
                    .nodes()
                    .iter()
                    .filter(|n| n.element_children().is_empty())
                    .map(dom::text)
                    .find(|t| t.contains("compras no mês") || t.contains("bought in past"))
                    .and_then(|t| count(&t)),
                // The delivery line, without the "arrives before Christmas" and stock notes.
                shipping: Selection::from(*card)
                    .select("[data-cy=delivery-recipe]")
                    .nodes()
                    .first()
                    .map(dom::words)
                    .map(|t| t.split(" Chega").next().unwrap_or_default().to_owned()),
                sponsored: label.starts_with("Anúncio patrocinado")
                    || label.starts_with("Sponsored")
                    || first_attr(card, "a[href*='/sspa/']", "href").is_some(),
                ..Product::default()
            };
            if let Some(now) = first_text(card, ".a-price:not(.a-text-price) .a-offscreen") {
                set_price(&mut p, &now);
            }
            // The struck-through list price; installments use `a-text-price` too, without a strike.
            p.original_price = first_text(card, ".a-price[data-a-strike=true] .a-offscreen")
                .and_then(|t| dom::money(&t).map(|m| m.0));
            out.push(p);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shop::fixture;

    #[test]
    fn reads_cards() {
        let page = fixture("amazon.html", "https://www.amazon.com.br/s?k=ssd+nvme+1tb");
        let got = AmazonBr.parse(&page);
        assert!(got.len() >= 10, "{got:#?}");
        let p = &got[0];
        assert!(p.title.starts_with("ADATA Legend 710"), "{}", p.title);
        assert_eq!(p.url, "https://www.amazon.com.br/dp/B09YRY5MDC");
        assert_eq!(p.price, Some(1347.5));
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.rating, Some(4.7));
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
}
