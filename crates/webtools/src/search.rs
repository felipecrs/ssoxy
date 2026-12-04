//! Web search engines: where to send a query, and how to read the results page. One unit struct
//! per engine behind [`Engine`], so adding one is one impl and one entry in [`ENGINES`].
use crate::browser::Load;
use crate::dom::{self, closest, first_text};
use crate::page::Page;
use dom_query::Document;
use serde::Serialize;
use url::Url;

/// One search result.
#[derive(Clone, Debug, Serialize, schemars::JsonSchema, PartialEq)]
pub struct Hit {
    pub title: String,
    pub url: String,
    /// The engine's summary of the page, when it shows one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

pub trait Engine: Sync {
    /// The id the `engine` argument takes.
    fn id(&self) -> &'static str;
    /// The URL of results page `page` (from 1) for `query`.
    fn url(&self, query: &str, page: u32) -> Url;
    /// What the results page has once it has loaded.
    fn load(&self) -> Load;
    /// The results on a loaded page. Links may still need [`resolve`] before they are final.
    fn parse(&self, page: &Page) -> Vec<Hit>;
}

pub struct Google;
pub struct Bing;
pub struct DuckDuckGo;

pub const ENGINES: &[&dyn Engine] = &[&Google, &Bing, &DuckDuckGo];

pub fn engine(id: &str) -> Option<&'static dyn Engine> {
    ENGINES.iter().copied().find(|e| e.id() == id)
}

fn with_query(base: &str, pairs: &[(&str, &str)]) -> Url {
    let mut u = Url::parse(base).expect("a valid engine URL");
    u.query_pairs_mut().extend_pairs(pairs);
    u
}

impl Engine for Google {
    fn id(&self) -> &'static str {
        "google"
    }

    fn url(&self, query: &str, page: u32) -> Url {
        let start = ((page.max(1) - 1) * 10).to_string();
        let mut pairs = vec![("q", query)];
        if page > 1 {
            pairs.push(("start", &start));
        }
        with_query("https://www.google.com/search", &pairs)
    }

    fn load(&self) -> Load {
        Load {
            ready: Some("#rso h3, #botstuff"),
            scroll: 0,
        }
    }

    /// Google's class names change; its structure, a heading in a link inside `#rso`, has not.
    fn parse(&self, page: &Page) -> Vec<Hit> {
        let doc = Document::from(page.html.as_str());
        let mut hits = Vec::new();
        for h3 in doc.select("#rso a h3, #search a h3").nodes() {
            let Some(a) = closest(h3, "a[href]") else {
                continue;
            };
            let Some(url) = a.attr("href").and_then(|h| page.url.join(&h).ok()) else {
                continue;
            };
            // The result's box: Google marks its position, or wraps it in the long-lived classes.
            let block = closest(&a, "[data-rpos], .tF2Cxc, .MjjYud");
            let snippet = block
                .as_ref()
                .and_then(|b| first_text(b, "[data-sncf], .VwiC3b"));
            push(&mut hits, dom::text(h3), url.to_string(), snippet);
        }
        hits
    }
}

impl Engine for Bing {
    fn id(&self) -> &'static str {
        "bing"
    }

    fn url(&self, query: &str, page: u32) -> Url {
        let first = ((page.max(1) - 1) * 10 + 1).to_string();
        let mut pairs = vec![("q", query)];
        if page > 1 {
            pairs.push(("first", &first));
        }
        with_query("https://www.bing.com/search", &pairs)
    }

    fn load(&self) -> Load {
        Load {
            ready: Some("#b_results"),
            scroll: 0,
        }
    }

    fn parse(&self, page: &Page) -> Vec<Hit> {
        let doc = Document::from(page.html.as_str());
        let mut hits = Vec::new();
        for li in doc.select("li.b_algo").nodes() {
            let Some(a) = dom_query::Selection::from(*li)
                .select("h2 a[href]")
                .nodes()
                .first()
                .copied()
            else {
                continue;
            };
            let href = a.attr("href").unwrap_or_default();
            let url = bing_target(&href).unwrap_or_else(|| href.to_string());
            let snippet = first_text(li, ".b_caption p, p.b_lineclamp2, p.b_lineclamp3, p");
            push(&mut hits, dom::text(&a), url, snippet);
        }
        hits
    }
}

/// Bing's click-tracking link carries the target in `u`, as `a1` and the URL in unpadded base64url.
fn bing_target(href: &str) -> Option<String> {
    use base64::Engine as _;
    let u = Url::parse(href).ok()?;
    let (_, v) = u.query_pairs().find(|(k, _)| k == "u")?;
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(v.strip_prefix("a1")?.trim_end_matches('='))
        .ok()?;
    String::from_utf8(b).ok()
}

impl Engine for DuckDuckGo {
    fn id(&self) -> &'static str {
        "duckduckgo"
    }

    /// The HTML-only version: no script, and every result in the first page load.
    fn url(&self, query: &str, page: u32) -> Url {
        let s = ((page.max(1) - 1) * 10).to_string();
        let mut pairs = vec![("q", query)];
        if page > 1 {
            pairs.push(("s", &s));
        }
        with_query("https://html.duckduckgo.com/html/", &pairs)
    }

    fn load(&self) -> Load {
        Load {
            ready: Some(".result, .no-results"),
            scroll: 0,
        }
    }

    fn parse(&self, page: &Page) -> Vec<Hit> {
        let doc = Document::from(page.html.as_str());
        let mut hits = Vec::new();
        for r in doc.select(".result:not(.result--ad)").nodes() {
            let Some(a) = dom_query::Selection::from(*r)
                .select("a.result__a[href]")
                .nodes()
                .first()
                .copied()
            else {
                continue;
            };
            let href = a.attr("href").unwrap_or_default();
            let Ok(link) = page.url.join(&href) else {
                continue;
            };
            // `//duckduckgo.com/l/?uddg=<target>`: the redirect through DuckDuckGo.
            let url = link
                .query_pairs()
                .find(|(k, _)| k == "uddg")
                .map_or_else(|| link.to_string(), |(_, v)| v.into_owned());
            push(
                &mut hits,
                dom::text(&a),
                url,
                first_text(r, ".result__snippet"),
            );
        }
        hits
    }
}

/// Adds a hit unless it repeats a URL already there (engines show some results twice).
fn push(hits: &mut Vec<Hit>, title: String, url: String, snippet: Option<String>) {
    if title.is_empty() || hits.iter().any(|h| h.url == url) {
        return;
    }
    hits.push(Hit {
        title,
        url,
        snippet,
    });
}

/// Whether `url` is Google's own redirect, whose target only its `Location` header shows.
pub fn is_google_redirect(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        u.host_str().is_some_and(|h| h.ends_with("google.com"))
            && matches!(u.path(), "/goto" | "/url")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str, url: &str) -> Page {
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        Page::from_html(url, html)
    }

    #[test]
    fn google() {
        let page = fixture(
            "google-search.html",
            "https://www.google.com/search?q=rust+html+to+markdown+crate",
        );
        let hits = Google.parse(&page);
        assert_eq!(hits.len(), 10, "{hits:#?}");
        assert_eq!(hits[0].title, "h2m - crates.io: Rust Package Registry");
        assert!(is_google_redirect(&hits[0].url), "{}", hits[0].url);
        assert!(
            hits[0]
                .snippet
                .as_deref()
                .unwrap()
                .contains("HTML-to-Markdown converter")
        );
    }

    #[test]
    fn google_in_portuguese() {
        let page = fixture(
            "google-search-pt.html",
            "https://www.google.com/search?q=melhor+air+fryer+2026",
        );
        let hits = Google.parse(&page);
        assert!(hits.len() >= 6, "{hits:#?}");
        assert!(hits.iter().all(|h| is_google_redirect(&h.url)));
        assert!(hits.iter().any(|h| h.title.contains("Air Fryer")));
    }

    #[test]
    fn bing() {
        let page = fixture(
            "bing.html",
            "https://www.bing.com/search?q=rust+html+to+markdown+crate",
        );
        let hits = Bing.parse(&page);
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
        let page = fixture(
            "duckduckgo.html",
            "https://html.duckduckgo.com/html/?q=rust+html+to+markdown+crate",
        );
        let hits = DuckDuckGo.parse(&page);
        assert!(hits.len() >= 8, "{hits:#?}");
        assert_eq!(hits[0].url, "https://docs.rs/markdown/latest/markdown/");
        assert!(hits[0].snippet.is_some());
    }

    #[test]
    fn urls_page_through_results() {
        assert_eq!(
            Google.url("a b", 2).as_str(),
            "https://www.google.com/search?q=a+b&start=10"
        );
        assert_eq!(
            Bing.url("a", 3).as_str(),
            "https://www.bing.com/search?q=a&first=21"
        );
        assert_eq!(
            DuckDuckGo.url("a", 1).as_str(),
            "https://html.duckduckgo.com/html/?q=a"
        );
    }

    #[test]
    fn decodes_bing_links() {
        let href = "https://www.bing.com/ck/a?!&&p=x&u=a1aHR0cHM6Ly9kb2NzLnJzL21hcmtkb3duLw&ntb=1";
        assert_eq!(
            bing_target(href).as_deref(),
            Some("https://docs.rs/markdown/")
        );
    }
}
