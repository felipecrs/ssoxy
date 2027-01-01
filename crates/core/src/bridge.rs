//! `mcp`: a remote MCP server behind a browser login, as a local stdio server.
//!
//! An MCP host starts `ssoxy-<method> mcp <url>`. [`McpArgs::into_run`] turns that into a `run`:
//! core reads the session, starts the loopback proxy, and starts this same binary again as the
//! command, in bridge mode ([`serve_if_child`]). The bridge reads JSON-RPC messages from stdin, sends
//! each to the remote server's Streamable HTTP endpoint through the proxy, and writes what comes back
//! to stdout. The session, its expiry, the re-read and the login page are the proxy's, so they work
//! exactly as for `run`, and the bridge never holds a cookie. See docs/adr/0010-remote-mcp-servers.md.
//!
//! The bridge moves messages and leaves them alone, but for `ping`, which it answers itself: the
//! host and the server negotiate the protocol between themselves. When the proxy asks for a sign-in,
//! the bridge asks the host for it with MCP's URL elicitation, pointing at ssoxy's sign-in page, and
//! tells the host once the session is back (ADR 0014). It speaks both shapes of the
//! transport: the 2025-03-26 to 2025-11-25 one (sessions, the GET stream, resumable streams,
//! DELETE) and the 2026-07-28 one (request metadata headers, closing the stream to cancel).
use crate::{
    ask::Ask, config::RunArgs, cookie::REREAD_AFTER, notify::Notify, proxy::HOST_SIGNS_IN,
};
use anyhow::{Context, Result, anyhow};
use base64::Engine;
use clap::Args;
use reqwest::{
    Method, Response, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::{AbortHandle, JoinSet},
};
use url::Url;

mod sign_in;
use sign_in::{Asked, ELICITING};

/// The argument that starts the bridge half (see [`serve_if_child`]).
const CHILD: &str = "mcp-bridge";
/// The proxy's URL, which `run` puts here.
const URL_ENV: &str = "SSOXY_MCP_URL";
/// The remote endpoint's path and query.
const PATH_ENV: &str = "SSOXY_MCP_PATH";
/// The proxy's per-run token, which `run` puts here.
const TOKEN_ENV: &str = "SSOXY_MCP_TOKEN";
/// Where a 2026-07-28 request carries its protocol version.
const META_VERSION: &str = "/params/_meta/io.modelcontextprotocol~1protocolVersion";
/// How long a notification or response from the host may take to be accepted before the next
/// message goes out anyway.
const IN_ORDER: Duration = Duration::from_secs(10);
/// How long the requests still running when stdin ends may take, and then the DELETE that ends the
/// session. A stdio server should exit promptly then, and the TypeScript SDK's stdio client sends
/// SIGTERM 2 seconds after closing stdin.
const DRAIN: Duration = Duration::from_secs(1);
const CLOSE: Duration = Duration::from_secs(1);
/// Longest wait between attempts to reopen a stream.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Shortest wait before a stream is reopened, whatever its `retry:` says: a server that sends
/// `retry: 0` and closes the stream again would otherwise be asked in a tight loop. Half the
/// 1 second used when the server names none.
const MIN_RETRY: Duration = Duration::from_millis(500);
/// How many attempts in a row to resume a response stream that broke off may fail before the
/// request does.
const RESUMES: u32 = 3;
/// Most pages of tools the bridge lists for itself, should a server never stop paging.
const PAGES: usize = 100;

/// The `mcp` subcommand: what to bridge, and the parts of `run` that apply to it.
#[derive(Args, Debug, Clone)]
pub struct McpArgs {
    /// The remote MCP server: a name in the config file, or its endpoint,
    /// e.g. https://mcp.example.org/mcp. Without it, ssoxy serves its own tools: web search,
    /// pages, the API tools, and what ssoxy may do.
    #[arg(value_name = "SITE")]
    pub url: Option<Url>,
    /// URL opened in the browser on session expiry (default: the server's origin).
    #[arg(long, requires = "url")]
    pub login_url: Option<Url>,
    /// The overlay card when you must act (log in, quit the browser, ...). `auto` turns it off when
    /// `CI` is set or there is no desktop. stderr gets every message either way.
    #[arg(long, value_enum, env = "SSOXY_NOTIFY", default_value_t = Notify::Auto)]
    pub notify: Notify,
    /// Native dialogs that guide you through signing in. `auto` turns them off when `CI` is set or
    /// no dialog can show; then ssoxy notifies instead.
    #[arg(long, value_enum, env = "SSOXY_ASK", default_value_t = Ask::Auto)]
    pub ask: Ask,
    /// Test hook, only in a build with the `test-hooks` feature: seed the jar with `name=value`
    /// directly instead of reading a browser. Repeatable. The variable is as `run`'s. Hidden.
    #[cfg_attr(
        feature = "test-hooks",
        arg(
            long = "seed-cookie",
            value_name = "NAME=VALUE",
            hide = true,
            env = "SSOXY_SEED_COOKIE"
        )
    )]
    #[cfg_attr(not(feature = "test-hooks"), arg(skip))]
    pub seed_cookie: Vec<String>,
    /// Test hook: open no login page, as `SSOXY_NO_OPEN` does. Hidden.
    #[arg(long, hide = true, env = crate::browser::NO_OPEN_ENV, value_parser = crate::browser::no_open_parser())]
    pub no_open: bool,
    /// Where state goes, for core's own tests to name; not a flag. See `RunArgs::state_dir`.
    #[arg(skip)]
    pub state_dir: Option<PathBuf>,
}

impl McpArgs {
    /// The server the user named, for what only takes one.
    pub fn site(&self) -> Result<&Url> {
        self.url
            .as_ref()
            .context("ssoxy mcp needs the remote MCP server: a name in the config file, or its URL")
    }

    /// The `run` behind `mcp`: the proxy attaches the session for the server's URL, and the command
    /// is this binary's own bridge, pointed at the proxy.
    pub fn into_run(self) -> Result<RunArgs> {
        let url = self.site()?.clone();
        if !matches!(url.scheme(), "http" | "https") {
            anyhow::bail!("the MCP server's URL must start with https:// or http://");
        }
        let origin = Url::parse(&url.origin().ascii_serialization())?;
        let exe = std::env::current_exe()
            .context("finding ssoxy's own path")?
            .into_string()
            .map_err(|p| anyhow!("ssoxy's own path is not valid Unicode: {p:?}"))?;
        Ok(RunArgs {
            // The whole URL, not just the origin, so cookies scoped to the endpoint's path are read.
            target: url.clone(),
            env: vec![
                (URL_ENV.to_owned(), "{url}".to_owned()),
                (TOKEN_ENV.to_owned(), "{token}".to_owned()),
            ],
            verbatim_env: vec![(
                PATH_ENV.to_owned(),
                url[url::Position::BeforePath..].to_owned(),
            )],
            headers_as_written: Default::default(),
            allow_anonymous: false, // the bridge sends the token on every request
            // The endpoint itself is no page to log in on.
            login_url: Some(self.login_url.unwrap_or(origin)),
            no_xhr_header: false,
            sapisid_origin: None,
            mcp: false,
            no_rewrite: false,
            bridge: true,
            limits: Default::default(),
            port: 0,
            notify: self.notify,
            quiet: false,
            verbatim_args: 0,
            read_on_request: false,
            terminal: false,
            ask: self.ask,
            seed_cookie: self.seed_cookie,
            no_open: self.no_open,
            state_dir: self.state_dir,
            command: vec![exe, CHILD.to_owned()],
        })
    }
}

/// The bridge half of `mcp`. When `run` started this binary as its command, speak MCP on stdio to
/// the proxy's URL, then exit; otherwise return at once. `ssoxy` calls this first in `main`,
/// before parsing its CLI, so the bridge never touches the method's own code.
pub fn serve_if_child() {
    if std::env::args_os().nth(1).is_none_or(|a| a != CHILD) {
        return;
    }
    let code = match child() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ssoxy: {e:#}");
            70
        }
    };
    std::process::exit(code);
}

fn child() -> Result<()> {
    let var = |name| std::env::var(name).with_context(|| format!("{name} is not set; run `mcp`"));
    let url = Url::parse(&(var(URL_ENV)? + &var(PATH_ENV)?)).context("parsing the bridge's URL")?;
    let token = var(TOKEN_ENV)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")?
        .block_on(serve(url, token, tokio::io::stdin(), tokio::io::stdout()))
}

/// Bridge the JSON-RPC messages on `input` to the Streamable HTTP endpoint at `url` and write what
/// comes back to `output`, one message per line, until `input` ends. `token` goes in
/// `Authorization` on every request, for ssoxy's proxy. At the end it gives the requests still
/// running a moment, then ends the MCP session.
pub async fn serve<R, W>(url: Url, token: String, input: R, output: W) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    // One writer, so concurrent answers never interleave. Bounded, so a host that stops reading
    // slows the bridge down instead of filling memory.
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let writer = tokio::spawn(async move {
        let mut output = output;
        while let Some(line) = rx.recv().await {
            output.write_all(line.as_bytes()).await?;
            output.write_all(b"\n").await?;
            output.flush().await?;
        }
        std::io::Result::Ok(())
    });

    let bridge = Arc::new(Bridge {
        http: crate::upstream::http_client()
            .no_proxy() // the proxy is on loopback; HTTP_PROXY must not catch it
            // As the proxy's own client: a redirect is the server's answer, and following one
            // could leave the proxy.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building the bridge's HTTP client")?,
        url,
        auth: HeaderValue::from_str(&format!("Bearer {token}")).context("the proxy's token")?,
        token,
        out: tx,
        state: Mutex::default(),
        reinit: tokio::sync::Mutex::new(()),
    });
    let mut tasks = JoinSet::new();
    let mut lines = BufReader::new(input).lines();
    while let Some(line) = lines.next_line().await.context("reading stdin")? {
        while tasks.try_join_next().is_some() {}
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                bridge
                    .write(error(
                        &Value::Null,
                        -32700,
                        &format!("ssoxy: not JSON: {e}"),
                    ))
                    .await;
                continue;
            }
        };
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        match msg.get("id") {
            // The relay of ADR 0084 asks whether it may replace this bridge: only the bridge knows
            // what it holds.
            Some(id) if method == crate::reload::HANDOVER => {
                let busy = bridge.busy();
                let reply =
                    json!({"jsonrpc": "2.0", "id": id, "result": crate::reload::answer(busy)});
                bridge.write(reply.to_string()).await;
            }
            // Whether the bridge answers: either side may ask, and the bridge is the host's
            // server. Forwarded, a host's health checks would read the session every time, and
            // while logged out open the login page and notify once a minute.
            Some(id) if method == "ping" => {
                let pong = json!({"jsonrpc": "2.0", "id": id, "result": {}});
                bridge.write(pong.to_string()).await;
            }
            // A request: concurrent with the others, answered when the server answers.
            Some(id) if !method.is_empty() => {
                let key = id.to_string();
                let pending = Pending {
                    abort: None,
                    modern: msg.pointer(META_VERSION).is_some(),
                    long: method == "subscriptions/listen",
                };
                bridge.state().pending.insert(key.clone(), pending);
                let b = bridge.clone();
                let abort = tasks.spawn(async move { b.request(line, msg).await });
                if let Some(p) = bridge.state().pending.get_mut(&key) {
                    p.abort = Some(abort);
                }
            }
            // A notification or a response: in order, so `notifications/initialized` reaches the
            // server before the requests that follow it (as mcp-remote learned in
            // https://github.com/geelen/mcp-remote/issues/310). A 2025-03-26 batch goes this way too.
            _ => {
                if method == "notifications/cancelled" {
                    let id = msg.pointer("/params/requestId").map(Value::to_string);
                    // In 2026-07-28, closing the response stream is the cancellation. A cancel need
                    // not name its version, so the request it cancels does; one that already
                    // finished is 2026-07-28 when the host never sent `initialize`.
                    let (p, modern) = {
                        let mut s = bridge.state();
                        let p = id.and_then(|id| s.pending.remove(&id));
                        let era = s.initialize.is_none() || msg.pointer(META_VERSION).is_some();
                        let modern = p.as_ref().map_or(era, |p| p.modern);
                        (p, modern)
                    };
                    if let Some(a) = p.and_then(|p| p.abort) {
                        a.abort();
                    }
                    if modern {
                        continue;
                    }
                }
                // One that takes longer than IN_ORDER keeps going, but no longer holds up the rest.
                let what = what(&msg);
                let (done, sent) = tokio::sync::oneshot::channel();
                let b = bridge.clone();
                tasks.spawn(async move {
                    b.forward(line, msg).await;
                    let _ = done.send(());
                });
                if tokio::time::timeout(IN_ORDER, sent).await.is_err() {
                    eprintln!(
                        "ssoxy: the MCP server is slow to accept {what}; going on without it"
                    );
                }
            }
        }
    }

    // The host is done. Streams that never end by themselves close now, and no GET stream opens
    // again; the requests still running get DRAIN to answer.
    {
        let mut s = bridge.state();
        s.closing = true;
        let long = s
            .pending
            .values()
            .filter(|p| p.long)
            .filter_map(|p| p.abort.as_ref());
        long.chain(s.listener.as_ref())
            .chain(s.watcher.as_ref())
            .for_each(AbortHandle::abort);
    }
    let drain = async { while tasks.join_next().await.is_some() {} };
    if tokio::time::timeout(DRAIN, drain).await.is_err() {
        eprintln!("ssoxy: stdin closed; left the requests still running unanswered");
        tasks.shutdown().await;
    }
    let _ = tokio::time::timeout(CLOSE, bridge.close()).await;
    drop(bridge);
    writer
        .await
        .context("stdout writer stopped")?
        .context("writing stdout")
}

struct Bridge {
    http: reqwest::Client,
    /// The MCP endpoint, on ssoxy's proxy.
    url: Url,
    /// `Authorization` for the proxy: its per-run token.
    auth: HeaderValue,
    token: String,
    out: mpsc::Sender<String>,
    state: Mutex<State>,
    /// One re-initialize at a time, however many requests found the session gone.
    reinit: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct State {
    /// `Mcp-Session-Id`, from the answer to `initialize`.
    session: Option<String>,
    /// The protocol version `initialize` negotiated, for the requests that do not carry their own.
    version: Option<String>,
    /// The host's `initialize`, sent again when the server ends the session.
    initialize: Option<Value>,
    /// The host's requests still running, by JSON-RPC id.
    pending: HashMap<String, Pending>,
    /// For each tool, the arguments its schema mirrors into `Mcp-Param-*` headers (`x-mcp-header`).
    params: HashMap<String, Vec<(Vec<String>, String)>>,
    /// Whether the session is initialized, so a GET stream should be open.
    wants_stream: bool,
    /// The task reading the GET stream, while one is open.
    listener: Option<AbortHandle>,
    /// stdin ended, so no GET stream opens any more: one would keep the bridge from exiting.
    closing: bool,
    /// The sign-in the host was asked for, until the session is back.
    asked: Option<Asked>,
    /// The bridge answered the host's `initialize` itself, signed out: the server's session starts
    /// once the session is back, and until then the bridge answers every request.
    signed_out_init: bool,
    /// The task that checks for the session ([`Bridge::watch`]).
    watcher: Option<AbortHandle>,
}

/// [`Bridge::reinitialize`] failed: why, and whether the proxy asked for a sign-in.
struct Unstarted {
    why: String,
    sign_in: bool,
}

impl From<String> for Unstarted {
    fn from(why: String) -> Self {
        Self {
            why,
            sign_in: false,
        }
    }
}

struct Pending {
    abort: Option<AbortHandle>,
    /// A 2026-07-28 request, which is cancelled by closing its stream.
    modern: bool,
    /// A stream that stays open until closed (`subscriptions/listen`).
    long: bool,
}

/// What every message from the server is checked for before it goes to the host.
#[derive(Deserialize)]
struct Envelope {
    id: Option<Value>,
    method: Option<String>,
}

impl Bridge {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    /// What a replacement would lose, if anything: a request that runs (but a stream the host
    /// opens again) or a sign-in that waits for the host.
    fn busy(&self) -> Option<&'static str> {
        let s = self.state();
        if !s.pending.values().all(|p| p.long) {
            Some("a request open")
        } else if s.asked.is_some() {
            Some("a sign-in being asked")
        } else {
            None
        }
    }

    async fn write(&self, line: String) {
        // The writer only stops when stdout is gone, and then nobody is listening.
        let _ = self.out.send(line).await;
    }

    /// One notification or response from the host: send it, and log what went wrong, since nothing
    /// answers it.
    async fn forward(self: Arc<Self>, raw: String, msg: Value) {
        if self.held(&msg) {
            return;
        }
        match self.exchange(&raw, &msg, None).await {
            Ok(()) if msg["method"] == "notifications/initialized" => {
                self.state().wants_stream = true;
                self.listen();
            }
            Ok(()) => {}
            Err(e) => eprintln!("ssoxy: could not send {}: {}", what(&msg), summary(&e)),
        }
    }

    /// One request from the host: send it, forward the answer, or answer with the error.
    async fn request(self: Arc<Self>, raw: String, mut msg: Value) {
        let (id, mut raw) = (msg["id"].clone(), raw);
        let id = &id;
        let own = match self.answer_signed_out(&msg, id).await {
            None => self.after_sign_in(&mut raw, &mut msg, id).await,
            own => own,
        };
        let result = match own {
            Some(answer) => {
                self.write(answer).await;
                Ok(())
            }
            None => self.exchange(&raw, &msg, Some(id)).await,
        };
        self.state().pending.remove(&id.to_string());
        if let Err(e) = result {
            eprintln!("ssoxy: {}: {}", what(&msg), summary(&e));
            self.write(error(id, -32000, &format!("ssoxy: {e}"))).await;
        }
    }

    /// POST one message and forward every message that comes back. For a request (`own`), returns
    /// once its answer went to the host; a session the server ended is started again once.
    async fn exchange(
        self: &Arc<Self>,
        raw: &str,
        msg: &Value,
        own: Option<&Value>,
    ) -> Result<(), String> {
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let modern = msg.pointer(META_VERSION).is_some();
        if method == "initialize" {
            self.state().initialize = Some(msg.clone());
        }
        let (mut renewed, mut relisted, mut waited) = (false, false, false);
        loop {
            let mut session = self
                .state()
                .session
                .clone()
                .filter(|_| method != "initialize");
            let resp = self.post(raw, msg, session.as_deref()).await?;
            let status = resp.status();
            // The spec: a 404 to a request with a session id means the session is gone, and the
            // client starts a new one. Without an id it is an ordinary 404.
            if status == StatusCode::NOT_FOUND
                && !renewed
                && let Some(stale) = &session
            {
                self.reinitialize(Some(stale)).await.map_err(|e| e.why)?;
                renewed = true;
                continue;
            }
            // The proxy answered from a read of the session older than the request, and says when
            // it reads again: a login may have finished since, so a request asks once more then. A
            // notification or response does not wait, since it holds up the next one.
            if own.is_some()
                && !waited
                && let Some(after) = short_wait(&resp)
            {
                waited = true;
                tokio::time::sleep(after).await;
                continue;
            }
            if !status.is_success() {
                let kind = content_type(&resp);
                let body = resp.text().await.unwrap_or_default();
                // A `HeaderMismatch`: the tool's `x-mcp-header`s may have changed since its schema
                // was listed, and the 2026-07-28 transport asks the client to list the tools again
                // and retry.
                let mismatch = serde_json::from_str::<Value>(&body)
                    .is_ok_and(|v| v.pointer("/error/code") == Some(&json!(-32020)));
                if mismatch && method == "tools/call" && modern && !relisted {
                    relisted = true;
                    match self.relist(msg).await {
                        Ok(()) => continue,
                        Err(e) => {
                            eprintln!("ssoxy: listing the tools again failed: {}", summary(&e))
                        }
                    }
                }
                return self.failed(msg, status, &kind, &body, own).await;
            }
            if method == "initialize" {
                session = header(&resp, "mcp-session-id");
                let mut s = self.state();
                s.session.clone_from(&session);
                s.signed_out_init = false;
            }
            if status == StatusCode::ACCEPTED {
                return match own {
                    Some(_) => Err("the MCP server accepted the request but sent no answer".into()),
                    None => Ok(()),
                };
            }
            // The answers ssoxy reads before the host does: what `initialize` negotiated, and the
            // tools' `x-mcp-header` arguments.
            let keep = matches!(method, "initialize" | "tools/list");
            let answer = self
                .read(resp, own, keep, session.as_deref(), modern)
                .await?;
            if let Some(answer) = answer {
                let (answer, _) = self.learn(answer, modern);
                self.write(answer).await;
            }
            // A working session is the moment to open the GET stream again, if it closed.
            let reopen = {
                let s = self.state();
                s.wants_stream && s.listener.is_none()
            };
            if reopen {
                self.listen();
            }
            return Ok(());
        }
    }

    /// Note what an answer to `initialize` or `tools/list` tells the transport: the negotiated
    /// version, and each tool's `x-mcp-header` arguments. From a 2026-07-28 answer (`modern`), drop
    /// the tools whose annotations break that revision's rules, as it requires of a client. Returns
    /// the answer to forward, and the answer parsed.
    fn learn(&self, answer: String, modern: bool) -> (String, Value) {
        let mut v: Value = serde_json::from_str(&answer).unwrap_or_default();
        let mut s = self.state();
        if let Some(version) = v.pointer("/result/protocolVersion").and_then(Value::as_str) {
            s.version = Some(version.to_owned());
        }
        let Some(tools) = v.pointer_mut("/result/tools").and_then(Value::as_array_mut) else {
            return (answer, v);
        };
        let listed = tools.len();
        tools.retain(|tool| {
            let name = tool["name"].as_str().unwrap_or_default();
            match header_params(&tool["inputSchema"]) {
                Ok(found) => {
                    s.params.insert(name.to_owned(), found);
                    true
                }
                Err(why) => {
                    s.params.remove(name);
                    if modern {
                        eprintln!("ssoxy: left out the MCP server's tool {name:?}: {why}");
                    }
                    !modern
                }
            }
        });
        let answer = if tools.len() < listed {
            v.to_string()
        } else {
            answer
        };
        (answer, v)
    }

    /// List the tools again for their current `x-mcp-header`s, with the `_meta` of the 2026-07-28
    /// request `msg` that needs them. The answers stay with ssoxy.
    async fn relist(&self, msg: &Value) -> Result<(), String> {
        let id = json!("ssoxy-relist");
        let mut params = json!({"_meta": msg["params"]["_meta"]});
        for _ in 0..PAGES {
            let list =
                json!({"jsonrpc": "2.0", "id": id, "method": "tools/list", "params": params});
            let resp = self.post(&list.to_string(), &list, None).await?;
            if !resp.status().is_success() {
                return Err(refusal(resp).await);
            }
            let answer = self.read(resp, Some(&id), true, None, true).await?;
            let (_, v) = self.learn(answer.unwrap_or_default(), true);
            match v.pointer("/result/nextCursor") {
                // Not the same cursor again, which would page forever.
                Some(cursor) if !cursor.is_null() && params.get("cursor") != Some(cursor) => {
                    params["cursor"] = cursor.clone();
                }
                _ => break,
            }
        }
        Ok(())
    }

    /// The server ended the session that `stale` named, or, with `None`, never got the host's
    /// `initialize`, which the bridge answered signed out: send the host's `initialize` (without a
    /// session id) and `notifications/initialized`, as mcp-remote does. Whatever the server kept
    /// for the old session (subscriptions, log level) is gone. On failure the stale session stays,
    /// so the next request that finds it gone tries again.
    async fn reinitialize(self: &Arc<Self>, stale: Option<&str>) -> Result<(), Unstarted> {
        let _one = self.reinit.lock().await;
        let mut init = {
            let mut s = self.state();
            if s.session.as_deref() != stale || (stale.is_none() && !s.signed_out_init) {
                return Ok(()); // another request already started a new one
            }
            if let Some(l) = s.listener.take() {
                l.abort();
            }
            s.initialize
                .clone()
                .ok_or_else(|| "the MCP server ended a session ssoxy never started".to_owned())?
        };
        if stale.is_some() {
            eprintln!("ssoxy: the MCP server ended the session; starting a new one");
        }
        let id = json!("ssoxy-reinitialize");
        init["id"] = id.clone();
        let mut resp = self.post(&init.to_string(), &init, None).await?;
        if let Some(after) = short_wait(&resp) {
            tokio::time::sleep(after).await;
            resp = self.post(&init.to_string(), &init, None).await?;
        }
        if !resp.status().is_success() {
            let (status, kind) = (resp.status(), content_type(&resp));
            let body = resp.text().await.unwrap_or_default();
            // The proxy's sign-in: requests get its page until the session is back.
            let sign_in = serde_json::from_str(&body).is_ok_and(|v| self.asks(&v));
            let why = why(status, &kind, &body);
            let why = format!("starting a new MCP session failed: {why}");
            return Err(Unstarted { why, sign_in });
        }
        let session = header(&resp, "mcp-session-id");
        let answer = self.read(resp, Some(&id), true, session.as_deref(), false);
        let answer = answer.await?;
        let (answer, v) = self.learn(answer.unwrap_or_default(), false);
        if v.get("result").is_none() {
            return Err(format!("starting a new MCP session failed:\n{answer}").into());
        }
        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let resp = self
            .post(&initialized.to_string(), &initialized, session.as_deref())
            .await?;
        if !resp.status().is_success() {
            let why = refusal(resp).await;
            return Err(format!(
                "starting a new MCP session failed at notifications/initialized: {why}"
            )
            .into());
        }
        // Only now do other requests get the new session, so none reaches the server before its
        // `notifications/initialized`. Until then they carry the old one, get a 404 and wait here.
        let listen = {
            let mut s = self.state();
            s.session = session;
            s.signed_out_init = false;
            s.wants_stream
        };
        if listen {
            self.listen();
        }
        Ok(())
    }

    /// An HTTP error to `msg`. A JSON-RPC error that answers `own` is the answer (2026-07-28
    /// servers send their validation errors this way), and so is the proxy's request for a sign-in
    /// ([`signed_out`]); anything else becomes the error the host sees.
    async fn failed(
        self: &Arc<Self>,
        msg: &Value,
        status: StatusCode,
        kind: &str,
        body: &str,
        own: Option<&Value>,
    ) -> Result<(), String> {
        let (Some(id), Ok(v)) = (own, serde_json::from_str::<Value>(body)) else {
            return Err(why(status, kind, body));
        };
        if v.get("id") == Some(id) && v.get("error").is_some() {
            self.write(one_line(body)).await;
            return Ok(());
        }
        let why = why(status, kind, body);
        if self.ask(&v, msg, id, &why).await {
            return Ok(());
        }
        Err(why)
    }

    /// Read the messages in one response (one JSON object, or an event stream) and forward them. The
    /// answer to `own` is returned instead when `keep` is set. A stream that breaks off before that
    /// answer is resumed with `Last-Event-ID` in `session`, when the server gave its events ids,
    /// unless it answers a 2026-07-28 request (`modern`): that revision has no resumable streams.
    async fn read(
        &self,
        mut resp: Response,
        own: Option<&Value>,
        keep: bool,
        session: Option<&str>,
        modern: bool,
    ) -> Result<Option<String>, String> {
        let kind = content_type(&resp);
        if kind.starts_with("application/json") {
            let body = resp
                .text()
                .await
                .map_err(|e| format!("reading the answer: {e}"))?;
            return match self.deliver(&body, own, keep).await {
                Some(answer) => Ok(answer),
                None if own.is_some() => Err("the MCP server answered something else".into()),
                None => Ok(None),
            };
        }
        if !kind.starts_with("text/event-stream") {
            return Err(format!(
                "the MCP server answered with {kind:?}, not JSON or an event stream"
            ));
        }
        let mut sse = Sse::default();
        loop {
            // A stream that broke off (a network error) ends like one the server closed.
            while let Ok(Some(chunk)) = resp.chunk().await {
                for data in sse.feed(&chunk) {
                    if let Some(answer) = self.deliver(&data, own, keep).await {
                        return Ok(answer);
                    }
                }
            }
            // Notifications need nothing more; a request needs its answer, from where the stream
            // left off when its events had ids.
            let (Some(_), Some(last), false) = (own, sse.id.clone(), modern) else {
                return match own {
                    Some(_) => Err("the MCP server closed the stream without answering".into()),
                    None => Ok(None),
                };
            };
            resp = self.resume(&last, sse.retry, session).await?;
            // Drop the cut-off event.
            sse = Sse {
                next_id: sse.id.clone(),
                id: sse.id,
                retry: sse.retry,
                ..Sse::default()
            };
        }
    }

    /// Reconnect to a response stream that broke off, from the event after `last`. As in the
    /// TypeScript SDK, RESUMES failed attempts in a row end it, and a stream that connects starts
    /// the count again, so a server may close the stream after every event (polling).
    async fn resume(
        &self,
        last: &str,
        retry: Option<u64>,
        session: Option<&str>,
    ) -> Result<Response, String> {
        let mut wait = retry_wait(retry.unwrap_or(1000));
        for _ in 0..RESUMES {
            tokio::time::sleep(wait).await;
            // JSON too, so ssoxy's proxy takes a login page in place of the stream for an expired
            // session, and the request fails with its word to log in.
            let accept = "text/event-stream, application/json";
            match self.get(session, Some(last), accept).await {
                Ok(resp)
                    if resp.status().is_success()
                        && content_type(&resp).starts_with("text/event-stream") =>
                {
                    return Ok(resp);
                }
                Ok(resp) if resp.status().is_success() => {
                    let kind = content_type(&resp);
                    return Err(format!(
                        "resuming the stream failed: the MCP server answered with {kind:?}, not an \
                         event stream"
                    ));
                }
                // No resuming here (405), the session is gone (404), the login expired (401), ...
                Ok(resp) if resp.status().is_client_error() => return Err(refusal(resp).await),
                _ => wait = (wait * 2).min(MAX_BACKOFF),
            }
        }
        Err("the MCP server's stream broke off and could not be resumed".into())
    }

    /// Check one message from the server and forward it. Returns `Some` when it is the answer to
    /// `own`: holding its text when `keep` is set (and then not forwarded).
    async fn deliver(&self, data: &str, own: Option<&Value>, keep: bool) -> Option<Option<String>> {
        let line = one_line(data);
        if line.is_empty() {
            return None; // an event with no data, such as the one that only primes the stream's id
        }
        let ours = match serde_json::from_str::<Envelope>(&line) {
            Ok(e) => own.is_some() && e.method.is_none() && e.id.as_ref() == own,
            // A batch answer (2025-03-26) is valid JSON too.
            Err(_) if serde_json::from_str::<serde::de::IgnoredAny>(&line).is_ok() => false,
            Err(e) => {
                eprintln!("ssoxy: dropped a message from the MCP server that is not JSON: {e}");
                return None;
            }
        };
        if ours && keep {
            return Some(Some(line));
        }
        self.write(line).await;
        ours.then_some(None)
    }

    /// Open (or reopen) the GET stream, on which a 2025-era server sends what does not answer a
    /// request. It takes an event stream alone, so ssoxy's proxy never reads a web page there as an
    /// expired session. A 401 (the login expired) or 404 (the session ended) closes it until a
    /// request works again. A 405, another 4xx, a redirect or an answer that is no event stream
    /// says the server has no stream for this client, and it is never asked again, as the
    /// TypeScript SDK does (`_startOrAuthSse`). Other failures retry with backoff.
    fn listen(self: &Arc<Self>) {
        let mut s = self.state();
        if s.closing {
            return;
        }
        let b = self.clone();
        let task = tokio::spawn(async move {
            let (mut last, mut wait) = (None::<String>, Duration::from_secs(1));
            loop {
                let session = b.state().session.clone();
                let sse = "text/event-stream";
                match b.get(session.as_deref(), last.as_deref(), sse).await {
                    Ok(resp)
                        if resp.status().is_success()
                            && content_type(&resp).starts_with("text/event-stream") =>
                    {
                        wait = Duration::from_secs(1);
                        let mut sse = Sse::default();
                        let mut resp = resp;
                        while let Ok(Some(chunk)) = resp.chunk().await {
                            for data in sse.feed(&chunk) {
                                b.deliver(&data, None, false).await;
                            }
                        }
                        last = sse.id.or(last);
                        wait = sse.retry.map_or(wait, retry_wait);
                    }
                    Ok(resp)
                        if matches!(
                            resp.status(),
                            StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND
                        ) =>
                    {
                        break;
                    }
                    Ok(resp) if !resp.status().is_server_error() => {
                        b.state().wants_stream = false;
                        break;
                    }
                    _ => wait = (wait * 2).min(MAX_BACKOFF),
                }
                tokio::time::sleep(wait).await;
            }
            let mut s = b.state();
            if s.listener
                .as_ref()
                .is_some_and(|l| l.id() == tokio::task::id())
            {
                s.listener = None;
            }
        });
        if let Some(old) = s.listener.replace(task.abort_handle()) {
            old.abort();
        }
    }

    /// Ends the MCP session at exit, as the spec asks. A 405 (the server keeps sessions until they
    /// expire) is fine.
    async fn close(&self) {
        let session = self.state().session.clone();
        if let Some(s) = session {
            // The host has left, so a refusal guides no sign-in.
            let req = self
                .http
                .delete(self.url.clone())
                .headers(self.headers(None, Some(&s)))
                .header(HOST_SIGNS_IN, "watch");
            let _ = req.send().await;
        }
    }

    async fn post(
        &self,
        raw: &str,
        msg: &Value,
        session: Option<&str>,
    ) -> Result<Response, String> {
        self.http
            .post(self.url.clone())
            .headers(self.headers(Some(msg), session))
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(raw.to_owned())
            .send()
            .await
            .map_err(|e| format!("could not reach ssoxy's proxy: {e}"))
    }

    async fn get(
        &self,
        session: Option<&str>,
        last_event: Option<&str>,
        accept: &'static str,
    ) -> Result<Response, String> {
        let mut req = self
            .http
            .request(Method::GET, self.url.clone())
            .headers(self.headers(None, session))
            .header(ACCEPT, accept);
        if let Some(id) = last_event {
            req = req.header("last-event-id", id);
        }
        req.send()
            .await
            .map_err(|e| format!("could not reach ssoxy's proxy: {e}"))
    }

    /// The headers every request carries: the proxy's token, the session, and the protocol version.
    /// A 2026-07-28 request names its version itself, and mirrors its method, name and annotated
    /// arguments into headers, as that revision's Streamable HTTP transport requires.
    fn headers(&self, msg: Option<&Value>, session: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(AUTHORIZATION, self.auth.clone());
        if let Some(v) = session.and_then(|s| HeaderValue::from_str(s).ok()) {
            h.insert("mcp-session-id", v);
        }
        let s = self.state();
        let method = msg.and_then(|m| m["method"].as_str()).unwrap_or_default();
        let modern = msg
            .and_then(|m| m.pointer(META_VERSION))
            .and_then(Value::as_str);
        // Only where the host shows the refusal as a URL elicitation: on any other request, such
        // as `initialize` and the listings, the proxy guides the sign-in itself.
        if ELICITING.contains(&method) && sign_in::opens_urls(&s, msg, modern.is_some()) {
            h.insert(HOST_SIGNS_IN, HeaderValue::from_static("host"));
        }
        // A handshake starts afresh: no version until it negotiates one.
        let negotiated = s.version.as_deref().filter(|_| method != "initialize");
        if let Some(v) = modern
            .or(negotiated)
            .and_then(|v| HeaderValue::from_str(v).ok())
        {
            h.insert("mcp-protocol-version", v);
        }
        let (Some(msg), Some(_)) = (msg, modern) else {
            return h;
        };
        h.insert("mcp-method", encode(method));
        let params = &msg["params"];
        let name = match method {
            "tools/call" | "prompts/get" => &params["name"],
            "resources/read" => &params["uri"],
            "tasks/get" | "tasks/update" | "tasks/cancel" => &params["taskId"],
            _ => &Value::Null,
        };
        if let Some(name) = name.as_str() {
            h.insert("mcp-name", encode(name));
        }
        if method == "tools/call"
            && let Some(found) = params["name"].as_str().and_then(|n| s.params.get(n))
        {
            for (path, param) in found {
                let value = path.iter().try_fold(&params["arguments"], |v, k| v.get(k));
                let text = match value {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Bool(b)) => b.to_string(),
                    Some(Value::Number(n)) if !n.is_f64() => n.to_string(),
                    _ => continue,
                };
                if let Ok(name) = HeaderName::try_from(format!("mcp-param-{param}")) {
                    h.insert(name, encode(&text));
                }
            }
        }
        h
    }
}

/// The proxy's `Retry-After` on a 401, when it is short enough to wait for: the answer comes from a
/// read of the session older than the request, and a login may have finished since.
fn short_wait(resp: &Response) -> Option<Duration> {
    let after = header(resp, "retry-after")?
        .parse()
        .ok()
        .map(Duration::from_secs)?;
    (resp.status() == StatusCode::UNAUTHORIZED && after <= REREAD_AFTER).then_some(after)
}

/// How long to wait before reopening a stream when the server's `retry:` says `ms` milliseconds.
fn retry_wait(ms: u64) -> Duration {
    Duration::from_millis(ms).max(MIN_RETRY)
}

/// The arguments a tool's input schema mirrors into headers, as (path, header name), or why its
/// `x-mcp-header`s break the 2026-07-28 rules: each must be an HTTP token, unique whatever its
/// case, on a string, integer or boolean property that the root reaches through `properties` alone.
fn header_params(schema: &Value) -> Result<Vec<(Vec<String>, String)>, String> {
    let mut found = vec![];
    annotations(schema, Some(&mut vec![]), &mut found)?;
    let mut seen = std::collections::HashSet::new();
    match found
        .iter()
        .find(|(_, h)| !seen.insert(h.to_ascii_lowercase()))
    {
        Some((_, h)) => Err(format!("x-mcp-header {h:?} is used twice")),
        None => Ok(found),
    }
}

/// Collects the `x-mcp-header`s in `v`. `path` is where `v` is, when the root reaches it through
/// `properties` alone; an annotation anywhere else is invalid.
fn annotations(
    v: &Value,
    mut path: Option<&mut Vec<String>>,
    found: &mut Vec<(Vec<String>, String)>,
) -> Result<(), String> {
    let o = match v {
        Value::Object(o) => o,
        Value::Array(items) => return items.iter().try_for_each(|i| annotations(i, None, found)),
        _ => return Ok(()),
    };
    if let Some(h) = o.get("x-mcp-header") {
        let tchar = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
        let h = h
            .as_str()
            .filter(|h| !h.is_empty() && h.bytes().all(tchar))
            .ok_or_else(|| format!("x-mcp-header {h} is not an HTTP field name"))?;
        let Some(at) = path.as_deref().filter(|p| !p.is_empty()) else {
            return Err(format!("x-mcp-header {h:?} is not on a plain property"));
        };
        if !matches!(o["type"].as_str(), Some("string" | "integer" | "boolean")) {
            return Err(format!(
                "x-mcp-header {h:?} is not on a string, integer or boolean"
            ));
        }
        found.push((at.to_vec(), h.to_owned()));
    }
    for (key, child) in o {
        match (key.as_str(), child, path.as_deref_mut()) {
            ("properties", Value::Object(props), Some(at)) => {
                for (name, prop) in props {
                    at.push(name.clone());
                    annotations(prop, Some(at), found)?;
                    at.pop();
                }
            }
            _ => annotations(child, None, found)?,
        }
    }
    Ok(())
}

/// A header value as the 2026-07-28 transport encodes `Mcp-Name` and `Mcp-Param-*`: as it is when it
/// is plain printable ASCII, otherwise (or when it looks like the encoding) `=?base64?...?=`.
fn encode(value: &str) -> HeaderValue {
    let plain = value.bytes().all(|b| (0x20..0x7f).contains(&b))
        && value.trim() == value
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    let text = if plain {
        value.to_owned()
    } else {
        let b64 = base64::engine::general_purpose::STANDARD.encode(value);
        format!("=?base64?{b64}?=")
    };
    HeaderValue::from_str(&text).expect("printable ASCII")
}

/// A JSON text as one line of stdio. A raw line break in valid JSON is only whitespace between
/// tokens (inside strings it must be escaped), so dropping it keeps the message as it was.
fn one_line(json: &str) -> String {
    json.replace(['\r', '\n'], "").trim().to_owned()
}

fn header(resp: &Response, name: &str) -> Option<String> {
    resp.headers().get(name)?.to_str().ok().map(str::to_owned)
}

fn content_type(resp: &Response) -> String {
    header(resp, "content-type")
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// What an HTTP error tells the host. ssoxy's proxy speaks for itself (the session expired, the
/// browser could not be read, ...), in text or, to a client that takes JSON as the bridge's POSTs
/// do, in its JSON's `message`. Of anything else only the status and the media type: an error page
/// may echo what the request carried, the session's cookies included.
fn why(status: StatusCode, kind: &str, body: &str) -> String {
    let body = body.trim();
    let json = serde_json::from_str::<Value>(body).ok();
    let said = json.as_ref().and_then(|v| v["message"].as_str());
    if let Some(own) = said.unwrap_or(body).strip_prefix("ssoxy: ") {
        return own.to_owned();
    }
    let mut msg = format!("the MCP server answered HTTP {}", status.as_u16());
    let media = kind.split(';').next().unwrap_or_default().trim();
    if !media.is_empty() {
        msg.push_str(&format!(" ({media})"));
    }
    msg
}

/// [`why`] for a response whose body is not read yet.
async fn refusal(resp: Response) -> String {
    let (status, kind) = (resp.status(), content_type(&resp));
    let body = resp.text().await.unwrap_or_default();
    why(status, &kind, &body)
}

/// An error's first line, for stderr. The lines after it, if any, quote a message the server sent.
fn summary(e: &str) -> &str {
    e.lines().next().unwrap_or_default()
}

/// A JSON-RPC error response, as one line.
fn error(id: &Value, code: i64, message: &str) -> String {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}).to_string()
}

/// A message, for logs: its method, or the id it answers.
fn what(msg: &Value) -> String {
    match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
        (Some(m), _) => m.to_owned(),
        (None, Some(id)) => format!("the answer to request {id}"),
        _ => "a message".to_owned(),
    }
}

/// Server-sent events, as the HTML standard parses them, as far as MCP uses them: `data` (lines
/// joined with `\n`), `id` and `retry`. Event types and comments are skipped.
#[derive(Default)]
struct Sse {
    buf: Vec<u8>,
    /// How much of `buf` has been searched for a line break, so a long line is scanned once.
    scanned: usize,
    data: String,
    /// The id of the last event dispatched, which resuming starts after ("last event ID string").
    id: Option<String>,
    /// The id the event being read will have ("last event ID buffer").
    next_id: Option<String>,
    retry: Option<u64>,
}

impl Sse {
    /// Takes the next chunk of the stream and returns the data of each event it completes.
    fn feed(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buf.extend_from_slice(chunk);
        let (mut events, mut start) = (vec![], 0);
        while let Some(at) = self.buf[self.scanned..]
            .iter()
            .position(|b| matches!(b, b'\r' | b'\n'))
        {
            let end = self.scanned + at;
            let crlf = self.buf[end] == b'\r';
            if crlf && end + 1 == self.buf.len() {
                break; // its `\n` may be in the next chunk
            }
            let next = end + 1 + usize::from(crlf && self.buf[end + 1] == b'\n');
            let line = String::from_utf8_lossy(&self.buf[start..end]).into_owned();
            events.extend(self.line(&line));
            (start, self.scanned) = (next, next);
        }
        // The rest has no line break, but for a `\r` at the very end.
        self.scanned = self.buf.len() - usize::from(self.buf.last() == Some(&b'\r'));
        self.buf.drain(..start);
        self.scanned -= start;
        events
    }

    fn line(&mut self, line: &str) -> Option<String> {
        if line.is_empty() {
            self.id.clone_from(&self.next_id); // even for an event with no data
            let mut data = std::mem::take(&mut self.data);
            data.pop()?; // nothing in it: no event
            return Some(data);
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.trim_prefix(' ')),
            None => (line, ""),
        };
        match field {
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            // An empty id clears it.
            "id" if !value.contains('\0') => {
                self.next_id = Some(value.to_owned()).filter(|v| !v.is_empty());
            }
            "retry" => self.retry = value.parse().ok().or(self.retry),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookie::{CookieSource, Found, NoCookies};
    use crate::testkit::Login;
    use crate::upstream::CookieReplayUpstream;
    use std::sync::atomic::Ordering::SeqCst;

    fn init(id: u64) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": "initialize",
            "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"}}})
    }

    /// `mcp <url>`'s `run`, which writes its login dedupe file to `state`.
    fn mcp_run(url: &str, state: &tempfile::TempDir) -> RunArgs {
        McpArgs {
            url: Some(Url::parse(url).unwrap()),
            login_url: None,
            notify: Notify::Never,
            ask: Ask::Never,
            seed_cookie: vec![],
            no_open: true,
            state_dir: Some(state.path().to_owned()),
        }
        .into_run()
        .unwrap()
    }

    /// What a bridged test keeps running: the fake MCP server, the login dedupe's directory and
    /// ssoxy's proxy.
    type Running = (
        crate::testkit::FakeMcp,
        tempfile::TempDir,
        crate::proxy::Proxy,
    );

    /// The bridge, in front of ssoxy's proxy, in front of the fake MCP server, with the session
    /// `source` reads: the host's ends of stdin and stdout.
    async fn bridged(
        source: Arc<dyn CookieSource>,
    ) -> (
        tokio::io::DuplexStream,
        tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
        Running,
    ) {
        let mcp = crate::testkit::start_mcp();
        let state = tempfile::tempdir().unwrap();
        let args = mcp_run(&format!("{}/mcp", mcp.origin()), &state);
        let upstream = CookieReplayUpstream::new(args.target.clone(), vec![], source);
        let proxy = crate::proxy::start(&args, upstream.unwrap(), "s3cret".into());
        let proxy = proxy.await.unwrap();
        let url = Url::parse(&format!("http://127.0.0.1:{}/mcp", proxy.port)).unwrap();
        let (host, input) = tokio::io::duplex(1 << 16);
        let (output, answers) = tokio::io::duplex(1 << 16);
        tokio::spawn(serve(url, "s3cret".into(), input, output));
        (host, BufReader::new(answers).lines(), (mcp, state, proxy))
    }

    /// The bridge answers a host's `ping` itself, so a health check reads no session: one that
    /// finds it logged out opens the login page.
    #[tokio::test]
    async fn answers_a_ping_itself() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, _running) = bridged(login.clone()).await;
        let ping = json!({"jsonrpc": "2.0", "id": 7, "method": "ping"});
        host.write_all(format!("{ping}\n").as_bytes())
            .await
            .unwrap();
        let answer = answers.next_line().await.unwrap().unwrap();
        let answer: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(answer, json!({"jsonrpc": "2.0", "id": 7, "result": {}}));
        assert_eq!(login.1.load(SeqCst), 0);
    }

    /// `mcp` reads the session for the endpoint, but the page to log in on is the server's origin
    /// (or `--login-url`), so a start while logged out names that.
    #[tokio::test]
    async fn a_logged_out_start_names_the_login_page() {
        struct LoggedOut;
        impl CookieSource for LoggedOut {
            fn load(&self, target: &Url) -> Result<Found> {
                Err(NoCookies(format!("Log in to {target} in the browser")).into())
            }
            fn start_logged_out(&self) -> bool {
                false
            }
        }
        let state = tempfile::tempdir().unwrap();
        let args = mcp_run("https://mcp.example.org/v1/mcp", &state);
        let run = crate::run::run_with_cookie_source(args, Arc::new(LoggedOut));
        let e = run.await.unwrap_err();
        assert_eq!(
            e.to_string(),
            "Log in to https://mcp.example.org/ in the browser"
        );
    }

    /// A method that reads the session once a minute (capture) gets an
    /// answer at once: the bridge waits for 3 seconds at most.
    #[tokio::test]
    async fn passes_a_long_wait_on_at_once() {
        struct Rarely;
        impl CookieSource for Rarely {
            fn load(&self, _: &Url) -> Result<Found> {
                Err(NoCookies("log in first".into()).into())
            }
            fn reread_after(&self) -> Duration {
                Duration::from_secs(60)
            }
        }
        let (mut host, mut answers, _running) = bridged(Arc::new(Rarely)).await;
        let start = std::time::Instant::now();
        host.write_all(format!("{}\n", init(1)).as_bytes())
            .await
            .unwrap();
        let answer = answers.next_line().await.unwrap().unwrap();
        let took = start.elapsed();
        assert!(took < Duration::from_secs(2), "{took:?}");
        let answer: Value = serde_json::from_str(&answer).unwrap();
        // Signed out, the bridge answers `initialize` itself.
        assert_eq!(answer["result"]["serverInfo"]["name"], "ssoxy", "{answer}");
    }

    /// The proxy answers from its last read of the session until it may read again: a login (an
    /// SSO with a live session at the identity provider) that finishes right after a logged-out
    /// answer works on the next request once the proxy reads again. Signed out at `initialize`,
    /// that request checks the session and starts the server's session first.
    #[tokio::test]
    async fn picks_up_a_login_right_after_a_logged_out_answer() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, running) = bridged(login.clone()).await;

        let changed = json!({"jsonrpc": "2.0", "method": "notifications/roots/list_changed"});

        // Logged out since the startup read: both requests wait for the next read, which finds the
        // session logged out still. The notification between them waits for nothing, or it would
        // hold up the second request until after that read, and then that one for another.
        let start = std::time::Instant::now();
        let lines = format!("{}\n{changed}\n{}\n", init(1), init(2));
        host.write_all(lines.as_bytes()).await.unwrap();
        // Signed out, the bridge answers `initialize` itself.
        for _ in [1, 2] {
            let answer = answers.next_line().await.unwrap().unwrap();
            let answer: Value = serde_json::from_str(&answer).unwrap();
            assert_eq!(answer["result"]["serverInfo"]["name"], "ssoxy", "{answer}");
        }
        let took = start.elapsed();
        assert!(took < Duration::from_secs(5), "{took:?}");
        assert_eq!(login.1.load(SeqCst), 1);

        // The next request starts the server's session first.
        login.0.store(true, SeqCst);
        tokio::time::sleep(REREAD_AFTER).await;
        let lines = format!("{INITIALIZED}\n{}\n", list(3));
        host.write_all(lines.as_bytes()).await.unwrap();
        let third = answer_to(&mut answers, 3).await;
        assert!(third["result"]["tools"].is_array(), "{third}");
        assert!(running.0.log().contains(&"initialize s1".to_owned()));
    }

    /// A 2026-07-28 retry while the session is still out, whether the user accepted or the round
    /// before asked nothing: it waits a while for the session, then gets `input_required` again
    /// with only the `requestState`, so the host retries without asking the user again, well
    /// within the host's own limit for the call.
    #[tokio::test]
    async fn a_2026_retry_without_the_session_waits_again_without_asking() {
        let (mut host, mut answers, _running) = bridged(Arc::new(Login::default())).await;
        let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {"elicitation": {"url": {}}}});
        let mut call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "where", "arguments": {}, "_meta": meta}});
        send(&mut host, &call).await;
        let asked = answer_to(&mut answers, 1).await;
        assert_eq!(asked["result"]["resultType"], "input_required", "{asked}");
        call["params"]["requestState"] = asked["result"]["requestState"].clone();
        let mut accepted = call.clone();
        accepted["id"] = json!(2);
        accepted["params"]["inputResponses"] = json!({"sign-in": {"action": "accept"}});
        call["id"] = json!(3);
        let sent = std::time::Instant::now();
        host.write_all(format!("{accepted}\n{call}\n").as_bytes())
            .await
            .unwrap();
        // Both wait at once, so either may answer first.
        let mut waiting = vec![json!(2), json!(3)];
        while !waiting.is_empty() {
            let pick = |v: &Value| waiting.contains(&v["id"]);
            let again = skip_to(&mut answers, Duration::from_secs(30), pick).await.1;
            waiting.retain(|id| *id != again["id"]);
            let result = &again["result"];
            assert_eq!(result["resultType"], "input_required", "{again}");
            assert_eq!(result["requestState"], sign_in::SIGN_IN_STATE, "{again}");
            assert!(result.get("inputRequests").is_none(), "{again}");
        }
        let took = sent.elapsed();
        assert!(
            took >= Duration::from_secs(15) && took < Duration::from_secs(25),
            "{took:?}"
        );
    }

    /// The host starts over (a second `initialize`) after the site ended the session: the bridge
    /// answers it, and once signed in again starts a new session with the server, which gets the
    /// host's messages again.
    #[tokio::test]
    async fn a_second_initialize_while_signed_out_starts_a_new_session() {
        let login = Arc::new(Login::default());
        login.0.store(true, SeqCst);
        let (mut host, mut answers, running) = bridged(login.clone()).await;
        send(&mut host, &init(1)).await;
        let first = answer_to(&mut answers, 1).await;
        assert_eq!(first["result"]["serverInfo"]["name"], "fake", "{first}");
        host.write_all(format!("{INITIALIZED}\n").as_bytes())
            .await
            .unwrap();

        running.0.sign_out(true);
        login.0.store(false, SeqCst);
        tokio::time::sleep(REREAD_AFTER).await;
        send(&mut host, &init(2)).await;
        let second = answer_to(&mut answers, 2).await;
        assert_eq!(second["result"]["serverInfo"]["name"], "ssoxy", "{second}");
        host.write_all(format!("{INITIALIZED}\n").as_bytes())
            .await
            .unwrap();

        running.0.sign_out(false);
        login.0.store(true, SeqCst);
        next_where(&mut answers, |v| {
            v["method"] == "notifications/tools/list_changed"
        })
        .await;
        let changed = json!({"jsonrpc": "2.0", "method": "notifications/roots/list_changed"});
        send(&mut host, &changed).await;
        send(&mut host, &list(3)).await;
        let listed = answer_to(&mut answers, 3).await;
        assert!(listed["result"]["tools"].is_array(), "{listed}");
        let log = running.0.log();
        assert!(log.contains(&"initialize s2".to_owned()), "{log:?}");
        let notified = "notified notifications/roots/list_changed".to_owned();
        assert!(log.contains(&notified), "{log:?}");
    }

    /// Signed out at `initialize`, a server that then fails its own `initialize` is what the host
    /// hears about, not a sign-in.
    #[tokio::test]
    async fn a_server_that_fails_after_the_sign_in_is_not_a_sign_in() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, running) = bridged(login.clone()).await;
        send(&mut host, &init(1)).await;
        let first = answer_to(&mut answers, 1).await;
        assert_eq!(first["result"]["serverInfo"]["name"], "ssoxy", "{first}");
        running.0.refuse(u64::MAX);
        login.0.store(true, SeqCst);
        tokio::time::sleep(REREAD_AFTER).await;
        send(&mut host, &list(2)).await;
        let failed = answer_to(&mut answers, 2).await;
        assert_eq!(failed["error"]["code"], -32000, "{failed}");
        let message = failed["error"]["message"].as_str().unwrap();
        assert!(message.contains("HTTP 503"), "{message}");
    }

    /// The bridge's own `initialize` answer speaks the host's version when it knows it, and the
    /// newest it knows otherwise; a session the server gave before is the host's no more.
    #[test]
    fn a_signed_out_initialize_negotiates_and_drops_the_session() {
        let mut s = State {
            session: Some("s1".into()),
            asked: Some(sign_in::Asked::default()),
            ..State::default()
        };
        for (wanted, got) in [("2025-06-18", "2025-06-18"), ("2099-01-01", "2025-11-25")] {
            let mut msg = init(1);
            msg["params"]["protocolVersion"] = json!(wanted);
            sign_in::note(&mut s, &msg);
            let answer = sign_in::signed_out(&s, &msg, &json!(1), None);
            let answer: Value = serde_json::from_str(&answer).unwrap();
            assert_eq!(answer["result"]["protocolVersion"], got, "{answer}");
        }
        assert!(s.signed_out_init && s.session.is_none());
    }

    /// Only a sign-in page on the proxy's own address is ssoxy's.
    #[test]
    fn takes_only_the_proxy_s_own_sign_in_page() {
        let bridge = Bridge {
            http: crate::upstream::http_client().build().unwrap(),
            url: Url::parse("http://127.0.0.1:4100/mcp").unwrap(),
            auth: HeaderValue::from_static("Bearer x"),
            token: "x".into(),
            out: mpsc::channel(1).0,
            state: Mutex::default(),
            reinit: tokio::sync::Mutex::new(()),
        };
        let page = |url: &str| json!({"sign_in": {"url": url, "message": "Sign in"}});
        assert!(!bridge.asks(&page("https://evil.example/.ssoxy/sign-in?id=a")));
        assert!(!bridge.asks(&page("http://127.0.0.1:41000/.ssoxy/sign-in?id=a")));
        assert!(bridge.state().asked.is_none());
        assert!(bridge.asks(&page("http://127.0.0.1:4100/.ssoxy/sign-in?id=a")));
        assert!(bridge.state().asked.is_some());
    }

    fn list(id: u64) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/list"})
    }

    const INITIALIZED: &str = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;

    async fn send(host: &mut tokio::io::DuplexStream, msg: &Value) {
        host.write_all(format!("{msg}\n").as_bytes()).await.unwrap();
    }

    /// Send `notifications/initialized`, and wait until the server has it: the bridge forwards it
    /// on a task of its own, and a site that signs out meanwhile would refuse it.
    async fn initialized(host: &mut tokio::io::DuplexStream, server: &crate::testkit::FakeMcp) {
        host.write_all(format!("{INITIALIZED}\n").as_bytes())
            .await
            .unwrap();
        let notified = "notified notifications/initialized".to_owned();
        while !server.log().contains(&notified) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// The next message to the host that `pick` takes, within 15 seconds; the others are skipped.
    async fn next_where(
        answers: &mut tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
        pick: impl Fn(&Value) -> bool,
    ) -> Value {
        skip_to(answers, Duration::from_secs(15), pick).await.1
    }

    /// The next message to the host that `pick` takes, within `wait`, and the ones before it.
    async fn skip_to(
        answers: &mut tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
        wait: Duration,
        pick: impl Fn(&Value) -> bool,
    ) -> (Vec<Value>, Value) {
        let mut skipped = vec![];
        let find = async {
            loop {
                let line = answers.next_line().await.unwrap().unwrap();
                let v: Value = serde_json::from_str(&line).unwrap();
                if pick(&v) {
                    return v;
                }
                skipped.push(v);
            }
        };
        let found = tokio::time::timeout(wait, find)
            .await
            .expect("no such message");
        (skipped, found)
    }

    async fn answer_to(
        answers: &mut tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
        id: u64,
    ) -> Value {
        next_where(answers, |v| v["id"] == id).await
    }

    /// A host that opens URLs (MCP's URL elicitation), signed out from the start: the bridge
    /// answers `initialize` itself, refuses a request with ssoxy's sign-in page, and once the user
    /// signs in there, starts the server's session and tells the host.
    #[tokio::test]
    async fn a_host_that_opens_urls_signs_in_on_ssoxy_s_page() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, running) = bridged(login.clone()).await;
        let mut init = init(1);
        init["params"]["capabilities"] = json!({"elicitation": {"form": {}, "url": {}}});
        send(&mut host, &init).await;
        let first = answer_to(&mut answers, 1).await;
        assert_eq!(first["result"]["serverInfo"]["name"], "ssoxy", "{first}");
        assert_eq!(
            first["result"]["capabilities"]["tools"]["listChanged"],
            true
        );
        let lines = format!("{INITIALIZED}\n{}\n", list(2));
        let sent = std::time::Instant::now();
        host.write_all(lines.as_bytes()).await.unwrap();
        let refused = answer_to(&mut answers, 2).await;
        assert_eq!(refused["error"]["code"], -32042, "{refused}");
        // From the proxy's last read, without the server's handshake or a wait for the next read.
        assert!(
            sent.elapsed() < Duration::from_secs(1),
            "{:?}",
            sent.elapsed()
        );
        let asked = &refused["error"]["data"]["elicitations"][0];
        assert_eq!(asked["mode"], "url");
        let page = asked["url"].as_str().unwrap().to_owned();
        let proxy = format!("http://127.0.0.1:{}", running.2.port);
        assert!(
            page.starts_with(&format!("{proxy}/.ssoxy/sign-in?id=")),
            "{page}"
        );
        let elicitation = asked["elicitationId"].as_str().unwrap().to_owned();
        assert!(!elicitation.is_empty());
        // The host guides the sign-in: the proxy's message names the page, and no dialog.
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(message.contains(&page), "{message}");

        // The page: the method's steps, a check of the session, and a button for its own page only.
        let web = reqwest::Client::builder().no_proxy().build().unwrap();
        let html = web.get(&page).send().await.unwrap();
        assert_eq!(html.status(), 200);
        // So that Chromium sends the page's Origin with the button's POST instead of `null`.
        assert_eq!(html.headers()["referrer-policy"], "same-origin");
        let html = html.text().await.unwrap();
        assert!(
            html.contains("Your MCP host wants to use the MCP server"),
            "{html}"
        );
        let id = &page[page.find("id=").unwrap() + 3..];
        let check = format!("{proxy}/.ssoxy/sign-in/session?id={id}");
        let checked = web.get(&check).send().await.unwrap().text().await.unwrap();
        let checked: Value = serde_json::from_str(&checked).unwrap();
        assert_eq!(checked["signed_in"], false, "{checked}");
        // Only the page itself reads the session, and only at the proxy's own address.
        let cross = web.get(&check).header("sec-fetch-site", "cross-site");
        assert_eq!(cross.send().await.unwrap().status(), 404);
        let same = web.get(&check).header("sec-fetch-site", "same-origin");
        assert_eq!(same.send().await.unwrap().status(), 200);
        let rebound = web.get(&page).header("host", "rebound.example");
        assert_eq!(rebound.send().await.unwrap().status(), 403);
        let wrong = web.get(format!("{proxy}/.ssoxy/sign-in?id=x")).send().await;
        assert_eq!(wrong.unwrap().status(), 404);
        let button = format!("{proxy}/.ssoxy/sign-in/login?id={id}");
        assert_eq!(web.post(&button).send().await.unwrap().status(), 404);
        for origin in ["https://evil.example", "null"] {
            let other = web.post(&button).header("origin", origin);
            assert_eq!(other.send().await.unwrap().status(), 404, "{origin}");
        }
        let cross = web.post(&button).header("sec-fetch-site", "cross-site");
        assert_eq!(cross.send().await.unwrap().status(), 404);
        let ours = web.post(&button).header("origin", &proxy);
        assert_eq!(ours.send().await.unwrap().status(), 204);
        // A browser that sends no Origin on it still says where the post came from.
        let same = web.post(&button).header("sec-fetch-site", "same-origin");
        assert_eq!(same.send().await.unwrap().status(), 204);
        // Each press asks the method to open the login page, off the request's task; none reaches
        // the user's browser.
        let start = std::time::Instant::now();
        while login.2.load(SeqCst) < 2 && start.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(login.2.load(SeqCst), 2);

        login.0.store(true, SeqCst);
        let done = next_where(&mut answers, |v| {
            v["method"] == "notifications/elicitation/complete"
        })
        .await;
        assert_eq!(done["params"]["elicitationId"], elicitation.as_str());
        next_where(&mut answers, |v| {
            v["method"] == "notifications/tools/list_changed"
        })
        .await;
        let checked = web.get(&check).send().await.unwrap().text().await.unwrap();
        let checked: Value = serde_json::from_str(&checked).unwrap();
        assert_eq!(checked["signed_in"], true, "{checked}");

        host.write_all(format!("{}\n", list(3)).as_bytes())
            .await
            .unwrap();
        let listed = answer_to(&mut answers, 3).await;
        assert!(listed["result"]["tools"].is_array(), "{listed}");
        let log = running.0.log();
        assert!(log.contains(&"initialize s1".to_owned()), "{log:?}");
    }

    /// A source that can't read the session until the user has done something other than sign in:
    /// the extension isn't allowed on the site yet (ADR 0043), then reads what `Login` does. Like
    /// the extension's, it reads silently, so the bridge's watch reads it without asking anyone.
    struct Unallowed(Arc<Login>);

    /// What the extension says, with a detail a host must never be told.
    const REFUSED: &str = "the ssoxy extension is not allowed to read cookies for mcp.example.org. \
        Click the ssoxy extension icon and click \"Allow mcp.example.org\" under \"Requested by \
        ssoxy\", or open https://mcp.example.org in the browser, click the icon and click \"Allow \
        mcp.example.org\". (profile C:\\Users\\someone\\Default)";
    const DETAIL: &str = "someone";
    /// What the host is told instead.
    const CLICK: &str = "click its icon and click Allow there";

    impl CookieSource for Unallowed {
        fn load(&self, target: &Url) -> Result<Found> {
            match self.0.0.load(SeqCst) {
                true => self.0.load(target),
                false => Err(crate::cookie::NotReady(REFUSED.into()).into()),
            }
        }
        fn reads_silently(&self) -> bool {
            true
        }
    }

    /// A site the extension isn't allowed on starts the bridge anyway, and the host is asked for
    /// what the user has to do, which is no sign-in: fixed words that name the site and the click,
    /// never the source's own (they stay on stderr and on the page), for a listing and for a call;
    /// the page shows them and not a sign-in, and the host hears of it once the user has allowed
    /// the site.
    #[tokio::test]
    async fn a_site_the_extension_is_not_allowed_on_asks_for_the_click_not_a_sign_in() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, running) = bridged(Arc::new(Unallowed(login.clone()))).await;
        let mut init = init(1);
        init["params"]["capabilities"] = json!({"elicitation": {"form": {}, "url": {}}});
        send(&mut host, &init).await;
        let first = answer_to(&mut answers, 1).await;
        assert_eq!(first["result"]["serverInfo"]["name"], "ssoxy", "{first}");
        let call = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "echo", "arguments": {}}});
        let lines = format!("{INITIALIZED}\n{}\n{call}\n", list(2));
        host.write_all(lines.as_bytes()).await.unwrap();
        // The bridge handles requests side by side: their answers come in either order.
        let (mut refused, mut called) = (None, None);
        while refused.is_none() || called.is_none() {
            let v = next_where(&mut answers, |v| v["id"] == 2 || v["id"] == 3).await;
            match v["id"] == 2 {
                true => refused = Some(v),
                false => called = Some(v),
            }
        }
        let (refused, called) = (refused.unwrap(), called.unwrap());
        for refused in [&refused, &called] {
            assert_eq!(refused["error"]["code"], -32042, "{refused}");
            let asked = &refused["error"]["data"]["elicitations"][0];
            for said in [
                asked["message"].as_str().unwrap(),
                refused["error"]["message"].as_str().unwrap(),
            ] {
                assert!(said.contains(CLICK), "{said}");
                assert!(said.contains("127.0.0.1"), "{said}");
                assert!(!said.contains("Sign in to"), "{said}");
                assert!(!said.contains(DETAIL), "{said}");
            }
        }
        let asked = &refused["error"]["data"]["elicitations"][0];
        let page = asked["url"].as_str().unwrap();
        let id = &page[page.find("id=").unwrap() + 3..];
        let proxy = format!("http://127.0.0.1:{}", running.2.port);
        let web = reqwest::Client::builder().no_proxy().build().unwrap();
        let check = format!("{proxy}/.ssoxy/sign-in/session?id={id}");
        let checked = web.get(&check).send().await.unwrap().text().await.unwrap();
        let checked: Value = serde_json::from_str(&checked).unwrap();
        assert_eq!(checked["signed_in"], false, "{checked}");
        assert_eq!(checked["unreadable"], true, "{checked}");
        // The page is the user's own, on the loopback: it shows what the extension said.
        assert!(
            checked["message"]
                .as_str()
                .unwrap()
                .contains("Requested by ssoxy"),
            "{checked}"
        );
        let html = web.get(page).send().await.unwrap().text().await.unwrap();
        assert!(
            html.contains("ssoxy can&#39;t read your session for")
                || html.contains("ssoxy can't read your session for"),
            "{html}"
        );

        login.0.store(true, SeqCst);
        // The watch checks again after a wait that doubles up to 30 seconds: a ceiling for a slow
        // runner, not a time the test asserts.
        let slow = Duration::from_secs(120);
        skip_to(&mut answers, slow, |v| {
            v["method"] == "notifications/elicitation/complete"
        })
        .await;
        host.write_all(format!("{}\n", list(4)).as_bytes())
            .await
            .unwrap();
        let (_, listed) = skip_to(&mut answers, slow, |v| v["id"] == 4).await;
        assert!(listed["result"]["tools"].is_array(), "{listed}");
    }

    /// A source whose extension can't be reached until the user has started the browser (ADR
    /// 0043), then reads what `Login` does.
    struct Closed(Arc<Login>);

    /// What the extension's source says, with a path a host must never be told.
    const CLOSED: &str = "could not reach the ssoxy browser extension in Chrome at \
        /home/someone/.ssoxy/host-chrome.sock (No such file or directory). Start Chrome. If it is \
        already running, click the ssoxy extension's icon: it reconnects and shows what went wrong";
    /// What the host is told instead.
    const START: &str = "Start the browser that has the ssoxy extension";

    impl CookieSource for Closed {
        fn load(&self, target: &Url) -> Result<Found> {
            match self.0.0.load(SeqCst) {
                true => self.0.load(target),
                false => Err(crate::cookie::NotConnected {
                    why: CLOSED.into(),
                    ask: format!("{START}, and if it is running, click the extension's icon"),
                    stops: false,
                    unasked: true,
                }
                .into()),
            }
        }
        fn reads_silently(&self) -> bool {
            true
        }
    }

    /// A browser that isn't running starts the bridge anyway, which a host would show as failed
    /// otherwise: `initialize` is answered, and a listing and a call get the fixed words that say
    /// to start the browser, with no click to make and no path of the source's, and ssoxy's page
    /// shows what the source said. Once the browser is up the next call works, with no restart of
    /// the server.
    #[tokio::test]
    async fn a_browser_that_is_not_running_asks_to_start_it_and_works_once_it_is() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, running) = bridged(Arc::new(Closed(login.clone()))).await;
        let mut init = init(1);
        init["params"]["capabilities"] = json!({"elicitation": {"form": {}, "url": {}}});
        send(&mut host, &init).await;
        let first = answer_to(&mut answers, 1).await;
        assert_eq!(first["result"]["serverInfo"]["name"], "ssoxy", "{first}");
        let call = |id: u64| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "echo", "arguments": {"text": "hello"}}})
        };
        let lines = format!("{INITIALIZED}\n{}\n{}\n", list(2), call(3));
        host.write_all(lines.as_bytes()).await.unwrap();
        // The bridge handles requests side by side: their answers come in either order.
        let (mut listed, mut called) = (None, None);
        while listed.is_none() || called.is_none() {
            let v = next_where(&mut answers, |v| v["id"] == 2 || v["id"] == 3).await;
            match v["id"] == 2 {
                true => listed = Some(v),
                false => called = Some(v),
            }
        }
        let (listed, called) = (listed.unwrap(), called.unwrap());
        for refused in [&listed, &called] {
            assert_eq!(refused["error"]["code"], -32042, "{refused}");
            let asked = &refused["error"]["data"]["elicitations"][0];
            for said in [
                asked["message"].as_str().unwrap(),
                refused["error"]["message"].as_str().unwrap(),
            ] {
                assert!(said.contains(START), "{said}");
                assert!(
                    !said.contains("Allow") && !said.contains("Sign in to"),
                    "{said}"
                );
                assert!(!said.contains(DETAIL), "{said}");
            }
        }
        let page = called["error"]["data"]["elicitations"][0]["url"]
            .as_str()
            .unwrap();
        let id = &page[page.find("id=").unwrap() + 3..];
        let proxy = format!("http://127.0.0.1:{}", running.2.port);
        let web = reqwest::Client::builder().no_proxy().build().unwrap();
        let check = format!("{proxy}/.ssoxy/sign-in/session?id={id}");
        let checked = web.get(&check).send().await.unwrap().text().await.unwrap();
        let checked: Value = serde_json::from_str(&checked).unwrap();
        assert_eq!(checked["signed_in"], false, "{checked}");
        assert_eq!(checked["unreadable"], true, "{checked}");
        // The page and the 401 say what to do, never the source's path: that is on stderr.
        let shown = checked["message"].as_str().unwrap();
        assert!(
            shown.contains(START) && !shown.contains(DETAIL),
            "{checked}"
        );

        login.0.store(true, SeqCst);
        // The watch checks again after a wait that doubles up to 30 seconds: a ceiling for a slow
        // runner, not a time the test asserts.
        let slow = Duration::from_secs(120);
        skip_to(&mut answers, slow, |v| {
            v["method"] == "notifications/elicitation/complete"
        })
        .await;
        host.write_all(format!("{}\n", call(4)).as_bytes())
            .await
            .unwrap();
        let (_, answered) = skip_to(&mut answers, slow, |v| v["id"] == 4).await;
        // The server's own answer to the call, not another failure.
        assert_eq!(
            answered["result"]["content"][0]["text"], "hello",
            "{answered}"
        );
    }

    #[test]
    fn the_unreadable_codes_are_ssoxy_s_own() {
        use crate::proxy::{EXTENSION_NOT_CONNECTED, SESSION_UNREADABLE, is_unreadable};
        assert_eq!(
            EXTENSION_NOT_CONNECTED,
            crate::code::Code::ExtensionNotConnected.as_str()
        );
        assert!(is_unreadable(SESSION_UNREADABLE) && is_unreadable(EXTENSION_NOT_CONNECTED));
        assert!(!is_unreadable("session_expired"));
    }

    /// A host that doesn't open URLs reads the fixed words in the error, with the page after them.
    #[tokio::test]
    async fn a_host_that_does_not_open_urls_reads_the_click_in_the_error() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, _running) = bridged(Arc::new(Unallowed(login))).await;
        send(&mut host, &init(1)).await;
        answer_to(&mut answers, 1).await;
        let lines = format!("{INITIALIZED}\n{}\n", list(2));
        host.write_all(lines.as_bytes()).await.unwrap();
        let refused = answer_to(&mut answers, 2).await;
        let said = refused["error"]["message"].as_str().unwrap();
        assert!(
            said.starts_with("ssoxy: can't read your session for"),
            "{said}"
        );
        assert!(said.contains(CLICK) && !said.contains(DETAIL), "{said}");
    }

    /// A host that does not say it opens URLs still gets the sign-in page with its error, while
    /// ssoxy guides the sign-in as before: the proxy's own words say where to log in. Signed in,
    /// it hears that the tools changed, but nothing of an elicitation it never asked for.
    #[tokio::test]
    async fn a_host_that_does_not_open_urls_gets_the_page_too() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, running) = bridged(login.clone()).await;
        send(&mut host, &init(1)).await;
        let first = answer_to(&mut answers, 1).await;
        // No instructions, which a host would keep once the session is back.
        assert_eq!(first["result"]["serverInfo"]["name"], "ssoxy", "{first}");
        assert!(first["result"].get("instructions").is_none(), "{first}");
        let lines = format!("{INITIALIZED}\n{}\n", list(2));
        host.write_all(lines.as_bytes()).await.unwrap();
        let refused = answer_to(&mut answers, 2).await;
        assert_eq!(refused["error"]["code"], -32042, "{refused}");
        let page = refused["error"]["data"]["elicitations"][0]["url"].as_str();
        let proxy = format!("http://127.0.0.1:{}/.ssoxy/sign-in?id=", running.2.port);
        assert!(page.unwrap().starts_with(&proxy), "{refused}");

        login.0.store(true, SeqCst);
        let (before, _) = skip_to(&mut answers, Duration::from_secs(15), |v| {
            v["method"] == "notifications/tools/list_changed"
        })
        .await;
        let complete = "notifications/elicitation/complete";
        assert!(before.iter().all(|v| v["method"] != complete), "{before:?}");
    }

    /// A 2026-07-28 tool call from a host that opens URLs, signed out: `input_required` with
    /// ssoxy's page, and its retry waits for the session, then reaches the server without what was
    /// ssoxy's. A request that revision gives no `input_required` gets an error naming the page.
    #[tokio::test]
    async fn a_2026_call_signs_in_through_input_required() {
        let login = Arc::new(Login::default());
        let (mut host, mut answers, _running) = bridged(login.clone()).await;
        let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {"elicitation": {"url": {}}}});
        let listing = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list",
            "params": {"_meta": meta}});
        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "where", "arguments": {"region": "eu"}, "_meta": meta}});
        host.write_all(format!("{listing}\n{call}\n").as_bytes())
            .await
            .unwrap();
        let (mut refused, mut asked) = (Value::Null, Value::Null);
        for _ in 0..2 {
            let line = answers.next_line().await.unwrap().unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            match v["id"].as_u64() {
                Some(1) => refused = v,
                _ => asked = v,
            }
        }
        assert_eq!(refused["error"]["code"], -32000, "{refused}");
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(message.contains("/.ssoxy/sign-in?id="), "{message}");

        let result = &asked["result"];
        assert_eq!(result["resultType"], "input_required", "{asked}");
        assert_eq!(result["requestState"], sign_in::SIGN_IN_STATE);
        let request = &result["inputRequests"]["sign-in"];
        assert_eq!(request["method"], "elicitation/create");
        assert_eq!(request["params"]["mode"], "url");

        // Declined: the call fails at once, with the page in its message.
        let mut declined = call.clone();
        declined["id"] = json!(4);
        declined["params"]["requestState"] = json!(sign_in::SIGN_IN_STATE);
        declined["params"]["inputResponses"] = json!({"sign-in": {"action": "decline"}});
        send(&mut host, &declined).await;
        let refused = answer_to(&mut answers, 4).await;
        assert_eq!(refused["error"]["code"], -32000, "{refused}");
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(message.contains("/.ssoxy/sign-in?id="), "{message}");

        let mut retry = call.clone();
        retry["id"] = json!(3);
        retry["params"]["requestState"] = json!(sign_in::SIGN_IN_STATE);
        retry["params"]["inputResponses"] = json!({"sign-in": {"action": "accept"}});
        host.write_all(format!("{retry}\n").as_bytes())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        login.0.store(true, SeqCst);
        let answered = answer_to(&mut answers, 3).await;
        let text = &answered["result"]["content"][0]["text"];
        assert_eq!(text, "region=eu", "{answered}");
    }

    /// The proxy's `Retry-After` on a 401 from a read older than the request: the request waits
    /// for the next read and goes on, as a login that finished meanwhile allows.
    #[tokio::test]
    async fn a_request_waits_for_the_proxy_s_next_read() {
        let login = Arc::new(Login::default());
        login.0.store(true, SeqCst);
        let (mut host, mut answers, running) = bridged(login.clone()).await;
        send(&mut host, &init(1)).await;
        let first = answer_to(&mut answers, 1).await;
        assert_eq!(first["result"]["serverInfo"]["name"], "fake", "{first}");
        initialized(&mut host, &running.0).await;

        running.0.sign_out(true);
        login.0.store(false, SeqCst);
        tokio::time::sleep(REREAD_AFTER).await;
        send(&mut host, &list(2)).await;
        let refused = answer_to(&mut answers, 2).await;
        assert_eq!(refused["error"]["code"], -32042, "{refused}");

        // Right after that read: the proxy says when it reads again, and the request waits.
        let sent = std::time::Instant::now();
        send(&mut host, &list(3)).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        running.0.sign_out(false);
        login.0.store(true, SeqCst);
        let listed = answer_to(&mut answers, 3).await;
        assert!(listed["result"]["tools"].is_array(), "{listed}");
        let took = sent.elapsed();
        assert!(took >= Duration::from_secs(2), "{took:?}");
    }

    /// The proxy guides nothing for a request whose refusal the host shows as a URL elicitation
    /// (`tools/call`) or for the bridge's own (its `DELETE` at exit), and guides one the host
    /// doesn't show (`tools/list`, which Claude Code only logs). Its header never reaches the
    /// server.
    #[tokio::test]
    async fn only_a_refusal_the_host_shows_leaves_the_sign_in_to_it() {
        let login = Arc::new(Login::default());
        login.0.store(true, SeqCst);
        let (mut host, mut answers, running) = bridged(login.clone()).await;
        let mut init = init(1);
        init["params"]["capabilities"] = json!({"elicitation": {"url": {}}});
        send(&mut host, &init).await;
        answer_to(&mut answers, 1).await;
        initialized(&mut host, &running.0).await;
        let call = |id: u64| {
            json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "where", "arguments": {}}})
        };
        // Signed in, it reaches the server, without ssoxy's header.
        send(&mut host, &call(2)).await;
        let answered = answer_to(&mut answers, 2).await;
        assert!(answered["error"]["code"] != -32042, "{answered}");

        running.0.sign_out(true);
        login.0.store(false, SeqCst);
        tokio::time::sleep(REREAD_AFTER).await;
        let target = Url::parse(&format!("{}/mcp", running.0.origin())).unwrap();
        let opened = crate::expiry::login::path(&target, Some(running.1.path()), "login").unwrap();
        // The start's first request, before the proxy's first read, opened it already.
        std::fs::remove_file(&opened).unwrap();
        send(&mut host, &call(3)).await;
        let refused = answer_to(&mut answers, 3).await;
        assert_eq!(refused["error"]["code"], -32042, "{refused}");
        assert!(
            !opened.exists(),
            "the proxy opened the login page for a tool call"
        );
        send(&mut host, &list(4)).await;
        let refused = answer_to(&mut answers, 4).await;
        assert_eq!(refused["error"]["code"], -32042, "{refused}");
        assert!(
            opened.exists(),
            "the proxy left a listing's sign-in to the host"
        );
        // Nor for the bridge's own requests, such as its `DELETE` once the host has left.
        std::fs::remove_file(&opened).unwrap();
        drop(host);
        while answers.next_line().await.unwrap().is_some() {}
        assert!(
            !opened.exists(),
            "the bridge's DELETE at exit opened the login page"
        );
        let log = running.0.log();
        assert!(!log.contains(&"got ssoxy-sign-in".to_owned()), "{log:?}");
    }

    /// A source whose read costs the user something (a capture, an Allow click) is read for a
    /// host's request, but never for the bridge's own checks while it waits.
    #[tokio::test]
    async fn the_watch_starts_no_read_that_costs_the_user() {
        struct Costly(Login);
        impl CookieSource for Costly {
            fn load(&self, target: &Url) -> Result<Found> {
                self.0.load(target)
            }
            fn reread_after(&self) -> Duration {
                Duration::from_secs(4)
            }
        }
        let source = Arc::new(Costly(Login::default()));
        let (mut host, mut answers, _running) = bridged(source.clone()).await;
        send(&mut host, &init(1)).await;
        let first = answer_to(&mut answers, 1).await;
        assert_eq!(first["result"]["serverInfo"]["name"], "ssoxy", "{first}");
        // The start counts as a read: the next may come 4 seconds after it. The watch checks 3
        // and 9 seconds after the refusal, and the second would read.
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(source.0.1.load(SeqCst), 0);
        send(&mut host, &list(2)).await;
        answer_to(&mut answers, 2).await;
        assert_eq!(source.0.1.load(SeqCst), 1);
    }

    /// A read the user declined ("Not now" to the screen) is no sign-out: the host gets the
    /// proxy's words as an error, and no sign-in to ask for, which would ask again.
    #[tokio::test]
    async fn a_declined_read_asks_for_no_sign_in() {
        struct Asks(std::sync::atomic::AtomicBool);
        impl CookieSource for Asks {
            fn load(&self, _: &Url) -> Result<Found> {
                match self.0.load(SeqCst) {
                    true => Err(crate::takeover::Declined("you said Not now".into()).into()),
                    false => Err(NoCookies("log in first".into()).into()),
                }
            }
        }
        let source = Arc::new(Asks(true.into()));
        let (mut host, mut answers, _running) = bridged(source.clone()).await;
        send(&mut host, &init(1)).await;
        let declined = answer_to(&mut answers, 1).await;
        assert_eq!(declined["error"]["code"], -32000, "{declined}");
        let message = declined["error"]["message"].as_str().unwrap();
        assert!(message.contains("you said Not now"), "{message}");

        // Signed out at `initialize`, then declined at a request's check of the session.
        source.0.store(false, SeqCst);
        tokio::time::sleep(REREAD_AFTER).await;
        send(&mut host, &init(2)).await;
        let first = answer_to(&mut answers, 2).await;
        assert_eq!(first["result"]["serverInfo"]["name"], "ssoxy", "{first}");
        source.0.store(true, SeqCst);
        tokio::time::sleep(REREAD_AFTER).await;
        send(&mut host, &list(3)).await;
        let declined = answer_to(&mut answers, 3).await;
        assert_eq!(declined["error"]["code"], -32000, "{declined}");
        let message = declined["error"]["message"].as_str().unwrap();
        assert!(message.contains("you said Not now"), "{message}");
    }

    #[test]
    fn parses_events_split_anywhere() {
        // The last event never ends, so its id is not the stream's yet.
        let stream = b"id: 7\nretry: 250\ndata:\n\n: comment\nevent: message\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata: x\r\rdata: y\n\nid: 8\ndata: cut";
        // Fed whole, and in pieces that split lines anywhere, `\r\n` included.
        for size in [stream.len(), 1, 2, 3, 5, 7] {
            let mut sse = Sse::default();
            let events: Vec<_> = stream.chunks(size).flat_map(|c| sse.feed(c)).collect();
            assert_eq!(events, ["", "{\"a\":\n1}", "x", "y"], "chunks of {size}");
            assert_eq!(sse.id.as_deref(), Some("7"), "chunks of {size}");
            assert_eq!(sse.retry, Some(250));
        }
    }

    #[test]
    fn a_retry_of_zero_still_waits() {
        let mut sse = Sse::default();
        sse.feed(b"retry: 0\ndata: x\n\n");
        assert_eq!(sse.retry, Some(0));
        assert_eq!(retry_wait(0), MIN_RETRY);
        assert_eq!(retry_wait(100), MIN_RETRY);
        assert_eq!(retry_wait(2500), Duration::from_millis(2500));
    }

    #[test]
    fn scans_a_long_line_once() {
        let mut sse = Sse::default();
        for _ in 0..1000 {
            assert!(sse.feed(&[b'x'; 1000]).is_empty());
            assert_eq!(sse.scanned, sse.buf.len());
        }
        assert_eq!(sse.feed(b"\r").len(), 0);
        assert_eq!(
            sse.scanned,
            sse.buf.len() - 1,
            "a lone `\\r` waits for its `\\n`"
        );
    }

    #[test]
    fn tells_the_host_the_status_but_not_the_body() {
        let page = "<p>Cookie: sid=secret</p>\n";
        let e = why(StatusCode::BAD_GATEWAY, "text/html; charset=utf-8", page);
        assert_eq!(e, "the MCP server answered HTTP 502 (text/html)");
        assert_eq!(
            why(StatusCode::BAD_GATEWAY, "", ""),
            "the MCP server answered HTTP 502"
        );
        // The proxy's own words, in text or, to a client that takes JSON like the bridge, in JSON.
        let own = why(StatusCode::UNAUTHORIZED, "text/plain", "ssoxy: expired");
        assert_eq!(own, "expired");
        let json = r#"{"error":"session_expired","message":"ssoxy: the session expired; log in"}"#;
        let own = why(StatusCode::UNAUTHORIZED, "application/json", json);
        assert_eq!(own, "the session expired; log in");
        // A server's own JSON error stays out too.
        let theirs = r#"{"message":"no, sid=secret"}"#;
        let e = why(StatusCode::FORBIDDEN, "application/json", theirs);
        assert_eq!(e, "the MCP server answered HTTP 403 (application/json)");
    }

    #[test]
    fn keeps_json_whole_on_one_line() {
        assert_eq!(
            one_line("{\n  \"a\": \"x\\ny\"\r\n}\n"),
            "{  \"a\": \"x\\ny\"}"
        );
    }

    #[test]
    fn encodes_header_values_as_the_spec_says() {
        assert_eq!(encode("us-west1"), "us-west1");
        assert_eq!(encode("Hello, 世界"), "=?base64?SGVsbG8sIOS4lueVjA==?=");
        assert_eq!(encode(" padded "), "=?base64?IHBhZGRlZCA=?=");
        assert_eq!(encode("line1\nline2"), "=?base64?bGluZTEKbGluZTI=?=");
        assert_eq!(
            encode("=?base64?literal?="),
            "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="
        );
    }

    #[test]
    fn finds_the_arguments_a_schema_mirrors_into_headers() {
        let schema = json!({"type": "object", "properties": {
            "region": {"type": "string", "x-mcp-header": "Region"},
            "query": {"type": "string"},
            "opts": {"type": "object", "properties": {"dry": {"type": "boolean", "x-mcp-header": "Dry"}}},
        }});
        let mut found = header_params(&schema).unwrap();
        found.sort();
        let want = [
            (vec!["opts".into(), "dry".into()], "Dry".into()),
            (vec!["region".into()], "Region".into()),
        ];
        assert_eq!(found, want);
    }

    #[test]
    fn refuses_annotations_the_spec_forbids() {
        let bad = [
            json!({"properties": {"a": {"type": "string", "x-mcp-header": ""}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "Two Words"}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": 7}}}),
            json!({"properties": {"a": {"type": "number", "x-mcp-header": "A"}}}),
            json!({"properties": {"a": {"type": "string", "x-mcp-header": "A"},
                                  "b": {"type": "string", "x-mcp-header": "a"}}}),
            json!({"properties": {"a": {"type": "array", "items": {"type": "string", "x-mcp-header": "A"}}}}),
            json!({"properties": {"a": {"oneOf": [{"type": "string", "x-mcp-header": "A"}]}}}),
            json!({"$defs": {"a": {"type": "string", "x-mcp-header": "A"}}}),
            json!({"type": "string", "x-mcp-header": "Root"}),
        ];
        for schema in bad {
            assert!(header_params(&schema).is_err(), "{schema}");
        }
    }
}
