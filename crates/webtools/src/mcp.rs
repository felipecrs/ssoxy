//! The MCP server: the tools over stdio. Each answers with `structuredContent` and its
//! `outputSchema`, the same JSON as text (MCP 2025-11-25), and `isError` with what to do next when
//! a site refused.
use crate::act::Acts;
use crate::items::Detail;
use crate::markdown::Extract;
use crate::tools::actions::Acting;
use crate::tools::{Cashback, Fetched, NeedsUser, Searched, Shopped, SiteSearched, Sort, Web};
use rmcp::handler::server::wrapper::{Json, Parameters};
use rmcp::model::ElicitationAction;
use rmcp::{Peer, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod actions;

pub struct Server<B: Acts + 'static> {
    web: Arc<Web<B>>,
    acting: Arc<Acting>,
    tool_router: rmcp::handler::server::router::tool::ToolRouter<Self>,
}

impl<B: Acts + 'static> Clone for Server<B> {
    fn clone(&self) -> Self {
        Server {
            web: self.web.clone(),
            acting: self.acting.clone(),
            tool_router: self.tool_router.clone(),
        }
    }
}

#[derive(Deserialize, JsonSchema)]
pub struct SearchArgs {
    /// What to search for, as you would type it into the engine.
    pub query: String,
    /// `google`, `bing`, `duckduckgo`, or another engine the user defined. Leave it out to try
    /// the default engines in turn until one answers.
    pub engine: Option<String>,
    /// The results page, from 1.
    #[serde(default = "one")]
    pub page: u32,
}

#[derive(Deserialize, JsonSchema)]
pub struct FetchArgs {
    /// The http or https URL of the page.
    pub url: String,
    /// `auto` keeps the main content (an article's text) when the page has one, else the whole
    /// page without menus; `page` always keeps the whole page.
    #[serde(default)]
    pub extract: Extract,
    /// Start at this character, to read on from `next_start_index` of the last call.
    #[serde(default)]
    pub start_index: usize,
    /// The most characters to return.
    #[serde(default = "max_length")]
    pub max_length: usize,
}

#[derive(Deserialize, JsonSchema)]
pub struct ProductArgs {
    /// The product, as you would search for it in a store: "ssd nvme 1tb", "air fryer 5l".
    pub query: String,
    /// Stores to search: `mercadolivre`, `amazon`, `aliexpress`, `google_shopping`, or another
    /// store the user defined. Leave it out to search the default stores.
    #[serde(default)]
    pub stores: Vec<String>,
    /// `relevance` (each store's order, taking turns) or `price` (cheapest first).
    #[serde(default)]
    pub sort: Sort,
    /// The most products from each store.
    #[serde(default = "per_store")]
    pub per_store: usize,
    /// `brief`: title, price, store, URL, rating, reviews. `full` adds seller, units sold,
    /// shipping and installments.
    #[serde(default)]
    pub detail: Detail,
}

#[derive(Deserialize, JsonSchema)]
pub struct SiteArgs {
    /// The site: its domain (`en.wikipedia.org`, `github.com`) or URL, or the id of a site the
    /// user defined.
    pub site: String,
    /// What to search for on it.
    pub query: String,
    /// The results page, from 1.
    #[serde(default = "one")]
    pub page: u32,
}

#[derive(Deserialize, JsonSchema)]
pub struct CashbackArgs {
    /// The store, by the name people know it: "Mercado Livre", "Amazon", "Magazine Luiza".
    pub store: String,
}

fn one() -> u32 {
    1
}
fn max_length() -> usize {
    10_000
}
fn per_store() -> usize {
    5
}

/// The answer, or the error with what to do about it, as `isError` text.
fn answer<T>(got: anyhow::Result<T>) -> Result<Json<T>, String> {
    got.map(Json).map_err(|e| format!("{e:#}"))
}

/// How long the host's question about a page that needs the user stays open.
const ANSWER_WITHIN: Duration = Duration::from_secs(300);

/// Runs `call`. When a page in the user's own browser needs them (a captcha, a sign-in) and the
/// host opens URLs for its user (URL elicitation, MCP 2025-11-25), asks the host to open it, so
/// they answer it themselves, and once they say they have, runs `call` once more.
async fn asking<T, F: Future<Output = anyhow::Result<T>>>(
    peer: &Peer<RoleServer>,
    call: impl Fn() -> F,
) -> Result<Json<T>, String> {
    let got = call().await;
    let Some(needs) = got
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<NeedsUser>())
    else {
        return answer(got);
    };
    let id = format!(
        "ssoxy-webtools-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let message = format!(
        "{} needs you to answer a page in your browser (a captcha, sign-in or consent page). \
         ssoxy never answers one for you. Open it, answer it, then accept to try again.",
        needs.site
    );
    let asked = peer
        .elicit_url_with_timeout(message, needs.url.clone(), id, Some(ANSWER_WITHIN))
        .await;
    match asked {
        Ok(ElicitationAction::Accept) => answer(call().await),
        // Declined, or a host that cannot ask: the agent reads what happened.
        _ => answer(got),
    }
}

#[tool_router]
impl<B: Acts + 'static> Server<B> {
    pub fn new(web: Web<B>, acting: Acting) -> Self {
        Server {
            web: Arc::new(web),
            acting: Arc::new(acting),
            tool_router: Self::tool_router() + Self::action_router(),
        }
    }

    #[tool(
        description = "Search the web with Google, Bing or DuckDuckGo, in a real browser. \
                       Returns each result's title, URL and snippet.",
        annotations(
            title = "Web search",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn search(
        &self,
        peer: Peer<RoleServer>,
        Parameters(a): Parameters<SearchArgs>,
    ) -> Result<Json<Searched>, String> {
        asking(&peer, || {
            self.web
                .search(&a.query, a.engine.as_deref(), a.page.max(1))
        })
        .await
    }

    #[tool(
        description = "Read a web page as Markdown, loaded and rendered by a real browser, with \
                       the sign-ins of the profile ssoxy uses. Long pages come in parts: call again with \
                       `start_index` set to the last answer's `next_start_index`. A store's product \
                       page also gives its products' price, rating and seller.",
        annotations(
            title = "Fetch a page",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn fetch(
        &self,
        peer: Peer<RoleServer>,
        Parameters(a): Parameters<FetchArgs>,
    ) -> Result<Json<Fetched>, String> {
        asking(&peer, || {
            self.web
                .fetch(&a.url, a.extract, a.start_index, a.max_length)
        })
        .await
    }

    #[tool(
        description = "Search stores for a product and compare offers: Mercado Livre, Amazon \
                       Brazil, AliExpress and Google Shopping, side by side. Each product has its \
                       title, price, store, URL and, where the store shows them, rating, reviews, \
                       units sold, shipping and installments.",
        annotations(
            title = "Product search",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn search_products(
        &self,
        Parameters(a): Parameters<ProductArgs>,
    ) -> Result<Json<Shopped>, String> {
        let got = self
            .web
            .shop(&a.query, &a.stores, a.sort, a.per_store.max(1))
            .await
            .map(|s| s.at(a.detail));
        answer(got)
    }

    #[tool(
        description = "Search one website with its own search box: any site that describes its \
                       search (OpenSearch), such as most wikis, or a site the user defined. \
                       Returns its results, its products when it is a store, or else the results \
                       page as Markdown.",
        annotations(
            title = "Search a site",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn search_site(
        &self,
        peer: Peer<RoleServer>,
        Parameters(a): Parameters<SiteArgs>,
    ) -> Result<Json<SiteSearched>, String> {
        asking(&peer, || {
            self.web.search_site(&a.site, &a.query, a.page.max(1))
        })
        .await
    }

    #[tool(
        description = "What each cashback site (Méliuz, Cuponomia, Inter, ...) and points program \
                       (Livelo, Esfera, Smiles, ...) pays at a store in Brazil, best first, from \
                       CompareMania.",
        annotations(
            title = "Cashback rates",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        )
    )]
    async fn cashback(
        &self,
        Parameters(a): Parameters<CashbackArgs>,
    ) -> Result<Json<Cashback>, String> {
        answer(self.web.cashback(&a.store).await)
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "ssoxy-webtools",
    instructions = "Web tools that load pages in a real browser: ssoxy's own profile of the \
                    user's browser, or the user's running browser. Pages load at a person's pace, \
                    a few seconds each. When a site shows a captcha or a sign-in page, the tool \
                    says so and what to do; ssoxy never solves captchas. Search for pages with \
                    `search`, read one with `fetch`, search inside one website with \
                    `search_site`, compare products across stores with `search_products`, and \
                    check cashback with `cashback`. To act for the user on a site (claim a free \
                    game, turn on cashback), find the action with `list_actions` and run it with \
                    `run_action`: the user confirms each run themselves."
)]
impl<B: Acts + 'static> ServerHandler for Server<B> {}
