//! Cashback, points and miles a store pays through each rewards site, from a comparison site.
//! One comparison site behind [`Source`] for now: CompareMania, which tracks Brazil's cashback
//! sites (Méliuz, Cuponomia, Dotz, Inter, ...) and points programs (Livelo, Esfera, Smiles, ...).
use crate::browser::Load;
use crate::dom::{self, first_text};
use crate::page::Page;
use dom_query::{Document, Selection};
use serde::Serialize;
use url::Url;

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
}

pub trait Source: Sync {
    fn id(&self) -> &'static str;
    /// The page that lists the offers for `store`.
    fn url(&self, store: &str) -> Url;
    fn load(&self) -> Load;
    /// The store's name as the page shows it, and its offers.
    fn parse(&self, page: &Page) -> (Option<String>, Vec<Offer>);
}

pub struct CompareMania;

pub const SOURCES: &[&dyn Source] = &[&CompareMania];

impl Source for CompareMania {
    fn id(&self) -> &'static str {
        "comparemania"
    }

    /// `/cashback-<slug>`, the slug being the store's name in lowercase ASCII with dashes:
    /// "Mercado Livre" is `mercado-livre`, "C&A" is `cea`.
    fn url(&self, store: &str) -> Url {
        Url::parse(&format!(
            "https://www.comparemania.com.br/cashback-{}",
            slug(store)
        ))
        .expect("a valid URL")
    }

    fn load(&self) -> Load {
        Load {
            ready: Some("table"),
            scroll: 0,
        }
    }

    /// One table per kind, titled "Cashback" or "Pontos e Milhas", with a "Site | Ganho" row
    /// per program.
    fn parse(&self, page: &Page) -> (Option<String>, Vec<Offer>) {
        let doc = Document::from(page.html.as_str());
        let store = doc
            .select("h1")
            .nodes()
            .first()
            .map(dom::text)
            .and_then(|h| {
                h.rsplit_once(" na ")
                    .or_else(|| h.rsplit_once(" no "))
                    .map(|(_, s)| s.to_owned())
            });
        let mut offers = Vec::new();
        for table in doc.select("table").nodes() {
            let heading = first_text(table, "thead th").unwrap_or_default();
            let kind = if heading.to_lowercase().contains("cashback") {
                "cashback"
            } else {
                "points"
            };
            for row in Selection::from(*table).select("tbody tr").nodes() {
                let cells = Selection::from(*row).select("td");
                let cells: Vec<String> = cells.nodes().iter().map(dom::text).collect();
                let [program, rate, ..] = cells.as_slice() else {
                    continue;
                };
                if program.is_empty() || rate.is_empty() {
                    continue;
                }
                offers.push(Offer {
                    program: program.clone(),
                    kind: kind.into(),
                    rate: rate.clone(),
                    value: dom::number(rate),
                });
            }
        }
        // Best first, within each kind.
        offers.sort_by(|a, b| {
            a.kind.cmp(&b.kind).then(
                b.value
                    .unwrap_or_default()
                    .total_cmp(&a.value.unwrap_or_default()),
            )
        });
        (store, offers)
    }
}

/// CompareMania's slug for a store name: ASCII letters and digits, words joined by dashes, `&`
/// as `e`.
fn slug(store: &str) -> String {
    let folded: String = store
        .to_lowercase()
        .replace('&', "e")
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            c if c.is_ascii_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_offers() {
        let html = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/comparemania.html"
        ))
        .unwrap();
        let page = Page::from_html(
            "https://www.comparemania.com.br/cashback-mercado-livre",
            html,
        );
        let (store, offers) = CompareMania.parse(&page);
        assert_eq!(store.as_deref(), Some("Mercado Livre"));
        let rows: Vec<_> = offers
            .iter()
            .map(|o| {
                (
                    o.program.as_str(),
                    o.kind.as_str(),
                    o.rate.as_str(),
                    o.value,
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("Dotz", "cashback", "2% de Cashback", Some(2.0)),
                ("Cuponomia", "cashback", "1,5% de cashback", Some(1.5)),
                ("Livelo", "points", "0,50 pt(s)", Some(0.5)),
            ]
        );
    }

    #[test]
    fn slugs_store_names() {
        assert_eq!(slug("Mercado Livre"), "mercado-livre");
        assert_eq!(slug("C&A"), "cea");
        assert_eq!(slug("Magazine  Luiza"), "magazine-luiza");
        assert_eq!(slug("Boticário"), "boticario");
        assert_eq!(
            CompareMania.url("Amazon").as_str(),
            "https://www.comparemania.com.br/cashback-amazon"
        );
    }
}
