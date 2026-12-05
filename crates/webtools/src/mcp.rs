//! The MCP server: the tools over stdio. Each answers with `structuredContent` and its
//! `outputSchema`, the same JSON as text (MCP 2025-11-25). A failed call answers `isError` with
//! `{"error": Failure}` the same way, which the output schemas also describe.
use crate::act::Acts;
use crate::failure::Failure;
use crate::items::Detail;
use crate::markdown::Extract;
use crate::signin::Desk;
use crate::sites::Kind;
use crate::tools::actions::Acting;
use crate::tools::{
    ASK, Allow, Ask, Cashback, Fetched, NeedsUser, PROGRESS, Progress, Searched, Shopped,
    SiteSearched, Sort, Stayed, Web,
};
use rmcp::handler::server::tool::schema_for_output;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ElicitRequestParams, ElicitResult, ElicitationAction, ElicitationSchema,
    EnumSchema, ErrorData, Icon, JsonObject, ProgressNotificationParam,
};
use rmcp::service::{ElicitationMode, RequestContext};
use rmcp::{Peer, RoleServer, ServerHandler, prompt_handler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

mod actions;
mod prompts;
mod tasks;

pub struct Server<B: Acts + 'static> {
    web: Arc<Web<B>>,
    acting: Arc<Acting>,
    /// The windows that let the user sign in while this runs.
    desk: Arc<Desk<B>>,
    /// The calls that turned into tasks: see [`tasks`].
    tasks: rmcp::task_manager::TaskManager,
    tool_router: rmcp::handler::server::router::tool::ToolRouter<Self>,
}

impl<B: Acts + 'static> Clone for Server<B> {
    fn clone(&self) -> Self {
        Server {
            web: self.web.clone(),
            acting: self.acting.clone(),
            desk: self.desk.clone(),
            tasks: self.tasks.clone(),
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
    /// How many adults, 1 to 20; 2 when left out. A site whose address can't take it (Google
    /// Hotels) prices for its own number, and says so when you name another.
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
    /// The store: its id in the catalog (`mercadolivre`), or its name as the cashback site
    /// writes it ("Magazine Luiza").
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
/// The adults a trip is for when the agent names none: the most common default.
pub const ADULTS: u8 = 2;

/// How long the host's question about a page that needs the user stays open.
const ASK_WITHIN: Duration = Duration::from_secs(300);

/// Asks the user through the MCP host, with a form that has nothing to fill: accepting says they
/// will answer the page. It doesn't say they have: the tool watches the page for that. In a
/// call that may turn into a task, the question goes through the task.
struct Host(Peer<RoleServer>, Option<Arc<tasks::Handoff>>);

impl Host {
    /// Asks `text` with the form `schema`: the answer, if one comes within [`ASK_WITHIN`].
    async fn elicit(&self, text: &str, schema: ElicitationSchema) -> Option<ElicitResult> {
        let params = ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: text.to_owned(),
            requested_schema: schema,
        };
        match &self.1 {
            // A question that timed out stays in the task's `inputRequests` until the call ends.
            // TODO: remove once https://github.com/modelcontextprotocol/rust-sdk/issues/1579 is fixed and released
            Some(task) => tokio::time::timeout(ASK_WITHIN, task.elicit(text, params))
                .await
                .ok()
                .flatten(),
            None => self
                .0
                .create_elicitation_with_timeout(params, Some(ASK_WITHIN))
                .await
                .ok(),
        }
    }
}

impl Ask for Host {
    fn ask<'a>(&'a self, text: &'a str) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async move {
            let asked = self
                .elicit(text, ElicitationSchema::new(Default::default()))
                .await;
            matches!(asked, Some(r) if r.action == ElicitationAction::Accept)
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
            match self.elicit(text, schema).await {
                Some(r) if r.action == ElicitationAction::Accept => {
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
/// the host cancels the request. In a call that may turn into a task, its first wait turns it
/// into one, its waits are the task's status, and its owner stops it ([`tasks`]). When a page in
/// ssoxy's own profile needed the user and the call `failed` for it, `desk` lets them answer it
/// in a window: through the host's URL elicitation (`-32042`) when it has one, else at once.
async fn run<B: Acts + 'static, T: serde::Serialize>(
    desk: &Arc<Desk<B>>,
    cx: RequestContext<RoleServer>,
    call: impl Future<Output = anyhow::Result<T>>,
    failed: impl Fn(&T) -> bool,
) -> Result<CallToolResult, ErrorData> {
    // On the heap: in a debug build, `search_site`'s future, moved through the blocks below,
    // overflowed a tokio worker's 2 MiB stack.
    let call = Box::pin(call);
    let task = tasks::TASK.try_with(Arc::clone).ok();
    let cancelled = cx.ct.clone();
    let call = async {
        if task.is_some() {
            return call.await;
        }
        tokio::select! {
            got = call => got,
            () = cancelled.cancelled() => Err(anyhow::anyhow!("cancelled")),
        }
    };
    let token = cx.meta.get_progress_token();
    let peer = cx.peer.clone();
    let call = async {
        if let Some(task) = task.clone() {
            let wait: Progress = Arc::new(move |what: &str| task.wait(what));
            return PROGRESS.scope(wait, call).await;
        }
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
    // In a task, only questions, which go through it: a 2026-07-28 host names its modes in each
    // request, and takes no `-32042` (URL mode now asks with `input_required`, a change `desk`
    // doesn't follow). An `elicitation` that names no mode means form.
    let modes = match &task {
        Some(_) => (cx.client_capabilities().and_then(|c| c.elicitation))
            .filter(|e| e.form.is_some() || e.url.is_none())
            .map(|_| HashSet::from([ElicitationMode::Form]))
            .unwrap_or_default(),
        None => cx.peer.supported_elicitation_modes(),
    };
    let call = async {
        match modes.contains(&ElicitationMode::Form) {
            true => {
                let host = Arc::new(Host(cx.peer.clone(), task.clone())) as Arc<dyn Ask>;
                ASK.scope(host, call).await
            }
            false => call.await,
        }
    };
    let (got, needs) = crate::tools::needing_user(call).await;
    let failed = got.as_ref().map_or(true, &failed);
    // shortcut: one window per call, for its first page that needed the user; a call that met
    // two such sites gets the second's on its retry.
    let Some(needs) = needs.into_iter().next() else {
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
    if modes.contains(&ElicitationMode::Url) {
        return Err(desk.ask(needs, cx.peer).await);
    }
    let (agent, user) = desk.open_now(needs);
    Ok(answer(got, true, Some(Help { site, agent, user })))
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
                    "Search hotels and other places to stay for a trip's dates, with each \
                     night's price, the total, stars and rating: {} by default. An ad for a place \
                     the results don't list comes without a price, and names its provider. \
                     Lodging sites (`sites`): {}. Reads each site's first results page.",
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
            let output = attr.output_schema.take().map(|s| or_failure(&s));
            attr.output_schema = output.map(|s| Arc::new(lean(&s)));
        }
        let web = Arc::new(web);
        Server {
            acting: Arc::new(acting),
            desk: Desk::new(web.clone()),
            web,
            tasks: Default::default(),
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
    ) -> Result<CallToolResult, ErrorData> {
        let call = async {
            let trip = crate::tools::trip(&a.checkin, &a.checkout, a.adults.unwrap_or(ADULTS))?;
            let named = a.adults.is_some();
            (self.web)
                .stays(&a.place, &trip, named, &a.sites, a.sort, a.per_site)
                .await
        };
        // Every site failed: still their answers, flagged as an error, as `search_products` does.
        run(&self.desk, cx, call, Stayed::failed).await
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
    not `search`, and hotels for a trip's dates with `search_stays`. Search inside one website \
    with `search_site`: the stores and engines of the other tools are searched there instead. \
    Check what cashback sites pay at a store with `cashback`. To act for the user on a site \
    (claim a free game, turn on cashback), call `list_actions` with `site` to see what is open \
    and run it with `run_action`: it changes the user's accounts and always asks them first. \
    When a site shows a captcha or a sign-in page in the user's browser, a tool may \
    ask the user to answer it there and wait for them; ssoxy never solves captchas. A failed call \
    answers `isError` with an `error` object: branch on its `code`, do what its `agent` says, \
    ask the user what its `user` says, and leave its `site` alone for `retry_after_s` seconds.";

#[tool_handler(router = self.tool_router)]
#[prompt_handler]
impl<B: Acts + 'static> ServerHandler for Server<B> {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        let tools = rmcp::model::ServerCapabilities::builder()
            .enable_tools()
            .enable_prompts()
            .enable_completions()
            .enable_tasks()
            .build();
        let server = rmcp::model::Implementation::new("ssoxy-webtools", env!("CARGO_PKG_VERSION"))
            .with_icons(vec![icon(include_str!("../../../docs/web-store/icon.svg"))]);
        rmcp::model::ServerConfig::new(tools)
            .with_server_info(server)
            .with_instructions(INSTRUCTIONS)
    }

    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, ErrorData> {
        if context
            .client_capabilities()
            .is_some_and(|c| c.supports_tasks())
        {
            return self.tasked(request, context).await;
        }
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        self.tool_router.call(call).await
    }

    async fn get_task(
        &self,
        request: rmcp::model::GetTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::GetTaskResult, ErrorData> {
        let task = self.tasks.get_task(&request.task_id)?;
        Ok(rmcp::model::GetTaskResult::new(task))
    }

    async fn update_task(
        &self,
        request: rmcp::model::UpdateTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        (self.tasks).update_task(&request.task_id, request.input_responses)
    }

    async fn cancel_task(
        &self,
        request: rmcp::model::CancelTaskParams,
        _: RequestContext<RoleServer>,
    ) -> Result<(), ErrorData> {
        self.tasks.cancel_task(&request.task_id)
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

    /// A host on the other end of an in-memory stdio: it says `line`s and hears them.
    pub(super) struct TestHost {
        to: tokio::io::DuplexStream,
        from: tokio::io::Lines<tokio::io::BufReader<tokio::io::DuplexStream>>,
        /// What a 2026-07-28 host names in each request; none for one that initializes.
        meta: Option<Value>,
        id: u64,
    }

    impl TestHost {
        fn serve<B: Acts + 'static>(server: Server<B>, meta: Option<Value>) -> TestHost {
            use rmcp::ServiceExt as _;
            use tokio::io::AsyncBufReadExt as _;
            let (to, server_in) = tokio::io::duplex(1 << 20);
            let (server_out, from) = tokio::io::duplex(1 << 20);
            tokio::spawn(async move {
                let running = server.serve((server_in, server_out)).await.unwrap();
                let _ = running.waiting().await;
            });
            let from = tokio::io::BufReader::new(from).lines();
            TestHost {
                to,
                from,
                meta,
                id: 0,
            }
        }

        /// Starts `server` for a 2026-07-28 host, which names its version and `capabilities` in
        /// each request, as Claude Code does.
        pub(super) fn current<B: Acts + 'static>(
            server: Server<B>,
            capabilities: Value,
        ) -> TestHost {
            let meta = serde_json::json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
                "io.modelcontextprotocol/clientCapabilities": capabilities,
            });
            TestHost::serve(server, Some(meta))
        }

        /// Sends request `method` with `params`: its id.
        pub(super) async fn send(&mut self, method: &str, mut params: Value) -> u64 {
            self.id += 1;
            if let Some(meta) = &self.meta {
                params["_meta"] = meta.clone();
            }
            let id = self.id;
            let request = serde_json::json!({
                "jsonrpc": "2.0", "id": id, "method": method, "params": params
            });
            self.say(request).await;
            id
        }

        /// Request `method` with `params`: its result, or its error.
        pub(super) async fn ask(&mut self, method: &str, params: Value) -> Value {
            let id = self.send(method, params).await;
            let v = self.hear(|v| v["id"] == id).await;
            v.get("result").unwrap_or(&v).clone()
        }

        pub(super) async fn notify(&mut self, method: &str, params: Value) {
            self.say(serde_json::json!({ "jsonrpc": "2.0", "method": method, "params": params }))
                .await;
        }

        /// Starts `server` and initializes it as a host with these elicitation `capabilities`.
        async fn start<B: Acts + 'static>(server: Server<B>, elicitation: Value) -> TestHost {
            let mut host = TestHost::serve(server, None);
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
            self.say(serde_json::json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": "search_products",
                            "arguments": { "query": "ssd", "stores": ["mercadolivre"] } }
            }))
            .await;
            self.hear(|v| v["id"] == id).await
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
        let server = Server::new(
            crate::tools::tests::walled_web(),
            Acting::new(std::env::temp_dir().join("ssoxy-unused-actions.jsonl")),
        );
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
    async fn every_elicitation_for_a_site_hears_when_its_one_window_ends() {
        let server = Server::new(
            crate::tools::tests::walled_web(),
            Acting::new(std::env::temp_dir().join("ssoxy-unused-actions.jsonl")),
        );
        let web = server.web.clone();
        let gate = crate::tools::tests::gate(&web);
        let mut host = TestHost::start(server, serde_json::json!({ "url": {} })).await;
        let mut asked = Vec::new();
        for call in [1, 2] {
            let refused = host.shop(call).await;
            let elicitation = &refused["error"]["data"]["elicitations"][0];
            let page = url::Url::parse(elicitation["url"].as_str().unwrap()).unwrap();
            let id = elicitation["elicitationId"].as_str().unwrap().to_owned();
            asked.push((id, page.port().unwrap(), page.path().to_owned()));
        }
        let held = gate.lock().await;
        for (_, port, path) in &asked {
            let (status, body) = get(*port, path, &format!("Host: 127.0.0.1:{port}\r\n")).await;
            assert_eq!(status, 200, "{body}");
        }
        drop(held);
        let mut heard = Vec::new();
        for _ in &asked {
            let done = host
                .hear(|v| v["method"] == "notifications/elicitation/complete")
                .await;
            heard.push(done["params"]["elicitationId"].as_str().unwrap().to_owned());
        }
        heard.sort();
        let mut ids: Vec<_> = asked.into_iter().map(|(id, ..)| id).collect();
        ids.sort();
        assert_eq!(heard, ids);
        assert_eq!(crate::tools::tests::windows(&web).len(), 1);
    }

    #[tokio::test]
    async fn a_host_without_url_elicitation_gets_the_window_at_once() {
        let server = Server::new(
            crate::tools::tests::walled_web(),
            Acting::new(std::env::temp_dir().join("ssoxy-unused-actions.jsonl")),
        );
        let web = server.web.clone();
        let mut host = TestHost::start(server, serde_json::json!({ "form": {} })).await;
        let refused = host.shop(1).await;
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
        for _ in 0..100 {
            if !crate::tools::tests::windows(&web).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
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
        let server = Server::new(
            crate::tools::tests::web(Vec::new()),
            Acting::new(std::env::temp_dir().join("ssoxy-unused-actions.jsonl")),
        );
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
            assert!(
                !schema["anyOf"][0]["required"]
                    .as_array()
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn tools_come_in_a_fixed_order_with_icons_and_pointers_to_each_other() {
        let server = Server::new(
            crate::tools::tests::web(Vec::new()),
            Acting::new(std::env::temp_dir().join("ssoxy-unused-actions.jsonl")),
        );
        let tools = server.tool_router.list_all();
        let names: Vec<_> = tools.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(
            names,
            [
                "cashback",
                "fetch",
                "list_actions",
                "run_action",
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
        assert!(described("list_actions").contains("with `run_action`"));
        assert!(described("run_action").contains("from `list_actions`"));
        assert!(described("search_stays").contains("`google_hotels`"));
        // A string continued without its `\` keeps the next line's indent.
        for t in &tools {
            assert!(!described(&t.name).contains("  "), "{}", t.name);
        }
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
        // Every line break is a `\` continuation: no run of spaces from the source's indent.
        assert!(!said.contains("  "), "{said}");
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
