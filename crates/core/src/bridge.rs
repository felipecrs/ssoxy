//! `mcp`: a remote MCP server behind a browser login, as a local stdio server.
//!
//! An MCP host starts `ssoxy-<method> mcp <url>`. [`McpArgs::into_run`] turns that into a `run`:
//! core reads the session, starts the loopback proxy, and starts this same binary again as the
//! command, in bridge mode ([`serve_if_child`]). The bridge reads JSON-RPC messages from stdin, sends
//! each to the remote server's Streamable HTTP endpoint through the proxy, and writes what comes back
//! to stdout. The session, its expiry, the re-read and the login page are the proxy's, so they work
//! exactly as for `run`, and the bridge never holds a cookie. See docs/adr/0010-remote-mcp-servers.md.
//!
//! The bridge moves messages and leaves them alone: the host and the server negotiate the protocol
//! between themselves. It speaks both shapes of the transport: the 2025-03-26 to 2025-11-25 one
//! (sessions, the GET stream, resumable streams, DELETE) and the 2026-07-28 one (request metadata
//! headers, closing the stream to cancel).
use crate::{config::RunArgs, notify::Notify};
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

/// The argument that starts the bridge half (see [`serve_if_child`]).
const CHILD: &str = "mcp-bridge";
/// The proxy's URL for the MCP endpoint, which `run` rewrites from the remote one.
const URL_ENV: &str = "SSOXY_MCP_URL";
/// The proxy's per-run token, which `run` puts here.
const TOKEN_ENV: &str = "SSOXY_MCP_TOKEN";
/// Set by a method whose upstream answers only once a response is complete (`ssoxy-browser`), so
/// the bridge never opens the GET stream: there it would deliver nothing and hold a request open.
pub const NO_STREAM_ENV: &str = "SSOXY_MCP_NO_STREAM";
/// Where a 2026-07-28 request carries its protocol version.
const META_VERSION: &str = "/params/_meta/io.modelcontextprotocol~1protocolVersion";
/// How long a notification or response from the host may take to be accepted before the next
/// message goes out anyway.
const IN_ORDER: Duration = Duration::from_secs(10);
/// How long the DELETE that ends the session may take at exit.
const CLOSE: Duration = Duration::from_secs(5);
/// Longest wait between attempts to reopen the GET stream.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// How many times a response stream that broke off is resumed before the request fails.
const RESUMES: u32 = 3;

/// The `mcp` subcommand: what to bridge, and the parts of `run` that apply to it.
#[derive(Args, Debug, Clone)]
pub struct McpArgs {
    /// The remote MCP server's endpoint, e.g. https://mcp.example.org/mcp
    pub url: Url,
    /// URL opened in the browser on session expiry (default: the server's origin).
    #[arg(long)]
    pub login_url: Option<Url>,
    /// Desktop notifications when you must act (log in, quit the browser, ...). `auto` turns them
    /// off when `CI` is set. stderr gets every message either way.
    #[arg(long, value_enum, env = "SSOXY_NOTIFY", default_value_t = Notify::Auto)]
    pub notify: Notify,
    /// Test hook: seed the jar with `name=value` directly instead of reading a browser. Repeatable. Hidden.
    #[arg(long = "seed-cookie", value_name = "NAME=VALUE", hide = true)]
    pub seed_cookie: Vec<String>,
    /// Test hook: never open a real browser on expiry. Hidden.
    #[arg(long, hide = true)]
    pub no_open: bool,
    /// Test hook: directory for the login dedupe file instead of the OS cache dir. Hidden.
    #[arg(long, hide = true, env = "SSOXY_STATE_DIR")]
    pub state_dir: Option<PathBuf>,
}

impl McpArgs {
    /// The `run` behind `mcp`: the proxy attaches the session for the server's URL, and the command
    /// is this binary's own bridge, pointed at the proxy.
    pub fn into_run(self) -> Result<RunArgs> {
        if !matches!(self.url.scheme(), "http" | "https") {
            anyhow::bail!("the MCP server's URL must start with https:// or http://");
        }
        let origin = Url::parse(&self.url.origin().ascii_serialization())?;
        let exe = std::env::current_exe()
            .context("finding ssoxy's own path")?
            .into_os_string()
            .into_string()
            .map_err(|p| anyhow!("ssoxy's own path is not valid Unicode: {p:?}"))?;
        Ok(RunArgs {
            // The whole URL, not just the origin, so cookies scoped to the endpoint's path are read.
            target: self.url.clone(),
            env: vec![(URL_ENV.to_owned(), self.url.to_string())],
            token_env: TOKEN_ENV.to_owned(),
            // The endpoint itself is no page to log in on.
            login_url: Some(self.login_url.unwrap_or(origin)),
            no_xhr_header: false,
            port: 0,
            notify: self.notify,
            seed_cookie: self.seed_cookie,
            no_open: self.no_open,
            state_dir: self.state_dir,
            command: vec![exe, CHILD.to_owned()],
        })
    }
}

/// The bridge half of `mcp`. When `run` started this binary as its command, speak MCP on stdio to
/// the proxy's URL, then exit; otherwise return at once. A method binary with `mcp` calls this first
/// in `main`, before parsing its CLI, so the bridge never touches the method's own code.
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
    let url = Url::parse(&var(URL_ENV)?).context("parsing the bridge's URL")?;
    let token = var(TOKEN_ENV)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")?
        .block_on(serve(url, token, tokio::io::stdin(), tokio::io::stdout()))
}

/// Bridge the JSON-RPC messages on `input` to the Streamable HTTP endpoint at `url` and write what
/// comes back to `output`, one message per line, until `input` ends. `token` goes in
/// `Authorization` on every request, for ssoxy's proxy. At the end it waits for the requests still
/// running, then ends the MCP session.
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
        http: reqwest::Client::builder()
            .no_proxy() // the proxy is on loopback; HTTP_PROXY must not catch it
            .build()
            .context("building the bridge's HTTP client")?,
        url,
        auth: HeaderValue::from_str(&format!("Bearer {token}")).context("the proxy's token")?,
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
            // shortcut: a batch is waited for like a notification, so one whose answer takes longer
            // than IN_ORDER is dropped; batching left the protocol in 2025-06-18.
            _ => {
                if method == "notifications/cancelled"
                    && let Some(id) = msg.pointer("/params/requestId")
                    && let Some(p) = bridge.state().pending.remove(&id.to_string())
                {
                    if let Some(a) = p.abort {
                        a.abort();
                    }
                    // In 2026-07-28, closing the response stream is the cancellation.
                    if p.modern {
                        continue;
                    }
                }
                let sent = tokio::time::timeout(IN_ORDER, bridge.exchange(&line, &msg, None)).await;
                match sent {
                    Ok(Ok(())) if method == "notifications/initialized" => {
                        if std::env::var_os(NO_STREAM_ENV).is_none() {
                            bridge.state().wants_stream = true;
                            bridge.listen();
                        }
                    }
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => eprintln!("ssoxy: could not send {}: {e}", what(&msg)),
                    Err(_) => eprintln!(
                        "ssoxy: the MCP server took too long to accept {}",
                        what(&msg)
                    ),
                }
            }
        }
    }

    // The host is done. Answer what is still running, except streams that never end by themselves.
    {
        let mut s = bridge.state();
        s.wants_stream = false;
        let long = s
            .pending
            .values()
            .filter(|p| p.long)
            .filter_map(|p| p.abort.as_ref());
        long.chain(s.listener.as_ref()).for_each(AbortHandle::abort);
    }
    while tasks.join_next().await.is_some() {}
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
}

struct Pending {
    abort: Option<AbortHandle>,
    /// It carries its protocol version (2026-07-28 and later), so cancelling closes its stream.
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

    async fn write(&self, line: String) {
        // The writer only stops when stdout is gone, and then nobody is listening.
        let _ = self.out.send(line).await;
    }

    /// One request from the host: send it, forward the answer, or answer with the error.
    async fn request(self: Arc<Self>, raw: String, msg: Value) {
        let id = &msg["id"];
        let result = self.exchange(&raw, &msg, Some(id)).await;
        self.state().pending.remove(&id.to_string());
        if let Err(e) = result {
            eprintln!("ssoxy: {}: {e}", what(&msg));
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
        if method == "initialize" {
            self.state().initialize = Some(msg.clone());
        }
        let mut retried = false;
        loop {
            let session = self
                .state()
                .session
                .clone()
                .filter(|_| method != "initialize");
            let resp = self.post(raw, msg, session.as_deref()).await?;
            let status = resp.status();
            // The spec: a 404 to a request with a session id means the session is gone, and the
            // client starts a new one. Without an id it is an ordinary 404.
            if status == StatusCode::NOT_FOUND
                && !retried
                && let Some(stale) = &session
            {
                self.reinitialize(stale).await?;
                retried = true;
                continue;
            }
            if !status.is_success() {
                return self.failed(resp, own).await;
            }
            if method == "initialize" {
                self.state().session = header(&resp, "mcp-session-id");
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
            if let Some(answer) = self.read(resp, own, keep).await? {
                self.learn(&answer);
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

    /// Note what an answer to `initialize` or `tools/list` tells the transport. Returns whether the
    /// answer is a result, not an error.
    fn learn(&self, answer: &str) -> bool {
        let v: Value = serde_json::from_str(answer).unwrap_or_default();
        let mut s = self.state();
        if let Some(version) = v.pointer("/result/protocolVersion").and_then(Value::as_str) {
            s.version = Some(version.to_owned());
        }
        for tool in v
            .pointer("/result/tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(name) = tool.get("name").and_then(Value::as_str) {
                let mut found = vec![];
                header_params(&tool["inputSchema"], &mut vec![], &mut found);
                s.params.insert(name.to_owned(), found);
            }
        }
        v.get("result").is_some()
    }

    /// The server ended the session that `stale` named: send the host's `initialize` again (without
    /// a session id) and `notifications/initialized`, as mcp-remote does. Whatever the server kept
    /// for the old session (subscriptions, log level) is gone.
    async fn reinitialize(self: &Arc<Self>, stale: &str) -> Result<(), String> {
        let _one = self.reinit.lock().await;
        let mut init = {
            let mut s = self.state();
            if s.session.as_deref() != Some(stale) {
                return Ok(()); // another request already started a new one
            }
            s.session = None;
            if let Some(l) = s.listener.take() {
                l.abort();
            }
            s.initialize
                .clone()
                .ok_or("the MCP server ended a session ssoxy never started")?
        };
        eprintln!("ssoxy: the MCP server ended the session; starting a new one");
        let id = json!("ssoxy-reinitialize");
        init["id"] = id.clone();
        let resp = self.post(&init.to_string(), &init, None).await?;
        if !resp.status().is_success() {
            return Err(format!(
                "starting a new MCP session failed: HTTP {}",
                resp.status()
            ));
        }
        self.state().session = header(&resp, "mcp-session-id");
        let answer = self.read(resp, Some(&id), true).await?.unwrap_or_default();
        if !self.learn(&answer) {
            return Err(format!("starting a new MCP session failed: {answer}"));
        }
        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let session = self.state().session.clone();
        self.post(&initialized.to_string(), &initialized, session.as_deref())
            .await?;
        if self.state().wants_stream {
            self.listen();
        }
        Ok(())
    }

    /// An HTTP error. A JSON-RPC error that answers `own` is the answer (2026-07-28 servers send
    /// their validation errors this way); anything else becomes the error the host sees.
    async fn failed(&self, resp: Response, own: Option<&Value>) -> Result<(), String> {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if let Some(id) = own
            && let Ok(v) = serde_json::from_str::<Value>(&body)
            && v.get("id") == Some(id)
            && v.get("error").is_some()
        {
            self.write(one_line(&body)).await;
            return Ok(());
        }
        let body = body.trim();
        // ssoxy's proxy speaks for itself: the session expired, the browser could not be read, ...
        if let Some(own) = body.strip_prefix("ssoxy: ") {
            return Err(own.to_owned());
        }
        let mut msg = format!("the MCP server answered HTTP {}", status.as_u16());
        if !body.is_empty() {
            let cut: String = body.chars().take(500).collect();
            msg.push_str(&format!(": {cut}"));
        }
        Err(msg)
    }

    /// Read the messages in one response (one JSON object, or an event stream) and forward them. The
    /// answer to `own` is returned instead when `keep` is set. A stream that breaks off before that
    /// answer is resumed with `Last-Event-ID`, when the server gave its events ids.
    async fn read(
        &self,
        mut resp: Response,
        own: Option<&Value>,
        keep: bool,
    ) -> Result<Option<String>, String> {
        let kind = header(&resp, "content-type")
            .unwrap_or_default()
            .to_ascii_lowercase();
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
        let mut resumes = 0;
        loop {
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("reading the stream: {e}"))?
            {
                for data in sse.feed(&chunk) {
                    if let Some(answer) = self.deliver(&data, own, keep).await {
                        return Ok(answer);
                    }
                }
            }
            // The stream ended. Notifications need nothing more; a request needs its answer.
            let Some(last) = sse
                .id
                .clone()
                .filter(|_| own.is_some() && resumes < RESUMES)
            else {
                return match own {
                    Some(_) => Err("the MCP server closed the stream without answering".into()),
                    None => Ok(None),
                };
            };
            resumes += 1;
            tokio::time::sleep(Duration::from_millis(sse.retry.unwrap_or(1000))).await;
            sse = Sse {
                id: sse.id,
                retry: sse.retry,
                ..Sse::default()
            }; // drop the cut-off event
            let session = self.state().session.clone();
            resp = self.get(session.as_deref(), Some(&last)).await?;
            if !resp.status().is_success() {
                return Err(format!(
                    "resuming the stream failed: HTTP {}",
                    resp.status()
                ));
            }
        }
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
    /// request. It closes on a 405 (the server has none), when the session ends, and on an auth
    /// failure, which would make the proxy re-read the browser on every retry: the next request
    /// that works opens it again.
    fn listen(self: &Arc<Self>) {
        let b = self.clone();
        let task = tokio::spawn(async move {
            let (mut last, mut wait) = (None::<String>, Duration::from_secs(1));
            loop {
                let session = b.state().session.clone();
                match b.get(session.as_deref(), last.as_deref()).await {
                    Ok(resp) if resp.status().is_success() => {
                        wait = Duration::from_secs(1);
                        let mut sse = Sse::default();
                        let mut resp = resp;
                        while let Ok(Some(chunk)) = resp.chunk().await {
                            for data in sse.feed(&chunk) {
                                b.deliver(&data, None, false).await;
                            }
                        }
                        last = sse.id.or(last);
                        wait = sse.retry.map_or(wait, Duration::from_millis);
                    }
                    Ok(resp) if resp.status().is_client_error() => break,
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
        if let Some(old) = self.state().listener.replace(task.abort_handle()) {
            old.abort();
        }
    }

    /// Ends the MCP session at exit, as the spec asks. A 405 (the server keeps sessions until they
    /// expire) is fine.
    async fn close(&self) {
        let session = self.state().session.clone();
        if let Some(s) = session {
            let req = self
                .http
                .delete(self.url.clone())
                .headers(self.headers(None, Some(&s)));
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
    ) -> Result<Response, String> {
        let mut req = self
            .http
            .request(Method::GET, self.url.clone())
            .headers(self.headers(None, session))
            .header(ACCEPT, "text/event-stream");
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

/// The arguments a tool's input schema mirrors into headers: every property reached from the root
/// through `properties` alone that has an `x-mcp-header`, as (path, header name).
/// shortcut: annotations that break the spec's rules are used as they are, not rejected with their
/// tool; add the checks if a server ever relies on a host to filter them.
fn header_params(schema: &Value, path: &mut Vec<String>, found: &mut Vec<(Vec<String>, String)>) {
    for (name, prop) in schema
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        path.push(name.clone());
        if let Some(h) = prop.get("x-mcp-header").and_then(Value::as_str) {
            found.push((path.clone(), h.to_owned()));
        }
        header_params(prop, path, found);
        path.pop();
    }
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
    id: Option<String>,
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
        self.buf.drain(..start);
        self.scanned -= start;
        events
    }

    fn line(&mut self, line: &str) -> Option<String> {
        if line.is_empty() {
            let mut data = std::mem::take(&mut self.data);
            data.pop()?; // nothing in it: no event
            return Some(data);
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" if !value.contains('\0') => self.id = Some(value.to_owned()),
            "retry" => self.retry = value.parse().ok().or(self.retry),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_events_split_anywhere() {
        let stream = b"id: 7\nretry: 250\ndata:\n\n: comment\nevent: message\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\ndata: x\r\rdata: y\n\n";
        // Fed whole, and one byte at a time, including between `\r` and `\n`.
        for size in [stream.len(), 1] {
            let mut sse = Sse::default();
            let events: Vec<_> = stream.chunks(size).flat_map(|c| sse.feed(c)).collect();
            assert_eq!(events, ["", "{\"a\":\n1}", "x", "y"], "chunks of {size}");
            assert_eq!(sse.id.as_deref(), Some("7"));
            assert_eq!(sse.retry, Some(250));
        }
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
        let mut found = vec![];
        header_params(&schema, &mut vec![], &mut found);
        found.sort();
        let want = [
            (vec!["opts".into(), "dry".into()], "Dry".into()),
            (vec!["region".into()], "Region".into()),
        ];
        assert_eq!(found, want);
    }
}
