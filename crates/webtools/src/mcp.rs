//! The MCP server: the tools over stdio. Each answers with `structuredContent` and its
//! `outputSchema`, the same JSON as text (MCP 2025-11-25), and `isError` with what to do next when
//! a site refused.
use crate::act::Acts;
use crate::items::Detail;
use crate::markdown::Extract;
use crate::sites::Kind;
use crate::tools::actions::Acting;
use crate::tools::{
    ASK, Ask, Cashback, Fetched, PROGRESS, Progress, Searched, Shopped, SiteSearched, Sort, Web,
};
use rmcp::handler::server::tool::schema_for_output;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ElicitRequestParams, ElicitationAction, ElicitationSchema,
    ProgressNotificationParam,
};
use rmcp::service::{ElicitationMode, RequestContext};
use rmcp::{Peer, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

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
    /// An engine's id, from this tool's description. Leave it out to try the default engines in
    /// turn until one answers.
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
    /// Stores to search, by the ids in this tool's description. Leave it out to search the
    /// default stores.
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
    /// Ten results per page, from 1.
    #[serde(default = "one")]
    pub page: u32,
}

#[derive(Deserialize, JsonSchema)]
pub struct CashbackArgs {
    /// The store, by the name people know it, as the cashback site writes it.
    pub store: String,
}

fn one() -> u32 {
    1
}
/// The reference fetch MCP server's default.
pub const MAX_LENGTH: usize = 5_000;
fn max_length() -> usize {
    MAX_LENGTH
}
pub const PER_STORE: usize = 5;
fn per_store() -> usize {
    PER_STORE
}

/// How long the host's question about a page that needs the user stays open.
const ASK_WITHIN: Duration = Duration::from_secs(300);

/// Asks the user through the MCP host, with a form that has nothing to fill: accepting says they
/// will answer the page. It doesn't say they have: the tool watches the page for that.
pub(super) struct Host(pub(super) Peer<RoleServer>);

impl Ask for Host {
    fn ask<'a>(&'a self, text: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            let params = ElicitRequestParams::FormElicitationParams {
                meta: None,
                message: text.to_owned(),
                requested_schema: ElicitationSchema::new(Default::default()),
            };
            let asked = self
                .0
                .create_elicitation_with_timeout(params, Some(ASK_WITHIN))
                .await;
            matches!(asked, Ok(r) if r.action == ElicitationAction::Accept)
        })
    }
}

/// Runs `call` for the request `cx`: it may ask the user through the host when the host can
/// (form elicitation), reports its waits when the host sent a progress token, and it stops when
/// the host cancels the request.
async fn run<T: serde::Serialize>(
    cx: RequestContext<RoleServer>,
    call: impl Future<Output = anyhow::Result<T>>,
) -> Result<CallToolResult, String> {
    let cancelled = cx.ct.clone();
    // On the heap: moved through the wrappers below, a tool's future overflowed a 2 MB stack in
    // debug builds, `search`'s included.
    let call = Box::pin(call);
    let call = async {
        tokio::select! {
            got = call => got,
            () = cancelled.cancelled() => Err(anyhow::anyhow!("cancelled")),
        }
    };
    let call = progressed(&cx, call);
    let can_ask = cx
        .peer
        .supported_elicitation_modes()
        .contains(&ElicitationMode::Form);
    let got = match can_ask {
        true => {
            ASK.scope(Arc::new(Host(cx.peer)) as Arc<dyn Ask>, call)
                .await
        }
        false => call.await,
    };
    answer(got)
}

/// What a tool answers for `got`: its JSON as [`crate::tools::netted`] cuts it, which the tool's
/// `output_schema` describes, or its error, cut too.
fn answer<T: serde::Serialize>(got: anyhow::Result<T>) -> Result<CallToolResult, String> {
    match got.and_then(|got| crate::tools::netted(&got)) {
        Ok(got) => Ok(CallToolResult::structured(got)),
        Err(e) => Err(crate::tools::netted_error(&e)),
    }
}

/// Runs `call` for the request `cx`, reporting its waits as progress when the host sent a
/// progress token, and nothing once it is done.
fn progressed<T, F: Future<Output = T>>(
    cx: &RequestContext<RoleServer>,
    call: F,
) -> impl Future<Output = T> + use<T, F> {
    let token = cx.meta.get_progress_token();
    let peer = cx.peer.clone();
    async move {
        let Some(token) = token else {
            return call.await;
        };
        let send = |count: u32, what: String| {
            let param =
                ProgressNotificationParam::new(token.clone(), f64::from(count)).with_message(what);
            let peer = peer.clone();
            async move {
                let _ = peer.notify_progress(param).await;
            }
        };
        reported(call, send).await
    }
}

/// Runs `call` with [`PROGRESS`] sending what it reports through `send`, numbered from 1 and in
/// order, so the host's count only goes up. Nothing goes out once `call` is done: MCP stops
/// progress notifications at the response (2025-11-25, "Progress").
async fn reported<T, S: Future<Output = ()>>(
    call: impl Future<Output = T>,
    send: impl Fn(u32, String) -> S,
) -> T {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let progress: Progress = Arc::new(move |what: &str| {
        let _ = tx.send(what.to_owned());
    });
    let call = PROGRESS.scope(progress, call);
    tokio::pin!(call);
    let mut count = 0;
    loop {
        tokio::select! {
            biased;
            got = &mut call => {
                // What the call reported before it ended goes out before its answer.
                while let Ok(what) = rx.try_recv() {
                    count += 1;
                    send(count, what).await;
                }
                return got;
            }
            Some(what) = rx.recv() => {
                count += 1;
                send(count, what).await;
            }
        }
    }
}

#[tool_router]
impl<B: Acts + 'static> Server<B> {
    pub fn new(web: Web<B>, acting: Acting) -> Self {
        let mut tool_router = Self::tool_router() + Self::action_router();
        // Name the sites this run reads, which the user's catalog may change.
        let sites = web.sites();
        let described = [
            (
                "search",
                format!(
                    "Search the web in a real browser, with {} by default. Engines (`engine`): \
                     {}. Returns each result's title, URL and snippet.",
                    sites.names(Kind::Search),
                    sites.ids(Kind::Search)
                ),
            ),
            (
                "search_products",
                format!(
                    "Search stores for a product and compare offers side by side: {} by \
                     default. Stores (`stores`): {}.",
                    sites.names(Kind::Shop),
                    sites.ids(Kind::Shop)
                ),
            ),
            (
                "cashback",
                format!(
                    "What each cashback site and points program pays at a store, best first, \
                     from {}.",
                    sites.names(Kind::Cashback)
                ),
            ),
            ("list_actions", actions::describe(sites)),
        ];
        for (name, text) in described {
            if let Some(route) = tool_router.map.get_mut(name) {
                route.attr.description = Some(text.into());
            }
        }
        // Every agent reads these schemas on every turn: keep what tells it something.
        for route in tool_router.map.values_mut() {
            let attr = &mut route.attr;
            attr.input_schema = Arc::new(lean(attr.input_schema.as_ref()));
            attr.output_schema = attr.output_schema.take().map(|s| Arc::new(lean(&s)));
        }
        Server {
            web: Arc::new(web),
            acting: Arc::new(acting),
            tool_router,
        }
    }

    #[tool(
        description = "Search the web in a real browser.",
        annotations(
            title = "Web search",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<Searched>()
    )]
    async fn search(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<SearchArgs>,
    ) -> Result<CallToolResult, String> {
        let call = self
            .web
            .search(&a.query, a.engine.as_deref(), a.page.max(1));
        run(cx, call).await
    }

    #[tool(
        description = "Read a web page as Markdown, loaded and rendered by a real browser. Long \
                       pages come in parts: call again with `start_index` set to the last \
                       answer's `next_start_index`. A store's product page also gives its \
                       products' price, rating and seller.",
        annotations(
            title = "Fetch a page",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<Fetched>()
    )]
    async fn fetch(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<FetchArgs>,
    ) -> Result<CallToolResult, String> {
        let call = self
            .web
            .fetch(&a.url, a.extract, a.start_index, a.max_length);
        run(cx, call).await
    }

    #[tool(
        description = "Search stores for a product and compare offers side by side.",
        annotations(
            title = "Product search",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<Shopped>()
    )]
    async fn search_products(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<ProductArgs>,
    ) -> Result<CallToolResult, String> {
        let failed = AtomicBool::new(false);
        let call = async {
            let shopped = self
                .web
                .shop(&a.query, &a.stores, a.sort, a.per_store.max(1))
                .await?;
            failed.store(shopped.failed(), Ordering::Relaxed);
            Ok(shopped.at(a.detail))
        };
        let mut got = run(cx, call).await?;
        // Every store failed: still their answers, flagged as an error the agent can act on.
        // MCP 2025-11-25 ("Tools": "Error Handling", "Output Schema") lets a result carry both.
        got.is_error = Some(failed.into_inner());
        Ok(got)
    }

    #[tool(
        description = "Search one website with its own search box: any site that describes its \
                       search (OpenSearch), such as most wikis, or a site the user defined. \
                       Returns its results, its products when it is a store, or else the start \
                       of the results page as Markdown.",
        annotations(
            title = "Search a site",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<SiteSearched>()
    )]
    async fn search_site(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<SiteArgs>,
    ) -> Result<CallToolResult, String> {
        let call = self.web.search_site(&a.site, &a.query, a.page.max(1));
        run(cx, call).await
    }

    #[tool(
        description = "What each cashback site and points program pays at a store.",
        annotations(
            title = "Cashback rates",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<Cashback>()
    )]
    async fn cashback(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<CashbackArgs>,
    ) -> Result<CallToolResult, String> {
        run(cx, self.web.cashback(&a.store)).await
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "ssoxy-webtools",
    instructions = "Web tools that load pages in a real browser: ssoxy's own profile of the \
                    user's browser, or the user's running browser. Pages load at a person's pace, \
                    a few seconds each. When a site shows a captcha or a sign-in page in the \
                    user's browser, the tool may ask the user to answer it there and wait for \
                    them; else it says what happened and what to do. ssoxy never solves \
                    captchas. Search for pages with `search`, read one with `fetch`, search \
                    inside one website with `search_site`, compare products across stores with \
                    `search_products`, and check cashback with `cashback`. To act for the user \
                    on a site (claim a free game, turn on cashback), find the action with \
                    `list_actions` and run it with `run_action`: the user confirms each run \
                    themselves."
)]
impl<B: Acts + 'static> ServerHandler for Server<B> {}

/// `schema` without what an agent gets nothing from: `$schema`, number `format`s (`uint`,
/// `double`) and the descriptions of a choice's values, which the argument's own describes.
fn lean(schema: &rmcp::model::JsonObject) -> rmcp::model::JsonObject {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(o) => {
                o.remove("$schema");
                o.remove("format");
                if let Some(Value::Array(choices)) = o.get_mut("oneOf") {
                    for c in choices.iter_mut().filter_map(Value::as_object_mut) {
                        c.remove("description");
                    }
                    o.remove("description");
                }
                o.values_mut().for_each(walk);
            }
            Value::Array(all) => all.iter_mut().for_each(walk),
            _ => {}
        }
    }
    let mut v = Value::Object(schema.clone());
    walk(&mut v);
    match v {
        Value::Object(o) => o,
        _ => unreachable!("an object stays one"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test(start_paused = true)]
    async fn progress_counts_up_and_ends_with_the_call() {
        let sent = Mutex::new(Vec::new());
        let kept: Mutex<Option<Progress>> = Mutex::default();
        let call = async {
            let report = PROGRESS.with(Arc::clone);
            report("a");
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            report("b");
            report("c");
            *kept.lock().unwrap() = Some(report);
            "done"
        };
        let send = |count: u32, what: String| {
            sent.lock().unwrap().push((count, what));
            async {}
        };
        assert_eq!(reported(call, send).await, "done");
        let numbered = [(1, "a".to_owned()), (2, "b".into()), (3, "c".into())];
        assert_eq!(*sent.lock().unwrap(), numbered);
        // A sender kept past the call reaches nobody.
        (kept.lock().unwrap().as_ref().unwrap())("late");
        tokio::task::yield_now().await;
        assert_eq!(*sent.lock().unwrap(), numbered);
    }

    #[test]
    fn tool_descriptions_name_the_loaded_sites() {
        let web = crate::tools::tests::web(Vec::new());
        let server = Server::new(
            web,
            Acting::new(std::env::temp_dir().join("ssoxy-unused-actions.jsonl")),
        );
        let tools = server.tool_router.list_all();
        let search = tools.iter().find(|t| t.name == "search").unwrap();
        let text = search.description.as_deref().unwrap();
        assert!(text.contains("Google, Bing and DuckDuckGo"), "{text}");
        let cashback = tools.iter().find(|t| t.name == "cashback").unwrap();
        assert!(
            cashback
                .description
                .as_deref()
                .unwrap()
                .contains("CompareMania"),
            "{cashback:?}"
        );
        // Lean, but every output schema stays.
        let fetch = tools.iter().find(|t| t.name == "fetch").unwrap();
        let input = serde_json::to_string(&fetch.input_schema).unwrap();
        assert!(
            !input.contains("$schema") && !input.contains("\"format\""),
            "{input}"
        );
        assert!(tools.iter().all(|t| t.output_schema.is_some()));
    }

    #[test]
    fn every_tool_answers_its_result_cut() {
        use crate::tools::tests::{long_results, longest};
        fn check<T: serde::Serialize>(got: T) {
            let answer = answer(Ok(got)).expect("the result, not an error");
            assert_eq!(answer.is_error, Some(false));
            let json = answer.structured_content.unwrap();
            // Cut to 4,000 characters and an ellipsis.
            assert_eq!(longest(&json), 4_001, "{json:.200}");
        }
        let (searched, fetched, shopped, site, cashback) = long_results();
        check(searched);
        check(fetched);
        check(shopped);
        check(site);
        check(cashback);
    }
}
