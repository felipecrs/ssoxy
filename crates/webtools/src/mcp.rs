//! The MCP server: the tools over stdio. Each answers with `structuredContent` and its
//! `outputSchema`, the same JSON as text (MCP 2025-11-25), and `isError` with what to do next when
//! a site refused.
use crate::browser::Browse;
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
    CallToolResult, ContentBlock, ElicitRequestParams, ElicitationAction, ElicitationSchema,
    EnumSchema, ErrorData, ProgressNotificationParam,
};
use rmcp::service::{ElicitationMode, RequestContext};
use rmcp::{Peer, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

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
/// `failed` for it, `desk` lets them answer it in a window: through the host's URL elicitation
/// (`-32042`) when it has one, else at once.
async fn run<B: Browse + 'static, T: serde::Serialize>(
    desk: &Arc<Desk<B>>,
    cx: RequestContext<RoleServer>,
    call: impl Future<Output = anyhow::Result<T>>,
    failed: impl Fn(&T) -> bool,
) -> Result<CallToolResult, ErrorData> {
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
    let (got, needs) = crate::tools::needing_user(call).await;
    let failed = got.as_ref().map_or(true, &failed);
    let Some(needs) = needs.into_iter().next() else {
        return Ok(answer(got, failed, None));
    };
    if !failed {
        return Ok(answer(got, false, Some(alone(&needs))));
    }
    if modes.contains(&ElicitationMode::Url) {
        return Err(desk.ask(needs, cx.peer).await);
    }
    Ok(answer(got, true, Some(desk.open_now(needs))))
}

/// What the agent hears about `needs` when the call has an answer all the same.
fn alone(needs: &NeedsUser) -> String {
    format!(
        "{} showed {} to ssoxy's browser: call this tool again for {} alone to have the user \
         answer it in a window of ssoxy's browser.",
        needs.site, needs.what, needs.site
    )
}

/// What a tool answers for `got`: its JSON as [`crate::tools::netted`] cuts it, which the tool's
/// `output_schema` describes, or its error, cut too; flagged as an error when it `failed`, and
/// `more` added to its notice or its error.
fn answer<T: serde::Serialize>(
    got: anyhow::Result<T>,
    failed: bool,
    more: Option<String>,
) -> CallToolResult {
    let mut got = match got.and_then(|got| crate::tools::netted(&got)) {
        Ok(mut got) => {
            if let (Some(more), Some(json)) = (more, got.as_object_mut()) {
                let notice = match json.get("notice").and_then(Value::as_str) {
                    Some(said) => format!("{said} {more}"),
                    None => more,
                };
                json.insert("notice".into(), notice.into());
            }
            CallToolResult::structured(got)
        }
        Err(e) => {
            let mut text = crate::tools::netted_error(&e);
            if let Some(more) = more {
                text = format!("{text} {more}");
            }
            CallToolResult::error(vec![ContentBlock::text(text)])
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
        output_schema = schema_for_output::<Searched>()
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
        output_schema = schema_for_output::<Shopped>()
    )]
    async fn search_products(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<ProductArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let call = async {
            let shopped = self
                .web
                .shop(&a.query, &a.stores, a.sort, a.per_store.max(1))
                .await?;
            Ok(shopped.at(a.detail))
        };
        // Every store failed: still their answers, flagged as an error the agent can act on.
        // MCP 2025-11-25 ("Tools": "Error Handling", "Output Schema") lets a result carry both.
        run(&self.desk, cx, call, Shopped::failed).await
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
        output_schema = schema_for_output::<Cashback>()
    )]
    async fn cashback(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<CashbackArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        run(&self.desk, cx, self.web.cashback(&a.store), |_| false).await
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
                    `search_products`, and check cashback with `cashback`."
)]
impl<B: Browse + 'static> ServerHandler for Server<B> {}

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
        let server = Server::new(crate::tools::tests::walled_web());
        let web = server.web.clone();
        let mut host = TestHost::start(server, serde_json::json!({ "url": {} })).await;
        let refused = host.shop(1).await;
        assert_eq!(refused["error"]["code"], -32042, "{refused}");
        let asked = &refused["error"]["data"]["elicitations"][0];
        assert_eq!(asked["mode"], "url");
        let id = asked["elicitationId"].as_str().unwrap().to_owned();
        let page = url::Url::parse(asked["url"].as_str().unwrap()).unwrap();
        assert_eq!(page.host_str(), Some("127.0.0.1"));
        let (port, path) = (page.port().unwrap(), page.path().to_owned());
        let host_header = format!("Host: 127.0.0.1:{port}\r\n");
        // Nothing but the host's own visit opens the window: not another site's page, not a
        // page under another name (DNS rebinding), not a guess.
        let cross = format!("{host_header}Sec-Fetch-Site: cross-site\r\n");
        assert_eq!(get(port, &path, &cross).await.0, 403);
        assert_eq!(
            get(port, &path, &format!("Host: evil.example:{port}\r\n"))
                .await
                .0,
            400
        );
        let guess = format!("/sign-in/{}", "0".repeat(32));
        assert_eq!(get(port, &guess, &host_header).await.0, 404);
        assert!(crate::tools::tests::windows(&web).is_empty());
        // The host's visit opens it, once.
        let opened = format!("{host_header}Sec-Fetch-Site: none\r\n");
        let (status, body) = get(port, &path, &opened).await;
        assert_eq!(status, 200, "{body}");
        assert!(
            body.contains("ssoxy opened that browser in a window"),
            "{body}"
        );
        let done = host
            .hear(|v| v["method"] == "notifications/elicitation/complete")
            .await;
        assert_eq!(done["params"]["elicitationId"], id.as_str());
        let (status, body) = get(port, &path, &host_header).await;
        assert_eq!(status, 200);
        assert!(body.contains("already opened"), "{body}");
        assert_eq!(crate::tools::tests::windows(&web).len(), 1);
        // The retry gets in.
        let answer = host.shop(2).await;
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        assert_eq!(
            answer["result"]["structuredContent"]["stores"][0]["found"],
            4
        );
    }

    #[tokio::test]
    async fn a_host_without_url_elicitation_gets_the_window_at_once() {
        let server = Server::new(crate::tools::tests::walled_web());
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
        let error = result["structuredContent"]["stores"][0]["error"]
            .as_str()
            .unwrap();
        assert!(!error.contains("ssoxy-webtools login"), "{error}");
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
