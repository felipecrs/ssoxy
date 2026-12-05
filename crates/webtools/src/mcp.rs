//! The MCP server: the tools over stdio. Each answers with `structuredContent` and its
//! `outputSchema`, the same JSON as text (MCP 2025-11-25). A failed call answers `isError` with
//! `{"error": Failure}` the same way, which the output schemas also describe.
use crate::browser::Browse;
use crate::failure::Failure;
use crate::items::Detail;
use crate::markdown::Extract;
use crate::sites::Kind;
use crate::tools::{
    ASK, Ask, Cashback, Fetched, PROGRESS, Progress, Searched, Shopped, SiteSearched, Sort, Stayed,
    Web,
};
use rmcp::handler::server::tool::schema_for_output;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ElicitRequestParams, ElicitationAction, ElicitationSchema, Icon, JsonObject,
    ProgressNotificationParam,
};
use rmcp::service::{ElicitationMode, RequestContext};
use rmcp::{Peer, RoleServer, ServerHandler, prompt_handler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

mod prompts;

pub struct Server<B: Browse + 'static> {
    web: Arc<Web<B>>,
    tool_router: rmcp::handler::server::router::tool::ToolRouter<Self>,
}

impl<B: Browse + 'static> Clone for Server<B> {
    fn clone(&self) -> Self {
        Server {
            web: self.web.clone(),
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
    #[schemars(range(min = 1))]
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
    /// `relevance` (each store's order, taking turns) or `price` (cheapest first, by the PIX
    /// price where a store shows one).
    #[serde(default)]
    pub sort: Sort,
    /// The most products from each store, of its first results page.
    #[serde(default = "per_store")]
    #[schemars(range(min = 1))]
    pub per_store: usize,
    /// `brief`: title, price, store, URL, rating, reviews. `full` adds seller, brand, units
    /// sold, shipping and installments.
    #[serde(default)]
    pub detail: Detail,
}

#[derive(Deserialize, JsonSchema)]
pub struct StayArgs {
    /// Where: a city, a neighborhood or a landmark, as you would name it to a travel site
    /// ("Belo Horizonte", "Savassi, Belo Horizonte").
    pub place: String,
    /// The first night, as yyyy-mm-dd: today or later.
    pub checkin: String,
    /// The day you leave, as yyyy-mm-dd: after `checkin`.
    pub checkout: String,
    /// How many adults. Leave it out for each site's own default (Google Hotels: 2); a site
    /// whose address can't say it prices for its default all the same, and says so.
    #[schemars(range(min = 1, max = 20))]
    pub adults: Option<u8>,
    /// Lodging sites to search, by the ids in this tool's description. Leave it out to search
    /// the default ones.
    #[serde(default)]
    pub sites: Vec<String>,
    /// `relevance` (each site's order, taking turns) or `price` (cheapest night first).
    #[serde(default)]
    pub sort: Sort,
    /// The most places from each site, of its first results page: those with a price first.
    #[serde(default = "per_site")]
    #[schemars(range(min = 1))]
    pub per_site: usize,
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
pub const PER_SITE: usize = 10;
fn per_site() -> usize {
    PER_SITE
}
/// The adults a site prices for when the agent names none: the most common default.
pub const ADULTS: u8 = 2;

/// How long the host's question about a page that needs the user stays open.
const ASK_WITHIN: Duration = Duration::from_secs(300);

/// Asks the user through the MCP host, with a form that has nothing to fill: accepting says they
/// will answer the page. It doesn't say they have: the tool watches the page for that.
struct Host(Peer<RoleServer>);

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
) -> CallToolResult {
    // On the heap: in a debug build, `search_site`'s future, moved through the blocks below,
    // overflowed a tokio worker's 2 MiB stack.
    let call = Box::pin(call);
    let cancelled = cx.ct.clone();
    let call = async {
        tokio::select! {
            got = call => got,
            () = cancelled.cancelled() => Err(anyhow::anyhow!("cancelled")),
        }
    };
    let token = cx.meta.get_progress_token();
    let peer = cx.peer.clone();
    let call = async {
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
    };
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

/// What a tool answers for `got`: its JSON as [`crate::tools::netted`] cuts it, or its
/// `{"error": Failure}`, cut too; the tool's `output_schema` describes both.
fn answer<T: serde::Serialize>(got: anyhow::Result<T>) -> CallToolResult {
    match got.and_then(|got| crate::tools::netted(&got)) {
        Ok(got) => CallToolResult::structured(got),
        Err(e) => CallToolResult::structured_error(crate::tools::netted_failure(&e)),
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
impl<B: Browse + 'static> Server<B> {
    pub fn new(web: Web<B>) -> Self {
        let mut tool_router = Self::tool_router();
        // Name the sites this run reads, which the user's catalog may change.
        let sites = web.sites();
        let described = [
            (
                "search",
                format!(
                    "Search the web in a real browser, with {} by default. Engines (`engine`): \
                     {}. Returns each result's title, URL and snippet. For products and prices, \
                     use `search_products`.",
                    sites.names(Kind::Search),
                    sites.ids(Kind::Search)
                ),
            ),
            (
                "search_products",
                format!(
                    "Search stores for a product and compare offers side by side: {} by \
                     default. Stores (`stores`): {}. Reads each store's first results page.",
                    sites.names(Kind::Shop),
                    sites.ids(Kind::Shop)
                ),
            ),
            (
                "search_stays",
                format!(
                    "Search hotels and other places to stay for a trip's dates, with each                      night's price, the total, provider, stars and rating: {} by default.                      Lodging sites (`sites`): {}. Reads each site's first results page.",
                    sites.names(Kind::Stay),
                    sites.ids(Kind::Stay)
                ),
            ),
            (
                "search_site",
                format!(
                    "Search one website with its own search box: any site that describes its \
                     search (OpenSearch), such as most wikis, or a site the user defined. \
                     Returns its results, its products when it is a store, or else the start of \
                     the results page as Markdown. The stores of `search_products` ({}) are \
                     searched there, and the engines of `search` ({}) there.",
                    sites.ids(Kind::Shop),
                    sites.ids(Kind::Search)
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
            let output = attr.output_schema.take().map(|s| or_failure(&s));
            attr.output_schema = output.map(|s| Arc::new(lean(&s)));
        }
        Server {
            web: Arc::new(web),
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
        output_schema = schema_for_output::<Searched>(),
        // A magnifier.
        icons = glyph(r#"<circle cx="11" cy="11" r="7"/><path d="m20 20-4-4"/>"#)
    )]
    async fn search(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<SearchArgs>,
    ) -> CallToolResult {
        let call = self
            .web
            .search(&a.query, a.engine.as_deref(), a.page.max(1));
        run(cx, call).await
    }

    #[tool(
        description = "Read a web page as Markdown, loaded and rendered by a real browser. Long \
                       pages come in parts: call again with `start_index` set to the last \
                       answer's `next_start_index`. On a store's product page, `products` gives \
                       its price and availability, when the page describes them.",
        annotations(
            title = "Fetch a page",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<Fetched>(),
        // A page.
        icons = glyph(r#"<path d="M6 2h9l5 5v15H6z"/><path d="M14 2v6h6M9 13h8M9 17h8"/>"#)
    )]
    async fn fetch(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<FetchArgs>,
    ) -> CallToolResult {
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
        output_schema = schema_for_output::<Shopped>(),
        // A cart.
        icons = glyph(r#"<circle cx="9" cy="20" r="1.5"/><circle cx="18" cy="20" r="1.5"/><path d="M2 3h3l3 12h11l2-8H6.5"/>"#)
    )]
    async fn search_products(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<ProductArgs>,
    ) -> CallToolResult {
        let failed = AtomicBool::new(false);
        let call = async {
            let shopped = self
                .web
                .shop(&a.query, &a.stores, a.sort, a.per_store)
                .await?;
            failed.store(shopped.failed(), Ordering::Relaxed);
            Ok(shopped.at(a.detail))
        };
        let mut got = run(cx, call).await;
        // Every store failed: still their answers, flagged as an error the agent can act on.
        // MCP 2025-11-25 ("Tools": "Error Handling", "Output Schema") lets a result carry both.
        if failed.into_inner() {
            got.is_error = Some(true);
        }
        got
    }

    #[tool(
        description = "Search hotels and other places to stay for a trip's dates.",
        annotations(
            title = "Hotel search",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<Stayed>(),
        // A bed.
        icons = glyph(r#"<path d="M3 6v13M3 14h18v5M21 14v-2a3 3 0 0 0-3-3h-8v5"/><circle cx="6.5" cy="11" r="1.5"/>"#)
    )]
    async fn search_stays(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<StayArgs>,
    ) -> CallToolResult {
        let failed = AtomicBool::new(false);
        let call = async {
            let trip = crate::tools::trip(&a.checkin, &a.checkout, a.adults.unwrap_or(ADULTS))?;
            let named = a.adults.is_some();
            let stayed = (self.web)
                .stays(&a.place, &trip, named, &a.sites, a.sort, a.per_site)
                .await?;
            failed.store(stayed.failed(), Ordering::Relaxed);
            Ok(stayed)
        };
        let mut got = run(cx, call).await;
        // Every site failed: still their answers, flagged as an error, as `search_products` does.
        if failed.into_inner() {
            got.is_error = Some(true);
        }
        got
    }

    #[tool(
        description = "Search one website with its own search box.",
        annotations(
            title = "Search a site",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<SiteSearched>(),
        // A globe.
        icons = glyph(r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18"/>"#)
    )]
    async fn search_site(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<SiteArgs>,
    ) -> CallToolResult {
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
        output_schema = schema_for_output::<Cashback>(),
        // A coin.
        icons = glyph(r#"<circle cx="12" cy="12" r="9"/><path d="M15 9h-4a2 2 0 0 0 0 4h2a2 2 0 0 1 0 4H9M12 6v2M12 16v2"/>"#)
    )]
    async fn cashback(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<CashbackArgs>,
    ) -> CallToolResult {
        run(cx, self.web.cashback(&a.store)).await
    }
}

/// What every agent hears first. mcpproxy, for one, doesn't pass it on in its `retrieve_tools`
/// mode: each tool's description says which tool to use too.
const INSTRUCTIONS: &str = "Web tools that load pages in a real browser: ssoxy's own profile of \
    the user's browser, or the user's running browser. Pages load at a person's pace, a few \
    seconds each. Find pages with `search` and read one with `fetch`, which also gives a store \
    product page's `products`. Compare a product's prices across stores with `search_products`, \
    not `search`, and hotels for a trip's dates with `search_stays`. Search inside one website \
    with `search_site`: the stores and engines of the other tools are searched there instead. \
    Check what cashback sites pay at a store with \
    `cashback`. When a site shows a captcha or a sign-in page in the user's browser, a tool may \
    ask the user to answer it there and wait for them; ssoxy never solves captchas. A failed call \
    answers `isError` with an `error` object: branch on its `code`, do what its `agent` says, \
    ask the user what its `user` says, and leave its `site` alone for `retry_after_s` seconds.";

#[tool_handler(router = self.tool_router)]
#[prompt_handler]
impl<B: Browse + 'static> ServerHandler for Server<B> {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        let tools = rmcp::model::ServerCapabilities::builder()
            .enable_tools()
            .enable_prompts()
            .enable_completions()
            .build();
        let server = rmcp::model::Implementation::new("ssoxy-webtools", env!("CARGO_PKG_VERSION"))
            .with_icons(vec![icon(include_str!("../../../docs/web-store/icon.svg"))]);
        rmcp::model::ServerConfig::new(tools)
            .with_server_info(server)
            .with_instructions(INSTRUCTIONS)
    }

    async fn complete(
        &self,
        request: rmcp::model::CompleteRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CompleteResult, rmcp::ErrorData> {
        Ok(self.completions(&request))
    }
}

/// An SVG as an icon (SEP-973): a `data:` URI, so a host shows it without fetching anything.
fn icon(svg: &str) -> Icon {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(svg);
    Icon::new(format!("data:image/svg+xml;base64,{data}"))
        .with_mime_type("image/svg+xml")
        .with_sizes(vec!["any".into()])
}

/// A tool's icon: a line glyph of `paths` in the server icon's blue.
fn glyph(paths: &str) -> Vec<Icon> {
    let open = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="#1d4ed8" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"##;
    vec![icon(&format!("{open}{paths}</svg>"))]
}

/// `schema`, a tool's answer, that also takes a failed call's: `{"error": Failure}` instead of
/// the answer's own required fields.
fn or_failure(schema: &JsonObject) -> JsonObject {
    let mut failure = (*schema_for_output::<Failure>()).clone();
    let mut out = schema.clone();
    let mut defs = match out.remove("$defs") {
        Some(Value::Object(d)) => d,
        _ => Default::default(),
    };
    if let Some(Value::Object(d)) = failure.remove("$defs") {
        defs.extend(d);
    }
    defs.insert("Failure".into(), Value::Object(failure));
    out.insert("$defs".into(), Value::Object(defs));
    if let Some(Value::Object(p)) = out.get_mut("properties") {
        p.insert(
            "error".into(),
            serde_json::json!({ "$ref": "#/$defs/Failure" }),
        );
    }
    let required = out
        .remove("required")
        .unwrap_or_else(|| serde_json::json!([]));
    out.insert(
        "anyOf".into(),
        serde_json::json!([{ "required": required }, { "required": ["error"] }]),
    );
    out
}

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
        let server = Server::new(web);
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
    fn a_failure_answers_one_object_the_schemas_describe() {
        use crate::failure::Code;
        let failed = Failure::new(Code::RateLimited, "slow down").site("a.test");
        let got = answer::<()>(Err(failed.into()));
        assert_eq!(got.is_error, Some(true));
        let json = got.structured_content.unwrap();
        assert_eq!(json["error"]["code"], "rate_limited");
        assert_eq!(json["error"]["site"], "a.test");
        // The same JSON as text.
        let text = got.content[0].as_text().unwrap().text.clone();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json);
        let server = Server::new(crate::tools::tests::web(Vec::new()));
        for tool in server.tool_router.list_all() {
            let schema = Value::Object((*tool.output_schema.unwrap()).clone());
            assert_eq!(
                schema["properties"]["error"]["$ref"], "#/$defs/Failure",
                "{}",
                tool.name
            );
            assert_eq!(schema["anyOf"][1]["required"][0], "error");
            assert!(schema["$defs"]["Failure"]["properties"]["code"].is_object());
            // The answer's own fields are required in the other branch.
            assert!(schema["anyOf"][0]["required"].as_array().unwrap().len() > 1);
        }
    }

    #[test]
    fn tools_come_in_a_fixed_order_with_icons_and_pointers_to_each_other() {
        let server = Server::new(crate::tools::tests::web(Vec::new()));
        let tools = server.tool_router.list_all();
        let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(
            names,
            [
                "cashback",
                "fetch",
                "search",
                "search_products",
                "search_site",
                "search_stays"
            ]
        );
        assert!(
            tools
                .iter()
                .all(|t| t.icons.as_ref().is_some_and(|i| i.len() == 1))
        );
        let described = |name: &str| {
            let t = tools.iter().find(|t| t.name == name).unwrap();
            t.description.as_deref().unwrap().to_owned()
        };
        assert!(described("search").contains("use `search_products`"));
        assert!(described("search_site").contains("`mercadolivre`"));
        assert!(described("fetch").contains("`products` gives"));
        assert!(described("search_stays").contains("`google_hotels`"));
        let fetch = tools.iter().find(|t| t.name == "fetch").unwrap();
        assert_eq!(fetch.input_schema["properties"]["max_length"]["minimum"], 1);
        let shop = tools.iter().find(|t| t.name == "search_products").unwrap();
        assert_eq!(shop.input_schema["properties"]["per_store"]["minimum"], 1);
        let stays = tools.iter().find(|t| t.name == "search_stays").unwrap();
        assert_eq!(stays.input_schema["properties"]["per_site"]["minimum"], 1);
        let info = server.get_info();
        assert!(info.server_info.icons.is_some());
        let said = info.instructions.unwrap();
        for name in names {
            assert!(said.contains(&format!("`{name}`")), "{name}");
        }
        assert!(said.contains("`retry_after_s`"));
    }

    #[test]
    fn every_tool_answers_its_result_cut() {
        use crate::tools::tests::{long_results, longest};
        fn check<T: serde::Serialize>(got: T) {
            let answer = answer(Ok(got));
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
