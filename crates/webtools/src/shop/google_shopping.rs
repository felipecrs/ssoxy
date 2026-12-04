//! Google Shopping: Google search's Shopping tab (`udm=28`), offers from many stores at once.
//! Class names are generated, so cards are read by their data attributes and accessible labels.
use super::{Product, Store, set_price};
use crate::browser::Load;
use crate::dom::{self, count, first_attr, first_text, rating};
use crate::page::Page;
use dom_query::{Document, Selection};
use url::Url;

pub struct GoogleShopping;

impl Store for GoogleShopping {
    fn id(&self) -> &'static str {
        "google_shopping"
    }

    fn name(&self) -> &'static str {
        "Google Shopping"
    }

    fn search_url(&self, query: &str) -> Url {
        let mut u = Url::parse("https://www.google.com/search").expect("a valid URL");
        u.query_pairs_mut()
            .append_pair("q", query)
            .append_pair("udm", "28");
        u
    }

    fn load(&self) -> Load {
        Load {
            ready: Some("[data-cid][data-oid]"),
            scroll: 1,
        }
    }

    fn parse(&self, page: &Page) -> Vec<Product> {
        let doc = Document::from(page.html.as_str());
        let mut out = Vec::new();
        let query = page
            .url
            .query_pairs()
            .find(|(k, _)| k == "q")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        for card in doc.select("[data-cid][data-oid]").nodes() {
            let Some(title) = first_attr(card, "[role=img][title]", "title")
                .or_else(|| first_text(card, "[aria-labelledby] ~ div, h3"))
            else {
                continue;
            };
            let attr = |n: &str| card.attr(n).unwrap_or_default().to_string();
            // Cards open Google's product panel and carry no link of their own; this URL opens
            // the same product with every store's offer.
            let mut url = Url::parse("https://www.google.com/search").expect("a valid URL");
            url.query_pairs_mut()
                .append_pair("q", &query)
                .append_pair("udm", "28")
                .append_pair(
                    "prds",
                    &format!(
                        "catalogid:{},gpcid:{},headlineOfferDocid:{},productDocid:{}",
                        attr("data-cid"),
                        attr("data-gid"),
                        attr("data-oid"),
                        attr("data-pid")
                    ),
                );
            let labels: Vec<String> = Selection::from(*card)
                .select("[aria-label]")
                .nodes()
                .iter()
                .filter_map(|n| n.attr("aria-label").map(|l| dom::squash(&l)))
                .collect();
            let mut p = Product {
                title,
                store: self.id().into(),
                url: url.into(),
                // The merchant's name, with "e mais" (and others) when several sell it.
                seller: first_text(card, "[class] > span > span + span, .WJMUdc"),
                rating: labels
                    .iter()
                    .find(|l| l.starts_with("Avaliado com") || l.starts_with("Rated"))
                    .and_then(|l| rating(l)),
                reviews: labels
                    .iter()
                    .find(|l| l.starts_with("Avaliado com") || l.starts_with("Rated"))
                    .and_then(|l| l.split(". ").nth(1).and_then(count)),
                installments: labels
                    .iter()
                    .find(|l| l.contains("parcelas de"))
                    .map(|l| l.trim_end_matches(['.', ' ']).to_owned()),
                ..Product::default()
            };
            // The price group's label reads "R$ 273,60 agora. 6 parcelas de R$ 48."; a sale adds
            // "Antes: R$ 299,90" after the price.
            if let Some(price) = labels
                .iter()
                .find(|l| l.contains("R$") || l.contains('$'))
                .map(|l| l.split(". ").next().unwrap_or_default().to_owned())
            {
                set_price(&mut p, &price);
            }
            p.original_price = labels
                .iter()
                .find_map(|l| l.split("Antes: ").nth(1))
                .and_then(|t| dom::money(t).map(|m| m.0));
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
        let page = fixture(
            "google-shopping.html",
            "https://www.google.com/search?q=air+fryer+mondial&udm=28",
        );
        let got = GoogleShopping.parse(&page);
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
        assert!(
            p.url.contains("catalogid%3A14926386233316141604"),
            "{}",
            p.url
        );
        assert!(got.iter().all(|p| p.price.is_some()), "{got:#?}");
    }
}
