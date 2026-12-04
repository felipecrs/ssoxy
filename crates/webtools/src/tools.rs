//! The tools, shared by the MCP server and the command line: each loads pages through a
//! [`Browse`], reads them with a site's definition, and says why when a site refused.
use crate::browser::{Browse, Load, Mode, Via};
use crate::items::{self, Hit, Offer, Product};
use crate::markdown::{self, Extract};
use crate::memory::Memory;
use crate::page::{self, Page, Refusal};
use crate::sites::{self, Backend, Item, Kind, Site, Sites};

pub mod actions;
use anyhow::{Context, Result, bail};
use futures_util::future::join_all;
use serde::Serialize;
use ssoxy_core::cookie::CookieSource;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use url::Url;

/// How long a fetched page stays cached, so the next part of a long page needs no new load.
const CACHE: Duration = Duration::from_secs(600);
/// Pages kept in the cache at most.
const CACHED: usize = 16;

/// Pages read lately, by URL and extract mode, and when.
type Pages = HashMap<(String, Extract), (Instant, Arc<Rendered>)>;

/// A page read for `fetch` or `search_site`.
struct Rendered {
    /// Where the page ended up, after redirects.
    url: Url,
    doc: markdown::Doc,
    /// The schema.org products the page describes.
    products: Vec<Product>,
    /// The entries of its schema.org lists.
    listed: Vec<Hit>,
}

pub struct Web<B> {
    browser: Arc<B>,
    mode: Mode,
    sites: Sites,
    /// The sites that needed the user's browser.
    memory: Memory,
    /// Where the user's own cookies come from, to sign ssoxy's profile in to a site.
    cookies: Option<Arc<dyn CookieSource>>,
    /// Sites whose cookies were copied this run.
    seeded: Mutex<std::collections::HashSet<String>>,
    /// Whether a refusal in the user's browser opens there for them to answer.
    show_challenges: bool,
    /// Sites the user was told about this run.
    told: Mutex<std::collections::HashSet<String>>,
    pages: Mutex<Pages>,
    /// Each site's search URL template, from its OpenSearch description, by host.
    searches: Mutex<HashMap<String, String>>,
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
    /// The products the page describes in schema.org (a store's product page), with price,
    /// rating and seller.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub products: Vec<Product>,
}

#[derive(Serialize, schemars::JsonSchema)]
pub struct SiteSearched {
    /// The site searched.
    pub site: String,
    /// The results page, which `fetch` reads in full.
    pub url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<Hit>,
    /// Products, when the site is a store that describes them in schema.org.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub products: Vec<Product>,
    /// The results page as Markdown, when the site lists its results in no structured form.
    /// Up to 20,000 characters; `fetch` the `url` with `start_index` for the rest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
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

impl Shopped {
    /// The products at `detail`.
    pub fn at(mut self, detail: items::Detail) -> Self {
        if detail == items::Detail::Brief {
            self.products.iter_mut().for_each(Product::brief);
        }
        self
    }
}

impl<B: Browse> Web<B> {
    pub fn new(browser: Arc<B>, mode: Mode, sites: Sites, memory: Memory) -> Self {
        let http = ssoxy_core::upstream::http_client()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .expect("an HTTP client with no options that can fail");
        Web {
            browser,
            mode,
            sites,
            memory,
            cookies: None,
            seeded: Mutex::default(),
            show_challenges: false,
            told: Mutex::default(),
            pages: Mutex::default(),
            searches: Mutex::default(),
            http,
        }
    }

    /// Signs ssoxy's own profile in to a site that shows it a sign-in wall, with the user's
    /// cookies from `source` (the extension method: their running browser, with no prompt).
    pub fn with_cookies(mut self, source: Arc<dyn CookieSource>) -> Self {
        self.cookies = Some(source);
        self
    }

    /// Opens a captcha, sign-in or consent page that the user's own browser showed in a tab there,
    /// for them to answer. Off by default: nothing appears on their screen unasked.
    pub fn showing_challenges(mut self, show: bool) -> Self {
        self.show_challenges = show;
        self
    }

    /// Searches with `engine`, or with each default engine in turn until one answers.
    pub async fn search(&self, query: &str, engine: Option<&str>, page: u32) -> Result<Searched> {
        let engines = self.chosen(Kind::Search, engine.map(|e| vec![e.to_owned()]).as_deref())?;
        let mut skipped = Vec::new();
        for e in engines {
            let url = e.url(query, page)?;
            let found = self.read(e, &url, query).await;
            match found {
                Ok((items, ..)) if !items.is_empty() || engine.is_some() => {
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
    /// that need the user's browser when it cannot be used.
    fn chosen(&self, kind: Kind, named: Option<&[String]>) -> Result<Vec<&Site>> {
        match named {
            Some(ids) if !ids.is_empty() => ids.iter().map(|id| self.sites.get(kind, id)).collect(),
            _ => Ok(self
                .sites
                .of(kind)
                .filter(|s| s.default && (s.browser != Backend::User || self.user_browser()))
                .collect()),
        }
    }

    /// Whether pages may load in the user's browser now.
    fn user_browser(&self) -> bool {
        match self.mode {
            Mode::Dedicated => false,
            Mode::Running => true,
            Mode::Auto => self.browser.unreachable().is_none(),
        }
    }

    /// Loads `url` for `site` and reads its results, its page fields, and where it ended up; a
    /// page that turned the browser away is an error that says so.
    async fn read(&self, site: &Site, url: &Url, query: &str) -> Result<(Vec<Item>, Item, Url)> {
        let ((items, about), page) = self
            .visit(url, site.load(), site.browser, |p| {
                let got = site.read(p, query);
                let found = !got.0.is_empty();
                (got, found)
            })
            .await?;
        Ok((items, about, page.url))
    }

    /// Loads `url` in the browser it gets, and reads it with `read`, which also says whether
    /// the page has what was asked for. ssoxy's own profile goes first, unless the site needs
    /// the user's browser or needed it before. When ssoxy's profile is turned away (a captcha, a
    /// sign-in or consent page, a refusal) and the user's browser can be reached, the page loads
    /// there, and the site goes there first from then on.
    async fn visit<T>(
        &self,
        url: &Url,
        load: Load,
        backend: Backend,
        read: impl Fn(&Page) -> (T, bool),
    ) -> Result<(T, Page)> {
        let host = url.host_str().unwrap_or_default();
        let mut refused = None;
        let mut plan: std::collections::VecDeque<Via> = self.plan(host, backend).into();
        while let Some(via) = plan.pop_front() {
            if via == Via::User
                && let Some(why) = self.browser.unreachable()
            {
                let reason = match &refused {
                    Some(e) => format!("{e:#}"),
                    None => format!("{host} turns automated browsers away."),
                };
                bail!("{reason} It needs the user's own browser, which ssoxy cannot reach: {why}");
            }
            let page = self
                .browser
                .open(
                    url,
                    Load {
                        via,
                        ..load.clone()
                    },
                )
                .await?;
            let (got, found) = read(&page);
            match page::check(&page, found) {
                Ok(()) => {
                    if backend == Backend::Auto {
                        self.memory.note(host, via);
                    }
                    return Ok((got, page));
                }
                Err(e) if via == Via::Dedicated && switches(&e) => {
                    // A sign-in wall: once, the user's session from their own browser, then
                    // ssoxy's profile again.
                    let wall = matches!(e, Refusal::SignIn { .. } | Refusal::Denied { .. });
                    if wall && self.seed(url).await {
                        plan.push_front(Via::Dedicated);
                    }
                    refused = Some(e);
                }
                Err(e) => {
                    let shown = self.tell_user(url, &e, via).await;
                    let text = match shown {
                        Some(tab) => format!("{e:#} {tab}"),
                        None => format!("{e:#}"),
                    };
                    // The user can answer a page their own browser showed, and then it works.
                    return Err(match (via, e.page()) {
                        (Via::User, Some(page)) => NeedsUser {
                            url: page,
                            site: host.to_owned(),
                            text,
                        }
                        .into(),
                        _ => anyhow::Error::msg(text),
                    });
                }
            }
        }
        let e = refused.expect("every plan has a browser, and only a refusal goes on");
        self.tell_user(url, &e, Via::Dedicated).await;
        Err(match (self.mode, self.browser.unreachable()) {
            (Mode::Dedicated, _) => anyhow::anyhow!(
                "{e:#} ssoxy-webtools runs with `--devtools dedicated`, so it does not try the \
                 user's own browser, where {host} may answer."
            ),
            (_, Some(why)) => anyhow::anyhow!(
                "{e:#} ssoxy can load {host} in the user's own browser instead: {why}"
            ),
            _ => e.into(),
        })
    }

    /// Tells the user, once per site and run, that `url` needs them: a captcha, a sign-in or a
    /// consent page that ssoxy never answers for them. A line on stderr and a desktop
    /// notification. With `--show-challenges`, a page their own browser showed opens there in a
    /// tab of its own for them to answer; the sentence that says so for the agent, if it did.
    async fn tell_user(&self, url: &Url, e: &Refusal, via: Via) -> Option<String> {
        if !matches!(
            e,
            Refusal::Challenge { .. } | Refusal::SignIn { .. } | Refusal::Consent { .. }
        ) || !lock(&self.told).insert(url.host_str().unwrap_or_default().to_owned())
        {
            return None;
        }
        ssoxy_core::notify::tell("needs you", &format!("{e:#}"));
        // Only the user's own browser has a window to show it in, and only a real refusal opens
        // one: never a page that answered.
        if !(self.show_challenges && via == Via::User) {
            return None;
        }
        let shown = self.browser.show(url).await;
        Some(match shown {
            Ok(()) => "ssoxy opened it in a tab of the user's browser for them to answer                        themselves; once they have, try again."
                .to_owned(),
            Err(e) => format!("ssoxy could not open it in the user's browser: {e:#}"),
        })
    }

    /// Copies the user's cookies for `url` into ssoxy's profile, from their running browser
    /// through the cookie method they set up, once per site and run. Whether it copied any.
    async fn seed(&self, url: &Url) -> bool {
        let Some(source) = self.cookies.clone() else {
            return false;
        };
        if !lock(&self.seeded).insert(url.host_str().unwrap_or_default().to_owned()) {
            return false;
        }
        let target = url.clone();
        let Ok(Ok(found)) = tokio::task::spawn_blocking(move || source.load(&target)).await else {
            return false;
        };
        !found.cookies.is_empty() && self.browser.seed(found.cookies).await.is_ok()
    }

    /// The browsers to try for `host`, in order.
    fn plan(&self, host: &str, backend: Backend) -> Vec<Via> {
        let user = self.mode == Mode::Auto && self.browser.unreachable().is_none();
        match (self.mode, backend) {
            (Mode::Dedicated, _) | (Mode::Auto, Backend::Dedicated) => vec![Via::Dedicated],
            (Mode::Running, _) | (Mode::Auto, Backend::User) => vec![Via::User],
            (Mode::Auto, Backend::Auto) if !user => vec![Via::Dedicated],
            (Mode::Auto, Backend::Auto) if self.memory.get(host) == Some(Via::User) => {
                vec![Via::User, Via::Dedicated]
            }
            (Mode::Auto, Backend::Auto) => vec![Via::Dedicated, Via::User],
        }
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
        let r = self.rendered(&url, extract).await?;
        let total = r.doc.markdown.chars().count();
        let (content, next) = markdown::window(&r.doc.markdown, start_index, max_length.max(1));
        Ok(Fetched {
            url: r.url.to_string(),
            title: r.doc.title.clone(),
            content: content.to_owned(),
            start_index,
            next_start_index: next,
            total_length: total,
            products: r.products.clone(),
        })
    }

    async fn rendered(&self, url: &Url, extract: Extract) -> Result<Arc<Rendered>> {
        let key = (url.to_string(), extract);
        if let Some((at, r)) = lock(&self.pages).get(&key)
            && at.elapsed() < CACHE
        {
            return Ok(r.clone());
        }
        let (doc, page) = self
            .visit(url, Load::default(), Backend::Auto, |p| {
                if p.content_type.starts_with("application/pdf") {
                    return (None, true);
                }
                let doc = markdown::convert(&p.html, &p.url, extract);
                let found = doc.markdown.chars().count() > 1500;
                (Some(doc), found)
            })
            .await?;
        let Some(doc) = doc else {
            bail!("{url} is a PDF, which ssoxy-webtools cannot read yet");
        };
        if matches!(page.status, 404 | 410) {
            bail!("{url} does not exist (HTTP {})", page.status);
        }
        let (products, listed) = sites::described(&page);
        let r = Arc::new(Rendered {
            products: items::products(products, page.host()),
            listed: items::hits(listed),
            url: page.url,
            doc,
        });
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
        pages.insert(key, (Instant::now(), r.clone()));
        Ok(r)
    }

    /// Searches one site with its own search: a `site` definition called `site`, or else the
    /// site at that domain or URL through its OpenSearch description.
    pub async fn search_site(&self, site: &str, query: &str, page: u32) -> Result<SiteSearched> {
        if let Some(s) = self.sites.of(Kind::Site).find(|s| s.id == site) {
            let url = s.url(query, page)?;
            let (items, ..) = self.read(s, &url, query).await?;
            return Ok(SiteSearched {
                site: s.id.clone(),
                url: url.into(),
                results: items::hits(items),
                products: Vec::new(),
                content: None,
            });
        }
        let home = home(site)?;
        let template = self.opensearch(&home).await?;
        let url = opensearch_url(&template, query, page)?;
        let r = self.rendered(&url, Extract::Auto).await?;
        let structured = !(r.listed.is_empty() && r.products.is_empty());
        Ok(SiteSearched {
            site: home.host_str().unwrap_or_default().to_owned(),
            url: r.url.to_string(),
            results: r.listed.clone(),
            products: r.products.clone(),
            content: (!structured)
                .then(|| markdown::window(&r.doc.markdown, 0, 20_000).0.to_owned()),
        })
    }

    /// The search URL template `home`'s site describes in its OpenSearch description, linked
    /// from its home page (`<link rel="search" type="application/opensearchdescription+xml">`).
    async fn opensearch(&self, home: &Url) -> Result<String> {
        let host = home.host_str().unwrap_or_default().to_owned();
        if let Some(t) = lock(&self.searches).get(&host) {
            return Ok(t.clone());
        }
        let load = Load {
            linked: Some(OPENSEARCH.into()),
            ..Load::default()
        };
        let ((), page) = self
            .visit(home, load, Backend::Auto, |_| ((), true))
            .await?;
        let link = opensearch_link(&page).with_context(|| {
            format!(
                "{host} does not describe its search (no OpenSearch link on {}). Describe it \
                     as a `site` in ssoxy's sites folder (docs/webtools.md), or use `search` with \
                     `site:{host}` in the query.",
                page.url
            )
        })?;
        // The page fetches it: a browser tab would download the file, and Wikipedia, for one,
        // turns plain HTTP clients away (403).
        let description = page.linked.as_deref().unwrap_or_default();
        let template = opensearch_template(description)
            .with_context(|| format!("{link} has no search URL for web pages"))?;
        lock(&self.searches).insert(host, template.clone());
        Ok(template)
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
            anyhow::Ok((
                *s,
                url,
                got.map(|(items, ..)| items::products(items, &s.id)),
            ))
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
        let (items, mut about, at) = self.read(source, &url, store).await?;
        let offers = items::offers(items);
        if offers.is_empty() {
            bail!(
                "{} lists no cashback for `{store}` ({}). The store may have none, or another \
                 name there: write it as the site does, such as \"Mercado Livre\" or \"Magazine \
                 Luiza\".",
                source.name,
                at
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
        if !self.products.is_empty() {
            out += "\n\n---\nProducts on this page:\n\n";
            out += &products_markdown(&self.products);
        }
        out
    }
}

impl SiteSearched {
    pub fn markdown(&self) -> String {
        let mut out = format!("Results from {} ({}):\n", self.site, self.url);
        for (i, h) in self.results.iter().enumerate() {
            out += &format!("\n{}. [{}]({})", i + 1, h.title, h.url);
            if let Some(s) = &h.snippet {
                out += &format!("\n   {s}");
            }
        }
        if !self.products.is_empty() {
            out += "\n";
            out += &products_markdown(&self.products);
        }
        if let Some(c) = &self.content {
            out += &format!("\n{c}");
        }
        out
    }
}

impl Shopped {
    pub fn markdown(&self) -> String {
        let mut out = products_markdown(&self.products);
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

/// Products as a numbered list, one line each.
fn products_markdown(products: &[Product]) -> String {
    let mut out = String::new();
    for (i, p) in products.iter().enumerate() {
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
    out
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

/// A captcha, sign-in or consent page in the user's own browser: they can answer it there, and
/// then the page loads. The MCP server asks its host to open `url` for them.
#[derive(Debug)]
pub struct NeedsUser {
    /// The page that needs them.
    pub url: Url,
    pub site: String,
    /// What the agent reads.
    pub text: String,
}

impl std::fmt::Display for NeedsUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::error::Error for NeedsUser {}

/// Whether `e` is a refusal that the user's own browser may not get: a captcha, a sign-in or
/// consent page, a plain no. A rate limit is not: the user's browser would only add to it.
fn switches(e: &Refusal) -> bool {
    !matches!(e, Refusal::RateLimited { .. })
}

/// The home page of `site`, given as a domain or a URL.
fn home(site: &str) -> Result<Url> {
    let url = match Url::parse(site) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u,
        _ => Url::parse(&format!("https://{site}/"))
            .ok()
            .filter(|u| u.host_str().is_some_and(|h| h.contains('.')))
            .with_context(|| format!("`{site}` is neither a defined site nor a domain"))?,
    };
    Ok(url.join("/")?)
}

/// The link to a site's OpenSearch description.
const OPENSEARCH: &str = "link[rel~=search][type='application/opensearchdescription+xml'][href]";

/// Where `page` links its OpenSearch description.
fn opensearch_link(page: &Page) -> Option<Url> {
    let doc = dom_query::Document::from(page.html.as_str());
    let href = doc.select(OPENSEARCH).attr("href")?;
    page.url.join(&href).ok()
}

/// The search URL template for web pages in an OpenSearch description.
fn opensearch_template(xml: &str) -> Option<String> {
    let doc = dom_query::Document::from(xml);
    let url = doc.select("url[template]");
    let html = url.nodes().iter().find(|u| {
        u.attr("type")
            .is_some_and(|t| t.contains("html") && !t.contains("suggest"))
    })?;
    html.attr("template").map(|t| t.to_string())
}

/// An OpenSearch URL template filled in: `{searchTerms}` with the query, `{startPage}` with the
/// page, and optional parameters (`{count?}`) left empty.
fn opensearch_url(template: &str, query: &str, page: u32) -> Result<Url> {
    let terms: String = url::form_urlencoded::byte_serialize(query.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let close = open
            + rest[open..]
                .find('}')
                .context("an unclosed `{` in the template")?;
        out.push_str(&rest[..open]);
        let name = &rest[open + 1..close];
        let name = name.rsplit(':').next().unwrap_or(name);
        match name.trim_end_matches('?') {
            "searchTerms" => out.push_str(&terms),
            "startPage" => out.push_str(&page.to_string()),
            "inputEncoding" | "outputEncoding" => out.push_str("UTF-8"),
            "language" => out.push('*'),
            _ if name.ends_with('?') => {}
            other => bail!("the site's search needs `{other}`, which ssoxy cannot fill"),
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Ok(Url::parse(&out)?)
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
    use crate::page::Page;

    /// Serves saved pages by host, from ssoxy's profile or the user's browser, and notes each
    /// load.
    #[derive(Default)]
    struct Fake {
        pages: HashMap<&'static str, Page>,
        /// What the user's browser shows, where it differs.
        theirs: HashMap<&'static str, Page>,
        /// Why the user's browser cannot be reached; reachable when `None`.
        unreachable: Option<String>,
        /// What ssoxy's profile shows once the user's cookies are in it.
        seeded: HashMap<&'static str, Page>,
        /// How many cookies were copied into ssoxy's profile.
        cookies: Mutex<usize>,
        /// Pages opened for the user to answer.
        shown: Mutex<Vec<String>>,
        loads: Mutex<Vec<(String, Via)>>,
    }

    impl Browse for Fake {
        async fn open(&self, url: &Url, load: Load) -> Result<Page> {
            let host = url.host_str().unwrap_or_default();
            lock(&self.loads).push((host.to_owned(), load.via));
            let theirs = match load.via {
                Via::User => self.theirs.get(host),
                Via::Dedicated if *lock(&self.cookies) > 0 => self.seeded.get(host),
                Via::Dedicated => None,
            };
            let mut page = theirs
                .or(self.pages.get(host))
                .cloned()
                .with_context(|| format!("no page for {host}"))?;
            if page.url.as_str() == "about:blank" {
                page.url = url.clone();
            }
            Ok(page)
        }

        fn unreachable(&self) -> Option<String> {
            self.unreachable.clone()
        }

        async fn seed(&self, cookies: Vec<ssoxy_core::cookie::Cookie>) -> Result<()> {
            *lock(&self.cookies) += cookies.len();
            Ok(())
        }

        async fn show(&self, url: &Url) -> Result<()> {
            lock(&self.shown).push(url.to_string());
            Ok(())
        }
    }

    /// The user's session, as the extension method would read it from their browser.
    struct Session;

    impl CookieSource for Session {
        fn load(&self, target: &Url) -> Result<ssoxy_core::cookie::Found> {
            Ok(ssoxy_core::cookie::Found {
                profile: "Default".into(),
                cookies: vec![ssoxy_core::cookie::Cookie {
                    name: "ssid".into(),
                    value: "not-a-real-session".into(),
                    domain: format!(".{}", target.host_str().unwrap()),
                    path: "/".into(),
                    secure: true,
                    http_only: true,
                    expires: None,
                    partition_key: None,
                }],
            })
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

    fn signin() -> Page {
        fixture(
            "mercadolivre-signin.html",
            "https://www.mercadolivre.com.br/gz/account-verification?go=x",
        )
    }

    const OFF: &str = "Chrome is not accepting DevTools connections: remote debugging is off";

    fn web_with(mode: Mode, fake: Fake) -> Web<Fake> {
        Web::new(
            Arc::new(fake),
            mode,
            Sites::built_in().unwrap(),
            Memory::default(),
        )
    }

    /// ssoxy's profile only, as with `--devtools dedicated`.
    fn web(pages: Vec<(&'static str, Page)>) -> Web<Fake> {
        let fake = Fake {
            pages: pages.into_iter().collect(),
            ..Fake::default()
        };
        web_with(Mode::Dedicated, fake)
    }

    fn loads(w: &Web<Fake>) -> Vec<(String, Via)> {
        lock(&w.browser.loads).clone()
    }

    #[tokio::test]
    async fn search_falls_back_when_an_engine_refuses() {
        let fake = Fake {
            pages: [
                (
                    "www.google.com",
                    fixture(
                        "google-sorry.html",
                        "https://www.google.com/sorry/index?continue=x",
                    ),
                ),
                ("www.bing.com", fixture("bing.html", "about:blank")),
            ]
            .into(),
            ..Fake::default()
        };
        let w = web_with(Mode::Running, fake);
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
        assert!(format!("{e:#}").contains("captcha"), "{e:#}");
    }

    #[tokio::test]
    async fn shop_reports_each_store_and_sorts_by_price() {
        let w = web(vec![
            ("www.amazon.com.br", fixture("amazon.html", "about:blank")),
            (
                "www.aliexpress.com",
                fixture("aliexpress.html", "about:blank"),
            ),
            ("lista.mercadolivre.com.br", signin()),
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
        let error = ml.error.as_deref().unwrap();
        assert!(error.contains("sign-in page"), "{error}");
        assert!(error.contains("--devtools dedicated"), "{error}");
        assert!(w.shop("x", &["nope".into()], Sort::Price, 5).await.is_err());
    }

    #[tokio::test]
    async fn a_site_that_turns_ssoxy_away_moves_to_the_users_browser() {
        let fake = Fake {
            pages: [("lista.mercadolivre.com.br", signin())].into(),
            theirs: [(
                "lista.mercadolivre.com.br",
                fixture("mercadolivre.html", "about:blank"),
            )]
            .into(),
            ..Fake::default()
        };
        let w = web_with(Mode::Auto, fake);
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(got.products.len(), 2);
        let host = "lista.mercadolivre.com.br".to_owned();
        assert_eq!(
            loads(&w),
            [(host.clone(), Via::Dedicated), (host.clone(), Via::User)]
        );
        // Remembered: straight to the user's browser.
        w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(loads(&w)[2], (host, Via::User));
    }

    #[tokio::test]
    async fn a_sign_in_wall_takes_the_users_session_from_their_browser() {
        let fake = Fake {
            pages: [("lista.mercadolivre.com.br", signin())].into(),
            seeded: [(
                "lista.mercadolivre.com.br",
                fixture("mercadolivre.html", "about:blank"),
            )]
            .into(),
            unreachable: Some(OFF.into()),
            ..Fake::default()
        };
        let w = web_with(Mode::Auto, fake).with_cookies(Arc::new(Session));
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("ssd", &ml, Sort::Relevance, 5).await.unwrap();
        assert_eq!(got.products.len(), 2);
        assert_eq!(*lock(&w.browser.cookies), 1);
        let host = "lista.mercadolivre.com.br".to_owned();
        assert_eq!(
            loads(&w),
            [(host.clone(), Via::Dedicated), (host, Via::Dedicated)]
        );
    }

    #[tokio::test]
    async fn a_captcha_in_the_users_browser_opens_there_only_when_asked() {
        let sorry = || {
            fixture(
                "google-sorry.html",
                "https://www.google.com/sorry/index?continue=x",
            )
        };
        for show in [false, true] {
            let fake = Fake {
                pages: [("www.google.com", sorry())].into(),
                ..Fake::default()
            };
            let w = web_with(Mode::Running, fake).showing_challenges(show);
            let e = w.search("x", Some("google"), 1).await.err().unwrap();
            let needs = e.downcast_ref::<NeedsUser>().unwrap();
            assert_eq!(needs.url.path(), "/sorry/index");
            let e = format!("{e:#}");
            assert!(e.contains("captcha"), "{e}");
            assert_eq!(e.contains("opened it in a tab"), show, "{e}");
            // Once per site and run.
            w.search("y", Some("google"), 1).await.err().unwrap();
            assert_eq!(lock(&w.browser.shown).len(), usize::from(show));
        }
        // A page that answered never opens.
        let fake = Fake {
            pages: [("www.bing.com", fixture("bing.html", "about:blank"))].into(),
            ..Fake::default()
        };
        let w = web_with(Mode::Running, fake).showing_challenges(true);
        w.search("x", Some("bing"), 1).await.unwrap();
        assert!(lock(&w.browser.shown).is_empty());
    }

    #[tokio::test]
    async fn sites_that_need_the_users_browser_get_it() {
        let fake = Fake {
            pages: [(
                "www.google.com",
                fixture("google-shopping.html", "about:blank"),
            )]
            .into(),
            ..Fake::default()
        };
        let w = web_with(Mode::Auto, fake);
        let gs = ["google_shopping".to_owned()];
        let got = w.shop("air fryer", &gs, Sort::Relevance, 5).await.unwrap();
        assert_eq!(got.products.len(), 5);
        assert_eq!(loads(&w), [("www.google.com".to_owned(), Via::User)]);
    }

    #[tokio::test]
    async fn without_the_users_browser_errors_say_how_to_reach_it() {
        let fake = Fake {
            pages: [("lista.mercadolivre.com.br", signin())].into(),
            unreachable: Some(OFF.into()),
            ..Fake::default()
        };
        let w = web_with(Mode::Auto, fake);
        // Left out unless named, and then never loaded in ssoxy's profile.
        let got = w.shop("x", &[], Sort::Relevance, 5).await.unwrap();
        assert!(got.stores.iter().all(|s| s.store != "google_shopping"));
        let gs = ["google_shopping".to_owned()];
        let e = w.shop("x", &gs, Sort::Relevance, 5).await.err().unwrap();
        let e = format!("{e:#}");
        assert!(e.contains("turns automated browsers away"), "{e}");
        assert!(e.ends_with(OFF), "{e}");
        // A refusal in ssoxy's profile says how to use the user's browser instead.
        let ml = ["mercadolivre".to_owned()];
        let got = w.shop("x", &ml, Sort::Relevance, 5).await.err().unwrap();
        let e = format!("{got:#}");
        assert!(e.contains("sign-in page"), "{e}");
        assert!(e.contains("in the user's own browser instead"), "{e}");
        assert!(loads(&w).iter().all(|(_, via)| *via == Via::Dedicated));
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
        assert_eq!(loads(&w).len(), 1);
        assert!(
            w.fetch("file:///etc/passwd", Extract::Auto, 0, 10)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn dedicated_mode_leaves_out_sites_that_need_the_users_browser() {
        let w = web(vec![("www.bing.com", fixture("bing.html", "about:blank"))]);
        let s = w.search("rust html to markdown", None, 1).await.unwrap();
        assert_eq!((s.engine.as_str(), s.skipped.len()), ("bing", 0));
        let got = w.shop("x", &[], Sort::Relevance, 5).await.unwrap();
        assert!(got.stores.iter().all(|s| s.store != "google_shopping"));
        // Named, it is tried.
        assert!(w.search("x", Some("google"), 1).await.is_err());
        // Bing, three stores, then Google.
        assert_eq!(loads(&w).len(), 5);
    }

    #[tokio::test]
    async fn fetch_reads_the_products_a_store_page_describes() {
        let html = r#"<html><head><script type="application/ld+json">{"@type": "Product",
            "name": "Kettle", "offers": {"price": 99.9, "priceCurrency": "BRL"}}</script></head>
            <body><article><h1>Kettle</h1><p>Boils water.</p></article></body></html>"#;
        let w = web(vec![(
            "store.test",
            Page::from_html("https://store.test/p/kettle", html),
        )]);
        let got = w
            .fetch("https://store.test/p/kettle", Extract::Auto, 0, 1000)
            .await
            .unwrap();
        let p = &got.products[0];
        assert_eq!((p.title.as_str(), p.price), ("Kettle", Some(99.9)));
        assert_eq!(p.store, "store.test");
        // No URL of its own: the page it is on.
        assert_eq!(p.url, "https://store.test/p/kettle");
    }

    #[tokio::test]
    async fn search_site_uses_a_defined_site() {
        let mut w = web(vec![(
            "docs.test",
            Page::from_html(
                "about:blank",
                r#"<li><a href="/a">Alpha</a><p>First</p></li><li><a href="/b">Beta</a></li>"#,
            ),
        )]);
        w.sites = Sites::parse(
            r#"{"sites": [{"id": "docs", "name": "Docs", "kind": "site",
                "url": "https://docs.test/search?q={query}", "items": "li",
                "fields": {"title": "a", "url": {"select": "a", "attr": "href"}, "snippet": "p"}}]}"#,
        )
        .unwrap();
        let got = w.search_site("docs", "alpha", 1).await.unwrap();
        assert_eq!(got.results.len(), 2);
        assert_eq!(got.results[0].url, "https://docs.test/a");
        assert_eq!(got.results[0].snippet.as_deref(), Some("First"));
    }

    #[test]
    fn reads_opensearch_descriptions() {
        let page = Page::from_html(
            "https://en.wikipedia.org/wiki/Main_Page",
            r#"<link rel="search" type="application/opensearchdescription+xml" href="/w/rest.php/v1/search" title="Wikipedia (en)">"#,
        );
        assert_eq!(
            opensearch_link(&page).unwrap().as_str(),
            "https://en.wikipedia.org/w/rest.php/v1/search"
        );
        let xml = r#"<?xml version="1.0"?><OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/">
            <Url type="application/x-suggestions+json" template="https://x.test/suggest?q={searchTerms}"/>
            <Url type="text/html" method="get" template="https://x.test/s?q={searchTerms}&amp;p={startPage?}&amp;n={count?}"/>
            </OpenSearchDescription>"#;
        let t = opensearch_template(xml).unwrap();
        assert_eq!(
            t,
            "https://x.test/s?q={searchTerms}&p={startPage?}&n={count?}"
        );
        assert_eq!(
            opensearch_url(&t, "rust & go", 2).unwrap().as_str(),
            "https://x.test/s?q=rust%20%26%20go&p=2&n="
        );
        assert!(opensearch_url("https://x.test/{geo:box}", "a", 1).is_err());
        assert_eq!(home("github.com").unwrap().as_str(), "https://github.com/");
        assert_eq!(
            home("https://en.wikipedia.org/wiki/X").unwrap().as_str(),
            "https://en.wikipedia.org/"
        );
        assert!(home("docs").is_err());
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
