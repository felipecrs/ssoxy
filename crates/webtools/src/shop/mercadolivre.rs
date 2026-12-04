//! Mercado Livre (Brazil): `lista.mercadolivre.com.br`, cards from its "poly" components.
use super::{Product, Store, set_price};
use crate::browser::Load;
use crate::dom::{self, count, first_attr, first_text, rating};
use crate::page::Page;
use dom_query::Document;
use url::Url;

pub struct MercadoLivre;

impl Store for MercadoLivre {
    fn id(&self) -> &'static str {
        "mercadolivre"
    }

    fn name(&self) -> &'static str {
        "Mercado Livre"
    }

    /// The query goes in the path, words joined by dashes, as the site's own search box sends it.
    fn search_url(&self, query: &str) -> Url {
        let slug: String = query
            .split_whitespace()
            .map(|w| {
                url::form_urlencoded::byte_serialize(w.to_lowercase().as_bytes())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("-");
        Url::parse(&format!("https://lista.mercadolivre.com.br/{slug}")).expect("a valid URL")
    }

    fn load(&self) -> Load {
        Load {
            ready: Some(".poly-card, .ui-search-result, .ui-search-rescue"),
            scroll: 1,
        }
    }

    fn parse(&self, page: &Page) -> Vec<Product> {
        let doc = Document::from(page.html.as_str());
        let mut out = Vec::new();
        for card in doc.select(".poly-card, .ui-search-result__wrapper").nodes() {
            let Some(title) = first_text(card, ".poly-component__title, .ui-search-item__title")
            else {
                continue;
            };
            let Some(href) = first_attr(
                card,
                "a.poly-component__title, a.ui-search-link, h3 a",
                "href",
            ) else {
                continue;
            };
            let mut url = page.url.join(&href).ok();
            // The fragment only tracks the click.
            if let Some(u) = url.as_mut() {
                u.set_fragment(None);
            }
            let mut p = Product {
                title,
                store: self.id().into(),
                url: url.map(String::from).unwrap_or(href),
                seller: first_text(card, ".poly-component__seller")
                    .map(|s| s.trim_start_matches("Por ").trim().to_owned()),
                rating: first_text(card, ".poly-reviews__rating").and_then(|r| rating(&r)),
                reviews: first_text(card, ".poly-reviews__total").and_then(|r| count(&r)),
                shipping: first_text(card, ".poly-component__shipping"),
                installments: first_text(card, ".poly-price__installments"),
                sponsored: first_text(card, ".poly-component__ads-promotions")
                    .is_some_and(|t| t.contains("Patrocinado")),
                ..Product::default()
            };
            if let Some(now) = first_attr(
                card,
                ".poly-price__current .andes-money-amount",
                "aria-label",
            )
            .or_else(|| money_text(card, ".poly-price__current"))
            {
                set_price(&mut p, &format!("R$ {}", reais(&now)));
            }
            p.original_price = first_attr(card, ".andes-money-amount--previous", "aria-label")
                .and_then(|t| dom::money(&format!("R$ {}", reais(&t))).map(|m| m.0));
            out.push(p);
        }
        out
    }
}

/// The amount in `aria-label`s such as "419 reais com 90 centavos", written as "419,90".
fn reais(label: &str) -> String {
    let nums: Vec<String> = label
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    match nums.as_slice() {
        [whole, cents, ..] if label.contains("centavo") => format!("{whole},{cents:0>2}"),
        [whole, ..] => whole.clone(),
        [] => String::new(),
    }
}

/// The fraction and cents of the first money amount under `sel`, as "419,90".
fn money_text(card: &dom_query::NodeRef, sel: &str) -> Option<String> {
    let whole = first_text(card, &format!("{sel} .andes-money-amount__fraction"))?;
    Some(
        match first_text(card, &format!("{sel} .andes-money-amount__cents")) {
            Some(c) => format!("{whole} reais com {c} centavos"),
            None => whole,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shop::fixture;

    #[test]
    fn reads_cards() {
        let page = fixture(
            "mercadolivre.html",
            "https://lista.mercadolivre.com.br/ssd-nvme-1tb",
        );
        let got = MercadoLivre.parse(&page);
        assert_eq!(got.len(), 2);
        let p = &got[0];
        assert_eq!(p.title, "SSD Kingston NV3 1TB M.2 NVMe");
        assert_eq!(p.price, Some(419.9));
        assert_eq!(p.currency.as_deref(), Some("BRL"));
        assert_eq!(p.original_price, Some(529.0));
        assert_eq!(p.seller.as_deref(), Some("Kingston"));
        assert_eq!(p.rating, Some(4.9));
        assert_eq!(p.reviews, Some(12_345));
        assert_eq!(p.shipping.as_deref(), Some("Frete grátis"));
        assert_eq!(
            p.url,
            "https://www.mercadolivre.com.br/ssd-kingston-nv3-1tb-m2-nvme/p/MLB29000001"
        );
        assert!(!p.sponsored);
        assert_eq!(got[1].price, Some(1249.0));
        assert!(got[1].sponsored);
    }

    #[test]
    fn the_sign_in_wall_has_no_products() {
        let page = fixture(
            "mercadolivre-signin.html",
            "https://www.mercadolivre.com.br/gz/account-verification?go=x",
        );
        assert!(MercadoLivre.parse(&page).is_empty());
    }

    #[test]
    fn builds_the_search_url() {
        assert_eq!(
            MercadoLivre.search_url("SSD NVMe 1TB").as_str(),
            "https://lista.mercadolivre.com.br/ssd-nvme-1tb"
        );
    }
}
