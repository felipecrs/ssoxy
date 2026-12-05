//! The MCP server: the tools over stdio. Each answers with `structuredContent` and its
//! `outputSchema`, the same JSON as text (MCP 2025-11-25). A failed call answers `isError` with
//! `{"error": Failure}` the same way, which the output schemas also describe.
use crate::browser::Browse;
use crate::failure::Failure;
use crate::items::Detail;
use crate::markdown::Extract;
use crate::signin::Desk;
use crate::sites::Kind;
use crate::tools::{
    ASK, Allow, Ask, Cashback, Fetched, NeedsUser, PROGRESS, Progress, Searched, Shopped,
    SiteSearched, Sort, Web,
};
use rmcp::handler::server::tool::schema_for_output;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ElicitRequestParams, ElicitationAction, ElicitationSchema, EnumSchema,
    ErrorData, Icon, JsonObject, ProgressNotificationParam,
};
use rmcp::service::{ElicitationMode, RequestContext};
use rmcp::{Peer, RoleServer, ServerHandler, prompt_handler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

mod prompts;

pub struct Server<B: Browse + 'static> {
    web: Arc<Web<B>>,
    /// The windows that let the user sign in while this runs.
    desk: Arc<Desk<B>>,
    tool_router: rmcp::handler::server::router::tool::ToolRouter<Self>,
}

impl<B: Browse + 'static> Clone for Server<B> {
    fn clone(&self) -> Self {
        Server {
            web: self.web.clone(),
            desk: self.desk.clone(),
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
    /// `relevance` (each store's order, taking turns) or `price` (cheapest first).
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
struct Host(Peer<RoleServer>);

impl Ask for Host {
    fn ask<'a>(&'a self, text: &'a str) -> Pin<Box<dyn Future<Output = Option<bool>> + Send + 'a>> {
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
            // A timeout or a lost host is no answer; a decline or a cancel is the user's no.
            asked.ok().map(|r| r.action == ElicitationAction::Accept)
        })
    }

    /// A form with one choice. Anything but an accepted "once" or "always" is a no.
    fn allow<'a>(&'a self, text: &'a str) -> Pin<Box<dyn Future<Output = Allow> + Send + 'a>> {
        Box::pin(async move {
            let choice = EnumSchema::builder(vec!["once".into(), "always".into(), "no".into()])
                .enum_titles(vec![
                    "Allow once".into(),
                    "Always allow".into(),
                    "No".into(),
                ])
                .map(|b| b.build());
            let Ok(schema) = choice.and_then(|choice| {
                ElicitationSchema::builder()
                    .required_enum_schema("answer", choice)
                    .build()
                    .map_err(str::to_owned)
            }) else {
                return Allow::No;
            };
            let params = ElicitRequestParams::FormElicitationParams {
                meta: None,
                message: text.to_owned(),
                requested_schema: schema,
            };
            let asked = self
                .0
                .create_elicitation_with_timeout(params, Some(ASK_WITHIN))
                .await;
            match asked {
                Ok(r) if r.action == ElicitationAction::Accept => {
                    match r.content.as_ref().and_then(|c| c["answer"].as_str()) {
                        Some("once") => Allow::Once,
                        Some("always") => Allow::Always,
                        _ => Allow::No,
                    }
                }
                _ => Allow::No,
            }
        })
    }
}

/// Runs `call` for the request `cx`: it may ask the user through the host when the host can
/// (form elicitation), reports its waits when the host sent a progress token, and it stops when
/// the host cancels the request. When a page in ssoxy's own profile needed the user and the call
/// `failed` for it, `desk` lets them answer it in a window, which opens only once they ask for
/// it: through the host's URL elicitation (`-32042`) when it has one, else its form elicitation,
/// else a link to ssoxy's page for the user.
async fn run<B: Browse + 'static, T: serde::Serialize>(
    desk: &Arc<Desk<B>>,
    cx: RequestContext<RoleServer>,
    call: impl Future<Output = anyhow::Result<T>>,
    failed: impl Fn(&T) -> bool,
) -> Result<CallToolResult, ErrorData> {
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
    let modes = cx.peer.supported_elicitation_modes();
    let call = async {
        match modes.contains(&ElicitationMode::Form) {
            true => {
                let host = Arc::new(Host(cx.peer.clone())) as Arc<dyn Ask>;
                ASK.scope(host, call).await
            }
            false => call.await,
        }
    };
    // The question about a window, if any, reports its wait like the call: within one scope, so
    // the host's count only goes up.
    let work = async {
        let (got, needs) = crate::tools::needing_user(call).await;
        let failed = got.as_ref().map_or(true, &failed);
        // shortcut: one window per call, for its first page that needed the user; a call that
        // met two such sites gets the second's on its retry.
        let needs = needs.into_iter().next();
        // A call the host stopped asks the user nothing.
        let Some(needs) = needs.filter(|_| !cx.ct.is_cancelled()) else {
            return Ok(answer(got, failed, None));
        };
        let site = needs.site.clone();
        if !failed {
            let agent = alone(&needs);
            return Ok(answer(
                got,
                false,
                Some(Help {
                    site,
                    agent,
                    user: None,
                }),
            ));
        }
        let (agent, user) = if modes.contains(&ElicitationMode::Url) {
            desk.ask(needs, cx.peer.clone()).await?
        } else {
            let host = modes
                .contains(&ElicitationMode::Form)
                .then(|| Host(cx.peer.clone()));
            desk.offer(needs, host.as_ref().map(|h| h as &dyn Ask))
                .await
        };
        Ok(answer(got, true, Some(Help { site, agent, user })))
    };
    let Some(token) = cx.meta.get_progress_token() else {
        return work.await;
    };
    let peer = cx.peer.clone();
    let send = |count: u32, what: String| {
        let param =
            ProgressNotificationParam::new(token.clone(), f64::from(count)).with_message(what);
        let peer = peer.clone();
        async move {
            let _ = peer.notify_progress(param).await;
        }
    };
    reported(work, send).await
}

/// What to do about a page of `site` in ssoxy's profile that needed the user, and what to ask
/// them.
struct Help {
    site: String,
    agent: String,
    user: Option<String>,
}

impl Help {
    /// `f`, a failure at the site, with this help in place of its own advice: the window is the
    /// way now, so no waiting out the site either.
    fn apply(&self, f: &mut Failure) {
        (f.agent, f.user, f.retry_after_s) = (Some(self.agent.clone()), self.user.clone(), None);
    }

    /// The same in every failure at the site within `json`, as each store's in a product search.
    fn apply_within(&self, json: &mut Value) {
        match json {
            Value::Object(o) => {
                if let Some(Value::Object(e)) = o.get_mut("error")
                    && e.get("site").and_then(Value::as_str) == Some(&self.site)
                {
                    e.insert("agent".into(), self.agent.clone().into());
                    match &self.user {
                        Some(user) => e.insert("user".into(), user.clone().into()),
                        None => e.remove("user"),
                    };
                    e.remove("retry_after_s");
                }
                o.values_mut().for_each(|v| self.apply_within(v));
            }
            Value::Array(a) => a.iter_mut().for_each(|v| self.apply_within(v)),
            _ => {}
        }
    }
}

/// What the agent hears about `needs` when the call has an answer all the same.
fn alone(needs: &NeedsUser) -> String {
    format!(
        "{} showed {} to ssoxy's browser: call this tool again for {} alone to have the user \
         answer it in a window of ssoxy's browser.",
        needs.site, needs.what, needs.site
    )
}

/// What a tool answers for `got`: its JSON as [`crate::tools::netted`] cuts it, or its
/// `{"error": Failure}`, cut too; the tool's `output_schema` describes both. Flagged as an error
/// when it `failed`. `more` is what to do about a page that needed the user: added to the notice
/// of an answer, and, when it failed, in place of the advice of its failures at that site.
fn answer<T: serde::Serialize>(
    got: anyhow::Result<T>,
    failed: bool,
    more: Option<Help>,
) -> CallToolResult {
    let mut got = match got.and_then(|got| crate::tools::netted(&got)) {
        Ok(mut got) => {
            if let Some(help) = more.as_ref().filter(|_| failed) {
                help.apply_within(&mut got);
            }
            if let (Some(Help { agent, user, .. }), Some(json)) = (more, got.as_object_mut()) {
                let more = match user {
                    Some(user) => format!("{agent} Ask the user: {user}"),
                    None => agent,
                };
                let notice = match json.get("notice").and_then(Value::as_str) {
                    Some(said) => format!("{said} {more}"),
                    None => more,
                };
                json.insert("notice".into(), notice.into());
            }
            CallToolResult::structured(got)
        }
        Err(e) => {
            let mut f = Failure::of(&e);
            if let Some(help) = more {
                help.apply(&mut f);
            }
            let f = serde_json::json!({ "error": f });
            CallToolResult::structured_error(crate::tools::netted(&f).unwrap_or(f))
        }
    };
    got.is_error = Some(failed);
    got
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
        let web = Arc::new(web);
        Server {
            desk: Desk::new(web.clone()),
            web,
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
    ) -> Result<CallToolResult, ErrorData> {
        let call = self
            .web
            .search(&a.query, a.engine.as_deref(), a.page.max(1));
        run(&self.desk, cx, call, |_| false).await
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
    ) -> Result<CallToolResult, ErrorData> {
        let call = self
            .web
            .fetch(&a.url, a.extract, a.start_index, a.max_length);
        run(&self.desk, cx, call, |_| false).await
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
    ) -> Result<CallToolResult, ErrorData> {
        let call = async {
            let shopped = self
                .web
                .shop(&a.query, &a.stores, a.sort, a.per_store)
                .await?;
            Ok(shopped.at(a.detail))
        };
        // Every store failed: still their answers, flagged as an error the agent can act on.
        // MCP 2025-11-25 ("Tools": "Error Handling", "Output Schema") lets a result carry both.
        run(&self.desk, cx, call, Shopped::failed).await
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
    ) -> Result<CallToolResult, ErrorData> {
        let call = self.web.search_site(&a.site, &a.query, a.page.max(1));
        run(&self.desk, cx, call, |_| false).await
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
    ) -> Result<CallToolResult, ErrorData> {
        run(&self.desk, cx, self.web.cashback(&a.store), |_| false).await
    }
}

/// What every agent hears first. mcpproxy, for one, doesn't pass it on in its `retrieve_tools`
/// mode: each tool's description says which tool to use too.
const INSTRUCTIONS: &str = "Web tools that load pages in a real browser: ssoxy's own profile of \
    the user's browser, or the user's running browser. Pages load at a person's pace, a few \
    seconds each. Find pages with `search` and read one with `fetch`, which also gives a store \
    product page's `products`. Compare a product's prices across stores with `search_products`, \
    not `search`. Search inside one website with `search_site`: the stores and engines of the \
    other tools are searched there instead. Check what cashback sites pay at a store with \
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

    /// A host on the other end of an in-memory stdio: it says `line`s and hears them.
    struct TestHost {
        to: tokio::io::DuplexStream,
        from: tokio::io::Lines<tokio::io::BufReader<tokio::io::DuplexStream>>,
    }

    impl TestHost {
        /// Starts `server` and initializes it as a host with these elicitation `capabilities`.
        async fn start<B: Browse + 'static>(server: Server<B>, elicitation: Value) -> TestHost {
            use rmcp::ServiceExt as _;
            use tokio::io::AsyncBufReadExt as _;
            let (to, server_in) = tokio::io::duplex(1 << 20);
            let (server_out, from) = tokio::io::duplex(1 << 20);
            tokio::spawn(async move {
                let running = server.serve((server_in, server_out)).await.unwrap();
                let _ = running.waiting().await;
            });
            let mut host = TestHost {
                to,
                from: tokio::io::BufReader::new(from).lines(),
            };
            host.say(serde_json::json!({
                "jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "elicitation": elicitation },
                    "clientInfo": { "name": "test", "version": "1" }
                }
            }))
            .await;
            host.hear(|v| v["id"] == 0).await;
            host.say(serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .await;
            host
        }

        async fn say(&mut self, v: Value) {
            use tokio::io::AsyncWriteExt as _;
            self.to
                .write_all(format!("{v}\n").as_bytes())
                .await
                .unwrap();
        }

        /// The first message that `is` what's awaited, within 10 s.
        async fn hear(&mut self, is: impl Fn(&Value) -> bool) -> Value {
            let wait = async {
                loop {
                    let line = self
                        .from
                        .next_line()
                        .await
                        .unwrap()
                        .expect("the server hung up");
                    let v: Value = serde_json::from_str(&line).unwrap();
                    if is(&v) {
                        return v;
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(10), wait)
                .await
                .expect("no answer")
        }

        /// Searches Mercado Livre, as call `id`, and the answer.
        async fn shop(&mut self, id: u64) -> Value {
            self.call_shop(id).await;
            self.hear(|v| v["id"] == id).await
        }

        /// Searches Mercado Livre, as call `id`, without waiting for the answer.
        async fn call_shop(&mut self, id: u64) {
            self.say(serde_json::json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": "search_products",
                            "arguments": { "query": "ssd", "stores": ["mercadolivre"] } }
            }))
            .await;
        }

        /// Answers the server's `request` with the user's `action`.
        async fn reply(&mut self, request: &Value, action: &str) {
            self.say(serde_json::json!({
                "jsonrpc": "2.0", "id": request["id"], "result": { "action": action }
            }))
            .await;
        }
    }

    /// `GET path` on 127.0.0.1:`port` with `headers`: the status and the body.
    async fn get(port: u16, path: &str, headers: &str) -> (u16, String) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let req = format!("GET {path} HTTP/1.1\r\n{headers}Connection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await.unwrap();
        let mut got = String::new();
        s.read_to_string(&mut got).await.unwrap();
        let status = got[9..12].parse().unwrap();
        (status, got)
    }

    #[tokio::test]
    async fn a_host_that_opens_urls_signs_the_user_in_through_ssoxys_page() {
        let server = Server::new(crate::tools::tests::walled_web());
        let (web, desk) = (server.web.clone(), server.desk.clone());
        let gate = crate::tools::tests::gate(&web);
        let mut host = TestHost::start(server, serde_json::json!({ "url": {} })).await;
        let ask = async |host: &mut TestHost, call| {
            let refused = host.shop(call).await;
            assert_eq!(refused["error"]["code"], -32042, "{refused}");
            let elicitation = &refused["error"]["data"]["elicitations"][0];
            assert_eq!(elicitation["mode"], "url");
            let page = url::Url::parse(elicitation["url"].as_str().unwrap()).unwrap();
            assert_eq!(page.host_str(), Some("127.0.0.1"));
            let id = elicitation["elicitationId"].as_str().unwrap().to_owned();
            (id, page.port().unwrap(), page.path().to_owned())
        };
        // An elicitation that runs out of time.
        let (_, port, path) = ask(&mut host, 1).await;
        desk.expire();
        let host_header = format!("Host: 127.0.0.1:{port}\r\n");
        // Nothing but a visit with an elicitation's secret opens the window: not a page under
        // another name (DNS rebinding), not a guess, not a page that ran out of time.
        let rebound = format!("Host: evil.example:{port}\r\n");
        assert_eq!(get(port, &path, &rebound).await.0, 400);
        let guess = format!("/sign-in/{}", "0".repeat(64));
        assert_eq!(get(port, &guess, &host_header).await.0, 404);
        assert_eq!(get(port, &path, &host_header).await.0, 410);
        assert!(crate::tools::tests::windows(&web).is_empty());
        // A fresh one: a host in a browser opens it, which says cross-site.
        let (id, _, fresh) = ask(&mut host, 2).await;
        let held = gate.lock().await;
        let browser_host = format!("{host_header}Sec-Fetch-Site: cross-site\r\n");
        let (status, body) = get(port, &fresh, &browser_host).await;
        assert_eq!(status, 200, "{body}");
        assert!(
            body.contains("ssoxy opened that browser in a window"),
            "{body}"
        );
        let (status, body) = get(port, &fresh, &host_header).await;
        assert_eq!(status, 200);
        assert!(body.contains("already opened"), "{body}");
        drop(held);
        let done = host
            .hear(|v| v["method"] == "notifications/elicitation/complete")
            .await;
        assert_eq!(done["params"]["elicitationId"], id.as_str());
        assert_eq!(crate::tools::tests::windows(&web).len(), 1);
        // The retry gets in.
        let answer = host.shop(3).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        assert_eq!(
            answer["result"]["structuredContent"]["stores"][0]["found"],
            4
        );
    }

    #[tokio::test]
    async fn a_site_gets_one_url_elicitation_at_a_time() {
        let server = Server::new(crate::tools::tests::walled_web());
        let web = server.web.clone();
        let gate = crate::tools::tests::gate(&web);
        let mut host = TestHost::start(server, serde_json::json!({ "url": {} })).await;
        let refused = host.shop(1).await;
        let elicitation = &refused["error"]["data"]["elicitations"][0];
        let page = url::Url::parse(elicitation["url"].as_str().unwrap()).unwrap();
        let id = elicitation["elicitationId"].as_str().unwrap().to_owned();
        // Another call while the link is unopened: no second link.
        let agent = |answer: &Value| {
            let error = &answer["result"]["structuredContent"]["stores"][0]["error"];
            error["agent"].as_str().unwrap_or_default().to_owned()
        };
        let second = host.shop(2).await;
        assert!(
            agent(&second).starts_with("ssoxy asked the user a moment ago, for another call"),
            "{second}"
        );
        // The user opens it; a call while the window is open joins it.
        let held = gate.lock().await;
        let port = page.port().unwrap();
        let (status, body) = get(port, page.path(), &format!("Host: 127.0.0.1:{port}\r\n")).await;
        assert_eq!(status, 200, "{body}");
        let third = host.shop(3).await;
        assert!(
            agent(&third).starts_with("A window of ssoxy's browser is open"),
            "{third}"
        );
        drop(held);
        let done = host
            .hear(|v| v["method"] == "notifications/elicitation/complete")
            .await;
        assert_eq!(done["params"]["elicitationId"], id.as_str());
        assert_eq!(crate::tools::tests::windows(&web).len(), 1);
    }

    #[tokio::test]
    async fn a_host_with_forms_asks_before_the_window() {
        let server = Server::new(crate::tools::tests::walled_web());
        let web = server.web.clone();
        let mut host = TestHost::start(server, serde_json::json!({ "form": {} })).await;
        host.call_shop(1).await;
        let question = host.hear(|v| v["method"] == "elicitation/create").await;
        let message = question["params"]["message"].as_str().unwrap();
        assert!(
            message
                .contains("Open it in a window so you can sign in to lista.mercadolivre.com.br?"),
            "{message}"
        );
        // Nothing opens while the user is asked.
        assert!(crate::tools::tests::windows(&web).is_empty());
        host.reply(&question, "accept").await;
        let refused = host.hear(|v| v["id"] == 1).await;
        let result = &refused["result"];
        assert_eq!(result["isError"], true, "{refused}");
        let notice = result["structuredContent"]["notice"].as_str().unwrap();
        assert!(
            notice.starts_with(
                "A window of ssoxy's browser is open on the user's desktop at \
                 lista.mercadolivre.com.br"
            ),
            "{notice}"
        );
        assert!(
            notice.contains("Ask the user: sign in at lista.mercadolivre.com.br in the window"),
            "{notice}"
        );
        let error = &result["structuredContent"]["stores"][0]["error"];
        assert_eq!(error["code"], "sign_in", "{error}");
        // The store's failure says what the notice says.
        let user = error["user"].as_str().unwrap_or_default();
        assert!(user.contains("in the window of ssoxy's browser"), "{error}");
        assert!(
            error["agent"]
                .as_str()
                .unwrap_or_default()
                .starts_with("A window")
        );
        assert!(
            !error.to_string().contains("ssoxy-webtools login"),
            "{error}"
        );
        assert_eq!(crate::tools::tests::windows(&web).len(), 1);
        let answer = host.shop(2).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
    }

    #[tokio::test]
    async fn a_no_from_a_host_with_forms_opens_nothing() {
        let server = Server::new(crate::tools::tests::walled_web());
        let web = server.web.clone();
        let mut host = TestHost::start(server, serde_json::json!({ "form": {} })).await;
        host.call_shop(1).await;
        let question = host.hear(|v| v["method"] == "elicitation/create").await;
        host.reply(&question, "decline").await;
        let refused = host.hear(|v| v["id"] == 1).await;
        let error = &refused["result"]["structuredContent"]["stores"][0]["error"];
        assert_eq!(error["code"], "sign_in", "{error}");
        let agent = error["agent"].as_str().unwrap_or_default();
        assert!(
            agent.starts_with("The user chose not to open a window"),
            "{agent}"
        );
        assert!(error.get("user").is_none(), "{error}");
        // The retry isn't asked again.
        let again = host.shop(2).await;
        assert_eq!(again["result"]["isError"], true, "{again}");
        assert!(crate::tools::tests::windows(&web).is_empty());
    }

    #[tokio::test]
    async fn a_host_that_cant_ask_gets_ssoxys_page_for_the_user() {
        let server = Server::new(crate::tools::tests::walled_web());
        let web = server.web.clone();
        let mut host = TestHost::start(server, Value::Null).await;
        let refused = host.shop(1).await;
        let error = &refused["result"]["structuredContent"]["stores"][0]["error"];
        assert_eq!(error["code"], "sign_in", "{error}");
        let user = error["user"].as_str().unwrap_or_default();
        let link = user
            .strip_prefix("open ")
            .and_then(|u| u.split_whitespace().next())
            .unwrap_or_else(|| panic!("{error}"));
        let page = url::Url::parse(link).unwrap();
        assert_eq!(page.host_str(), Some("127.0.0.1"));
        assert!(crate::tools::tests::windows(&web).is_empty());
        // The user opens it: the window opens, once.
        let port = page.port().unwrap();
        let host_header = format!("Host: 127.0.0.1:{port}\r\n");
        let (status, body) = get(port, page.path(), &host_header).await;
        assert_eq!(status, 200, "{body}");
        assert!(
            body.contains("ssoxy opened that browser in a window"),
            "{body}"
        );
        assert_eq!(get(port, page.path(), &host_header).await.0, 200);
        assert_eq!(crate::tools::tests::windows(&web).len(), 1);
        let answer = host.shop(2).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
    }

    #[test]
    fn a_failure_answers_one_object_the_schemas_describe() {
        use crate::failure::Code;
        let failed = Failure::new(Code::RateLimited, "slow down").site("a.test");
        let got = answer::<()>(Err(failed.into()), true, None);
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
                "search_site"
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
        let fetch = tools.iter().find(|t| t.name == "fetch").unwrap();
        assert_eq!(fetch.input_schema["properties"]["max_length"]["minimum"], 1);
        let shop = tools.iter().find(|t| t.name == "search_products").unwrap();
        assert_eq!(shop.input_schema["properties"]["per_store"]["minimum"], 1);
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
            let answer = answer(Ok(got), false, None);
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
