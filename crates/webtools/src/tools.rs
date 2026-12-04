//! The tools, shared by the MCP server and the command line: each loads pages through a
//! [`Browse`], reads them with a site's definition, and says why when a site refused.
use crate::browser::{Browse, Load};
use crate::items::{self, Hit, Offer, Product};
use crate::markdown::{self, Extract};
use crate::page::{self, Page};
use crate::sites::{Backend, Item, Kind, Site, Sites};
use anyhow::{Context, Result, bail};
use futures_util::future::join_all;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

/// How long a fetched page stays cached, so the next part of a long page needs no new load.
const CACHE: Duration = Duration::from_secs(600);
/// Pages kept in the cache at most.
const CACHED: usize = 16;

/// Pages read lately, by URL and extract mode: when, the Markdown, and where the page ended up.
type Pages = HashMap<(String, Extract), (Instant, Arc<markdown::Doc>, Url)>;

pub struct Web<B> {
    browser: Arc<B>,
    /// The browser is one ssoxy started and drives, and says so.
    automated: bool,
    sites: Sites,
    pages: Mutex<Pages>,
    http: reqwest::Client,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Searched {
    /// The engine that answered.
    pub engine: String,
    /// The results page, to open in a browser.
    pub url: String,
    pub results: Vec<Hit>,
    /// Engines tried first that refused, and why.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Fetched {
    /// Where the page ended up, after redirects.
    pub url: String,
    pub title: String,
    /// This part of the page as Markdown.
    pub content: String,
    /// The character where this part starts.
    pub start_index: usize,
    /// Pass this as `start_index` for the next part; absent at the end of the page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_start_index: Option<usize>,
    /// The whole page's length in characters.
    pub total_length: usize,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Shopped {
    /// Every store's products, cheapest first when sorted by price.
    pub products: Vec<Product>,
    /// What each store answered.
    pub stores: Vec<StoreAnswer>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct StoreAnswer {
    pub store: String,
    /// The results page searched.
    pub url: String,
    pub found: usize,
    /// Why the store gave no products, and what to do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct Cashback {
    /// The store as the comparison site names it.
    pub store: String,
    /// The comparison site's page, which links to each program.
    pub url: String,
    /// Best first within each kind.
    pub offers: Vec<Offer>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    /// Each store's own order, taking turns between stores.
    #[default]
    Relevance,
    /// Cheapest first; products without a price last.
    Price,
}

impl<B: Browse> Web<B> {
    pub fn new(browser: Arc<B>, automated: bool, sites: Sites) -> Self {
        let http = ssoxy_core::upstream::http_client()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .expect("an HTTP client with no options that can fail");
        Web {
            browser,
            automated,
            sites,
            pages: Mutex::default(),
            http,
        }
    }

    /// Searches with `engine`, or with each default engine in turn until one answers.
    pub async fn search(&self, query: &str, engine: Option<&str>, page: u32) -> Result<Searched> {
        let engines = self.chosen(Kind::Search, engine.map(|e| vec![e.to_owned()]).as_deref())?;
        let mut skipped = Vec::new();
        for e in engines {
            let url = e.url(query, page)?;
            let found = self.read(e, &url, query).await;
            match found {
                Ok((items, _)) if !items.is_empty() || engine.is_some() => {
                    let hits = items::hits(items);
                    let results = match e.resolves() {
                        true => self.resolve(hits, &url).await,
                        false => hits,
                    };
                    return Ok(Searched {
                        engine: e.id.clone(),
                        url: url.into(),
                        results,
                        skipped,
                    });
                }
                Ok(_) => skipped.push(format!("{}: no results", e.id)),
                Err(err) if engine.is_none() => skipped.push(format!("{}: {err:#}", e.id)),
                Err(err) => return Err(err),
            }
        }
        bail!("no engine answered:\n{}", skipped.join("\n"))
    }

    /// The sites of `kind` called `named`, or, with none named, its default sites less those
    /// that turn this browser away.
    fn chosen(&self, kind: Kind, named: Option<&[String]>) -> Result<Vec<&Site>> {
        match named {
            Some(ids) if !ids.is_empty() => ids.iter().map(|id| self.sites.get(kind, id)).collect(),
            _ => Ok(self
                .sites
                .of(kind)
                .filter(|s| s.default && !(self.automated && s.browser == Backend::User))
                .collect()),
        }
    }

    /// Loads `url` for `site` and reads its results and page fields; a page that turned the
    /// browser away is an error that says so.
    async fn read(&self, site: &Site, url: &Url, query: &str) -> Result<(Vec<Item>, Item)> {
        let page: Page = self.browser.open(url, site.load()).await?;
        let (items, about) = site.read(&page, query);
        page::check(&page, !items.is_empty())?;
        Ok((items, about))
    }

    /// Result links that are the engine's own redirect (Google's `/url`), replaced by where the
    /// redirect leads. Its `Location` needs no session, so plain HTTP reads it, all at once.
    async fn resolve(&self, hits: Vec<Hit>, results: &Url) -> Vec<Hit> {
        join_all(hits.into_iter().map(|mut h| async move {
            let own = Url::parse(&h.url).is_ok_and(|u| u.host_str() == results.host_str());
            if own
                && let Ok(r) = self.http.get(&h.url).send().await
                && let Some(to) = r.headers().get(reqwest::header::LOCATION)
                && let Ok(to) = to.to_str()
            {
                h.url = to.to_owned();
            }
            h
        }))
        .await
    }

    /// The page at `url` as Markdown, `max_length` characters from `start_index`.
    pub async fn fetch(
        &self,
        url: &str,
        extract: Extract,
        start_index: usize,
        max_length: usize,
    ) -> Result<Fetched> {
        let url = Url::parse(url).with_context(|| format!("`{url}` is not a URL"))?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!(
                "only http and https URLs can be fetched, not {}",
                url.scheme()
            );
        }
        let (doc, final_url) = self.rendered(&url, extract).await?;
        let total = doc.markdown.chars().count();
        let (content, next) = markdown::window(&doc.markdown, start_index, max_length.max(1));
        Ok(Fetched {
            url: final_url.into(),
            title: doc.title.clone(),
            content: content.to_owned(),
            start_index,
            next_start_index: next,
            total_length: total,
        })
    }

    async fn rendered(&self, url: &Url, extract: Extract) -> Result<(Arc<markdown::Doc>, Url)> {
        let key = (url.to_string(), extract);
        if let Some((at, doc, to)) = lock(&self.pages).get(&key)
            && at.elapsed() < CACHE
        {
            return Ok((doc.clone(), to.clone()));
        }
        let page = self.browser.open(url, Load::default()).await?;
        if page.content_type.starts_with("application/pdf") {
            bail!("{url} is a PDF, which ssoxy-webtools cannot read yet");
        }
        let doc = markdown::convert(&page.html, &page.url, extract);
        page::check(&page, doc.markdown.chars().count() > 1500)?;
        if matches!(page.status, 404 | 410) {
            bail!("{url} does not exist (HTTP {})", page.status);
        }
        let doc = Arc::new(doc);
        let mut pages = lock(&self.pages);
        pages.retain(|_, (at, ..)| at.elapsed() < CACHE);
        if pages.len() >= CACHED
            && let Some(oldest) = pages
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(k, _)| k.clone())
        {
            pages.remove(&oldest);
        }
        pages.insert(key, (Instant::now(), doc.clone(), page.url.clone()));
        Ok((doc, page.url))
    }

    /// Searches `stores` (every store when empty) side by side for `query`.
    pub async fn shop(
        &self,
        query: &str,
        stores: &[String],
        sort: Sort,
        per_store: usize,
    ) -> Result<Shopped> {
        let chosen = self.chosen(Kind::Shop, Some(stores))?;
        let answers = join_all(chosen.iter().map(|s| async move {
            let url = s.url(query, 1)?;
            let got = self.read(s, &url, query).await;
            anyhow::Ok((*s, url, got.map(|(items, _)| items::products(items, &s.id))))
        }))
        .await;
        let mut lists = Vec::new();
        let mut stores = Vec::new();
        for answer in answers {
            let (s, url, got) = answer?;
            let (found, error) = match got {
                Ok(mut found) => {
                    found.truncate(per_store);
                    let error = found
                        .is_empty()
                        .then(|| format!("{} found nothing for this query", s.name));
                    (found, error)
                }
                Err(e) => (Vec::new(), Some(format!("{e:#}"))),
            };
            stores.push(StoreAnswer {
                store: s.id.clone(),
                url: url.into(),
                found: found.len(),
                error,
            });
            lists.push(found);
        }
        if let Some(one) = same(
            stores
                .iter()
                .map(|s| s.error.as_deref().unwrap_or_default()),
        ) {
            bail!("{one}");
        }
        Ok(Shopped {
            products: merge(lists, sort),
            stores,
        })
    }

    /// What each cashback site and points program pays at `store`.
    pub async fn cashback(&self, store: &str) -> Result<Cashback> {
        let source = *self
            .chosen(Kind::Cashback, None)?
            .first()
            .context("no cashback site is defined")?;
        let url = source.url(store, 1)?;
        let page = self.browser.open(&url, source.load()).await?;
        let (items, mut about) = source.read(&page, store);
        page::check(&page, !items.is_empty())?;
        let offers = items::offers(items);
        if offers.is_empty() {
            bail!(
                "{} lists no cashback for `{store}` ({}). The store may have none, or another \
                 name there: write it as the site does, such as \"Mercado Livre\" or \"Magazine \
                 Luiza\".",
                source.name,
                page.url
            );
        }
        Ok(Cashback {
            store: about.remove("store").unwrap_or_else(|| store.to_owned()),
            url: url.into(),
            offers,
        })
    }
}

/// The answers as Markdown, the text an agent reads; `structuredContent` carries the same as JSON.
impl Searched {
    pub fn markdown(&self) -> String {
        let mut out = format!("Results from {} ({}):\n", self.engine, self.url);
        for (i, h) in self.results.iter().enumerate() {
            out += &format!("\n{}. [{}]({})", i + 1, h.title, h.url);
            if let Some(s) = &h.snippet {
                out += &format!("\n   {s}");
            }
        }
        if self.results.is_empty() {
            out += "\nNo results.";
        }
        for s in &self.skipped {
            out += &format!("\n\nSkipped {s}");
        }
        out
    }
}

impl Fetched {
    pub fn markdown(&self) -> String {
        let mut out = format!("# {}\n<{}>\n\n{}", self.title, self.url, self.content);
        let end = self.start_index + self.content.chars().count();
        if let Some(next) = self.next_start_index {
            out += &format!(
                "\n\n---\nCharacters {}-{end} of {}. For more, call fetch again with \
                 start_index={next}.",
                self.start_index, self.total_length
            );
        }
        out
    }
}

impl Shopped {
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        for (i, p) in self.products.iter().enumerate() {
            out += &format!("{}. [{}]({})", i + 1, p.title, p.url);
            let mut facts = vec![p.store.clone()];
            if let Some(price) = p.price {
                let cur = p.currency.as_deref().unwrap_or("");
                let mut f = format!("{cur} {price:.2}");
                if let Some(was) = p.original_price {
                    f += &format!(" (was {was:.2})");
                }
                facts.insert(0, f.trim().to_owned());
            }
            if let Some(s) = &p.seller {
                facts.push(format!("seller {s}"));
            }
            if let Some(r) = p.rating {
                let n = p
                    .reviews
                    .map(|n| format!(", {n} reviews"))
                    .unwrap_or_default();
                facts.push(format!("rated {r}/5{n}"));
            }
            if let Some(n) = p.sold {
                facts.push(format!("{n}+ sold"));
            }
            facts.extend(p.shipping.clone());
            facts.extend(p.installments.clone());
            if p.sponsored {
                facts.push("sponsored".into());
            }
            out += &format!(": {}\n", facts.join(" · "));
        }
        out += "\nStores:";
        for s in &self.stores {
            match &s.error {
                Some(e) => out += &format!("\n- {}: {e}", s.store),
                None => out += &format!("\n- {}: {} products ({})", s.store, s.found, s.url),
            }
        }
        out
    }
}

impl Cashback {
    pub fn markdown(&self) -> String {
        let mut out = format!("Cashback and points at {} ({}):\n", self.store, self.url);
        for o in &self.offers {
            out += &format!("\n- {}: {} ({})", o.program, o.rate, o.kind);
        }
        out
    }
}

/// One list from per-store lists: by price, or taking turns so each store's best come first.
fn merge(lists: Vec<Vec<Product>>, sort: Sort) -> Vec<Product> {
    let mut out = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or_default();
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    for _ in 0..longest {
        out.extend(lists.iter_mut().filter_map(Iterator::next));
    }
    if sort == Sort::Price {
        out.sort_by(|a, b| match (a.price, b.price) {
            (Some(a), Some(b)) => a.total_cmp(&b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
    }
    out
}

/// The one error every engine or store gave, such as the browser being out of reach; `None`
/// when they differ, when one succeeded (an empty reason), or when the reason is an empty result.
fn same<'a>(mut reasons: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let first = reasons
        .next()
        .filter(|r| !r.is_empty() && !r.contains("no results"))?;
    reasons.all(|r| r == first).then_some(first)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::{Page, Refusal};

    /// Serves saved pages by host, and counts the loads.
    struct Fake {
        pages: HashMap<&'static str, Page>,
        loads: Mutex<usize>,
    }

    impl Browse for Fake {
        async fn open(&self, url: &Url, _: Load) -> Result<Page> {
            *lock(&self.loads) += 1;
            let host = url.host_str().unwrap_or_default();
            let mut page = self
                .pages
                .get(host)
                .cloned()
                .with_context(|| format!("no page for {host}"))?;
            if page.url.as_str() == "about:blank" {
                page.url = url.clone();
            }
            Ok(page)
        }
    }

    fn fixture(name: &str, url: &str) -> Page {
        let html = std::fs::read_to_string(format!(
            "{}/tests/fixtures/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        Page::from_html(url, html)
    }

    fn web(pages: Vec<(&'static str, Page)>) -> Web<Fake> {
        Web::new(
            Arc::new(Fake {
                pages: pages.into_iter().collect(),
                loads: Mutex::default(),
            }),
            false,
            Sites::parse(crate::sites::BUILT_IN).unwrap(),
        )
    }

    #[tokio::test]
    async fn search_falls_back_when_google_refuses() {
        let w = web(vec![
            (
                "www.google.com",
                fixture(
                    "google-sorry.html",
                    "https://www.google.com/sorry/index?continue=x",
                ),
            ),
            ("www.bing.com", fixture("bing.html", "about:blank")),
        ]);
        let s = w.search("rust html to markdown", None, 1).await.unwrap();
        assert_eq!(s.engine, "bing");
        assert!(s.results[0].url.starts_with("https://docs.rs/"));
        assert!(
            s.skipped[0].starts_with("google: google.com showed a captcha or bot check (https://www.google.com/sorry/index)"),
            "{:?}",
            s.skipped
        );
        // Named, the engine's refusal is the answer.
        let e = w.search("x", Some("google"), 1).await.err().unwrap();
        assert!(e.downcast_ref::<Refusal>().is_some(), "{e:#}");
    }

    #[tokio::test]
    async fn shop_reports_each_store_and_sorts_by_price() {
        let w = web(vec![
            ("www.amazon.com.br", fixture("amazon.html", "about:blank")),
            (
                "www.aliexpress.com",
                fixture("aliexpress.html", "about:blank"),
            ),
            (
                "lista.mercadolivre.com.br",
                fixture(
                    "mercadolivre-signin.html",
                    "https://www.mercadolivre.com.br/gz/account-verification?go=x",
                ),
            ),
        ]);
        let stores: Vec<String> = ["amazon", "aliexpress", "mercadolivre"]
            .map(String::from)
            .to_vec();
        let got = w
            .shop("ssd nvme 1tb", &stores, Sort::Price, 5)
            .await
            .unwrap();
        assert_eq!(got.products.len(), 10);
        let prices: Vec<f64> = got.products.iter().filter_map(|p| p.price).collect();
        assert!(prices.is_sorted(), "{prices:?}");
        let ml = &got.stores[2];
        assert_eq!((ml.store.as_str(), ml.found), ("mercadolivre", 0));
        assert!(
            ml.error.as_deref().unwrap().contains("sign-in page"),
            "{ml:?}",
            ml = ml.error
        );
        assert!(w.shop("x", &["nope".into()], Sort::Price, 5).await.is_err());
    }

    #[tokio::test]
    async fn fetch_pages_through_a_long_page_with_one_load() {
        let body: String = (0..400)
            .map(|i| format!("<p>Paragraph {i} of a long page about something.</p>"))
            .collect();
        let w = web(vec![(
            "long.test",
            Page::from_html(
                "https://long.test/a",
                format!("<html><body>{body}</body></html>"),
            ),
        )]);
        let first = w
            .fetch("https://long.test/a", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        assert!(first.content.starts_with("Paragraph 0"));
        let next = first.next_start_index.unwrap();
        let second = w
            .fetch("https://long.test/a", Extract::Auto, next, 1000)
            .await
            .unwrap();
        assert_eq!(second.start_index, next);
        assert!(!second.content.contains("Paragraph 0 "));
        assert_eq!(*lock(&w.browser.loads), 1);
        assert!(
            w.fetch("file:///etc/passwd", Extract::Auto, 0, 10)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn an_automated_browser_leaves_out_google_unless_named() {
        let mut w = web(vec![("www.bing.com", fixture("bing.html", "about:blank"))]);
        w.automated = true;
        let s = w.search("rust html to markdown", None, 1).await.unwrap();
        assert_eq!((s.engine.as_str(), s.skipped.len()), ("bing", 0));
        let got = w.shop("x", &[], Sort::Relevance, 5).await.unwrap();
        assert!(got.stores.iter().all(|s| s.store != "google_shopping"));
        // Named, it is tried.
        assert!(w.search("x", Some("google"), 1).await.is_err());
        // Bing, three stores, then Google.
        assert_eq!(*lock(&w.browser.loads), 5);
    }

    #[test]
    fn one_shared_reason_is_said_once() {
        assert_eq!(same(["down", "down"].into_iter()), Some("down"));
        assert_eq!(same(["down", "captcha"].into_iter()), None);
        assert_eq!(same(["", "down"].into_iter()), None);
        assert_eq!(same(["no results", "no results"].into_iter()), None);
    }

    #[test]
    fn relevance_takes_turns_between_stores() {
        let p = |store: &str, n: u8| Product {
            title: format!("{store}{n}"),
            store: store.into(),
            ..Product::default()
        };
        let merged = merge(
            vec![vec![p("a", 1), p("a", 2), p("a", 3)], vec![p("b", 1)]],
            Sort::Relevance,
        );
        let titles: Vec<_> = merged.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, ["a1", "b1", "a2", "a3"]);
    }
}
