//! `serve` (ADR 0014): a remote MCP server as a Streamable HTTP endpoint on loopback,
//! for hosts that connect to a URL instead of starting a stdio server.
//!
//! ssoxy is the endpoint's OAuth authorization server. A host without a token gets a 401 that
//! points at ssoxy's metadata, so it shows the server as needing sign-in. The host's sign-in opens
//! ssoxy's page in the browser, which guides the browser sign-in and lets the host in once ssoxy
//! reads the session. With a token, requests go through ssoxy's proxy as `mcp`'s do. When the
//! session expires, the host gets a 401 again and a refresh is refused, so it signs in again.
//! Tokens outlast a restart, so a host that starts `serve` again stays signed in. Connections from
//! other users' programs are refused (`peer`).
pub(crate) mod peer;

use crate::{
    ask::{self, Ask},
    bridge::McpArgs,
    cookie::CookieSource,
    notify::{self, Notify},
    proxy,
    upstream::{BoxErr, CookieReplayUpstream, RespBody, http_client},
};
use anyhow::{Context, Result, anyhow};
use base64::Engine;
use bytes::Bytes;
use clap::Args;
use futures_util::TryStreamExt;
use http_body_util::{BodyExt, Full, Limited, StreamBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Frame, Incoming},
    header::{self, HeaderMap},
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};
use tokio::net::TcpListener;
use url::{Host, Url};

/// How long an access token lasts. The host refreshes it after that, which ssoxy refuses while the
/// session is out, so the host signs in again.
const ACCESS_TTL: Duration = Duration::from_secs(3600);
/// How long a refresh token lasts unused. Each use replaces it.
const REFRESH_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
/// How long an authorization code may wait for the host to redeem it.
const CODE_TTL: Duration = Duration::from_secs(60);
/// How long the sign-in page may stay open.
const PAGE_TTL: Duration = Duration::from_secs(30 * 60);
/// How a `client_id` from `/register` starts: the rest is its registration, in JSON, base64url.
const REGISTERED: &str = "ssoxy-registered.";
const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;
/// Cap on a buffered MCP request body, as the proxy's.
const MAX_BODY: usize = 16 * 1024 * 1024;

#[derive(Args, Debug)]
pub struct ServeArgs {
    /// The remote MCP server's endpoint, e.g. https://mcp.example.org/mcp
    pub url: Url,
    /// Port on 127.0.0.1 for the MCP endpoint, http://127.0.0.1:<PORT>/mcp. Fixed, so a host's
    /// configuration can hold it.
    #[arg(long)]
    pub port: u16,
    /// URL the sign-in page opens (default: the server's origin).
    #[arg(long)]
    pub login_url: Option<Url>,
    /// Test hook: directory for the login dedupe file and the tokens instead of the OS cache dir.
    /// Hidden.
    #[arg(long, hide = true, env = "SSOXY_STATE_DIR")]
    pub state_dir: Option<PathBuf>,
}

/// Serve `args.url` on loopback, with the session `source` reads, until Ctrl-C, Ctrl-Break or
/// SIGTERM. Returns the exit code.
pub async fn serve(args: ServeArgs, source: Arc<dyn CookieSource>) -> Result<u8> {
    // Registered before anything else, so a stop that comes early is not lost.
    let mut stop = Stop::listen()?;
    let url = args.url.clone();
    let port = start(args, source).await?;
    crate::eprintln!(
        "ssoxy: serving {url} at http://127.0.0.1:{port}/mcp; add that URL to your MCP host as a \
         Streamable HTTP server"
    );
    let why = stop.recv().await;
    crate::eprintln!("ssoxy: stopped serving {url} on {why}");
    Ok(0)
}

/// The signals that stop `serve`. Each token is saved when issued, so stopping needs no cleanup.
struct Stop {
    #[cfg(unix)]
    int: tokio::signal::unix::Signal,
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(windows)]
    ctrl_c: tokio::signal::windows::CtrlC,
    #[cfg(windows)]
    ctrl_break: tokio::signal::windows::CtrlBreak,
}

impl Stop {
    fn listen() -> Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            Ok(Self {
                int: signal(SignalKind::interrupt()).context("listening for SIGINT")?,
                term: signal(SignalKind::terminate()).context("listening for SIGTERM")?,
            })
        }
        #[cfg(windows)]
        {
            use tokio::signal::windows::{ctrl_break, ctrl_c};
            Ok(Self {
                ctrl_c: ctrl_c().context("listening for Ctrl-C")?,
                ctrl_break: ctrl_break().context("listening for Ctrl-Break")?,
            })
        }
    }

    /// The name of the next signal.
    async fn recv(&mut self) -> &'static str {
        #[cfg(unix)]
        {
            tokio::select! {
                _ = self.int.recv() => "SIGINT",
                _ = self.term.recv() => "SIGTERM",
            }
        }
        #[cfg(windows)]
        {
            tokio::select! {
                _ = self.ctrl_c.recv() => "Ctrl-C",
                _ = self.ctrl_break.recv() => "Ctrl-Break",
            }
        }
    }
}

/// Start serving in the background and return the port: `args.port`, or a free one for 0.
pub async fn start(args: ServeArgs, source: Arc<dyn CookieSource>) -> Result<u16> {
    // The host's sign-in replaces the dialogs and notifications: ssoxy's page guides it.
    notify::init(Notify::Never);
    ask::init(Ask::Never);
    let run = McpArgs {
        url: args.url.clone(),
        login_url: args.login_url,
        notify: Notify::Never,
        ask: Ask::Never,
        seed_cookie: Vec::new(),
        no_open: true,
        state_dir: args.state_dir,
    }
    .into_run()?;
    // First, so a port in use fails at once, before anything else starts.
    let listener = listen(args.port).await?;
    let port = listener.local_addr()?.port();
    // Read on the first request that needs the session: a service may start before the browser.
    let upstream = CookieReplayUpstream::new(run.target.clone(), Vec::new(), source.clone())?
        .in_state_dir(run.state_dir.clone())
        .started(None)
        .await;
    let secret = random();
    let proxy = proxy::start_for_serve(&run, upstream, secret.clone()).await?;

    // Per port as well as per site: each port is its own authorization server.
    let tokens = crate::expiry::login::path(
        &run.target,
        run.state_dir.as_deref(),
        &format!("serve-{port}.json"),
    );
    let path = &args.url[url::Position::BeforePath..url::Position::AfterQuery];
    let front = Arc::new(Front {
        port,
        site: args.url.origin().ascii_serialization(),
        login_url: run.login_url.clone().unwrap_or_else(|| run.target.clone()),
        proxy: format!("http://127.0.0.1:{}{path}", proxy.port),
        secret,
        // Loopback only, so no system proxy.
        client: http_client()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building the HTTP client for the proxy")?,
        grants: Mutex::new(Grants {
            tokens: tokens.as_deref().map(Tokens::load).unwrap_or_default(),
            ..Grants::default()
        }),
        tokens,
        unsaved: Default::default(),
        refused: Mutex::default(),
        signed_out: Mutex::new(None),
        source,
    });
    tokio::spawn(async move {
        loop {
            let (stream, from) = match listener.accept().await {
                Ok(accepted) => accepted,
                // Such as too many open files: try again in a moment instead of spinning.
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let front = front.clone();
            tokio::spawn(async move {
                let check = move || peer::same_user(from.port(), port);
                if !tokio::task::spawn_blocking(check).await.unwrap_or(false) {
                    front.refused(from.port());
                    return;
                }
                let svc = service_fn(move |req| front.clone().handle(req));
                let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    Ok(port)
}

/// The listener on `127.0.0.1:port`, or an error that says what to do.
async fn listen(port: u16) -> Result<TcpListener> {
    TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port)))
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AddrInUse => anyhow!(
                "port {port} on 127.0.0.1 is in use, maybe by another `ssoxy serve`; stop that or \
                 pick another --port"
            ),
            // Windows refuses ports in its reserved ranges this way.
            std::io::ErrorKind::PermissionDenied if cfg!(windows) => anyhow!(
                "Windows does not let ssoxy listen on port {port}; pick another --port outside the \
                 ranges `netsh interface ipv4 show excludedportrange protocol=tcp` lists"
            ),
            _ => anyhow::Error::new(e).context(format!("listening on 127.0.0.1:{port}")),
        })
}

struct Front {
    port: u16,
    /// The remote server's origin, for people.
    site: String,
    login_url: Url,
    /// The remote endpoint on ssoxy's proxy.
    proxy: String,
    secret: String,
    client: reqwest::Client,
    grants: Mutex<Grants>,
    /// Where the tokens are kept, if there is a state dir.
    tokens: Option<PathBuf>,
    /// Set once saving the tokens failed and that was logged.
    unsaved: std::sync::atomic::AtomicBool,
    /// When a refused connection was last logged, and how many were not since.
    refused: Mutex<(Option<Instant>, u32)>,
    /// Why the session is out, from the last answer that said so; `None` once one went through.
    signed_out: Mutex<Option<String>>,
    /// Where the user signs in: the browser ssoxy reads, which need not be the page's.
    source: Arc<dyn CookieSource>,
}

/// The authorization server's state. Only the tokens outlast a restart: a sign-in under way
/// starts again.
#[derive(Default)]
struct Grants {
    /// Metadata documents already fetched, by their URL, the `client_id`.
    clients: HashMap<String, Client>,
    /// Open sign-in pages by their id.
    pages: HashMap<String, Page>,
    codes: HashMap<String, Code>,
    tokens: Tokens,
}

/// The tokens issued, by their SHA-256 ([`s256`]), so the file they are kept in lets no one in.
/// Expiries are in Unix seconds, to outlast a restart.
#[derive(Default, Serialize, Deserialize)]
struct Tokens {
    access: HashMap<String, u64>,
    /// With the client each belongs to.
    refresh: HashMap<String, (String, u64)>,
}

impl Tokens {
    /// The tokens kept in `file` that have not expired; none if it is missing or unreadable.
    fn load(file: &Path) -> Self {
        let mut t: Self = std::fs::read(file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        t.expire();
        t
    }

    /// Replaces `file` with these tokens, readable only by this user (on Windows, the cache dir
    /// already is).
    fn save(&self, file: &Path) -> std::io::Result<()> {
        let tmp = file.with_extension("tmp");
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        open.open(&tmp)?.write_all(&serde_json::to_vec(self)?)?;
        // A rename, so a crash leaves the old file or the new one.
        std::fs::rename(&tmp, file)
    }

    fn expire(&mut self) {
        let now = now();
        self.access.retain(|_, until| *until > now);
        self.refresh.retain(|_, (_, until)| *until > now);
    }

    /// A new access token and refresh token for `client_id`.
    fn issue(&mut self, client_id: String) -> (String, String) {
        self.expire();
        let (access, refresh) = (random(), random());
        let now = now();
        self.access
            .insert(s256(&access), now + ACCESS_TTL.as_secs());
        self.refresh
            .insert(s256(&refresh), (client_id, now + REFRESH_TTL.as_secs()));
        (access, refresh)
    }

    fn valid(&self, access: &str) -> bool {
        self.access
            .get(&s256(access))
            .is_some_and(|until| *until > now())
    }

    /// Uses up `refresh`: the client it belongs to, if it is live and `client_id`'s (or no
    /// `client_id` is given).
    fn redeem(&mut self, refresh: &str, client_id: &str) -> Option<String> {
        let (owner, until) = self.refresh.remove(&s256(refresh))?;
        (until > now() && (owner == client_id || client_id.is_empty())).then_some(owner)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone)]
struct Client {
    name: String,
    redirect_uris: Vec<String>,
}

struct Page {
    client_id: String,
    client: Client,
    redirect_uri: String,
    challenge: String,
    state: Option<String>,
    nonce: String,
    opened: Instant,
}

struct Code {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    issued: Instant,
}

impl Front {
    async fn handle(self: Arc<Self>, req: Request<Incoming>) -> Result<Response<RespBody>, BoxErr> {
        // Against DNS rebinding: a page that points its own name at 127.0.0.1 still sends it.
        let Some(base) = self.base(&req) else {
            return Ok(text(StatusCode::FORBIDDEN, "ssoxy: bad Host header"));
        };
        let browser = req.headers().contains_key(header::ORIGIN);
        let path = req.uri().path().to_owned();
        Ok(match (req.method().clone(), path.as_str()) {
            (
                Method::GET,
                "/.well-known/oauth-protected-resource"
                | "/.well-known/oauth-protected-resource/mcp",
            ) => json_reply(
                StatusCode::OK,
                json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [base],
                    "bearer_methods_supported": ["header"],
                    "resource_name": format!("{} through ssoxy", self.site),
                }),
            ),
            (Method::GET, "/.well-known/oauth-authorization-server") => json_reply(
                StatusCode::OK,
                json!({
                    "issuer": base,
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                    "registration_endpoint": format!("{base}/register"),
                    "response_types_supported": ["code"],
                    "grant_types_supported": ["authorization_code", "refresh_token"],
                    "code_challenge_methods_supported": ["S256"],
                    "token_endpoint_auth_methods_supported": ["none"],
                    "client_id_metadata_document_supported": true,
                    "authorization_response_iss_parameter_supported": true,
                }),
            ),
            // Hosts call these from their own process, which sends no Origin; a page's fetch does.
            (_, "/register" | "/token" | "/mcp") if browser => text(
                StatusCode::FORBIDDEN,
                "ssoxy: browser-originated requests are not allowed",
            ),
            (Method::POST, "/register") => self.register(req).await,
            (Method::GET, "/authorize") => self.authorize(&base, req.uri().query()).await,
            (Method::GET, "/authorize/session") => self.session(&req).await,
            (Method::POST, "/authorize/login") => self.open_login(&base, &req),
            (Method::POST, "/authorize") => self.consent(&base, req).await,
            (Method::POST, "/token") => self.token(&base, req).await,
            (_, "/mcp") => self.mcp(&base, req).await,
            _ => text(StatusCode::NOT_FOUND, "not found"),
        })
    }

    /// `http://<Host>` when Host is this endpoint on loopback, by address or as `localhost`.
    fn base(&self, req: &Request<Incoming>) -> Option<String> {
        let host = req
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .or_else(|| req.uri().authority().map(|a| a.as_str()))?;
        let ours = [
            format!("127.0.0.1:{}", self.port),
            format!("localhost:{}", self.port),
        ];
        ours.contains(&host.to_ascii_lowercase())
            .then(|| format!("http://{}", host.to_ascii_lowercase()))
    }

    /// Dynamic Client Registration (RFC 7591), which the 2026-07-28 spec deprecates in favour of
    /// metadata documents but most hosts still use.
    async fn register(&self, req: Request<Incoming>) -> Response<RespBody> {
        let Some(body) = read(req, 64 * 1024).await else {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "bad body",
            );
        };
        let meta: Value = serde_json::from_slice(&body).unwrap_or_default();
        let uris: Vec<String> = meta["redirect_uris"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|u| u.as_str().map(str::to_owned))
            .collect();
        if uris.is_empty() || !uris.iter().all(|u| allowed_redirect(u)) {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_redirect_uri",
                "redirect_uris must be loopback http, https or an app's own scheme",
            );
        }
        let name = client_name(&meta);
        // The registration is the client_id, so it outlasts a restart of ssoxy with nothing
        // stored: hosts such as mcpproxy keep the client_id they got. Registering is open to any
        // program that may connect, so a client_id made up the same way gets it nothing more.
        let id = format!(
            "{REGISTERED}{}",
            B64.encode(json!({ "name": name, "redirect_uris": uris }).to_string())
        );
        if id.len() > 4096 {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_client_metadata",
                "too many redirect_uris",
            );
        }
        let now = now();
        json_reply(
            StatusCode::CREATED,
            json!({
                "client_id": id,
                "client_id_issued_at": now,
                "client_name": name,
                "redirect_uris": uris,
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
            }),
        )
    }

    /// A registered client, or one whose `client_id` is the URL of its metadata document.
    async fn client(&self, id: &str) -> Result<Client, String> {
        if let Some(registered) = id.strip_prefix(REGISTERED) {
            let meta: Value = B64
                .decode(registered)
                .ok()
                .and_then(|json| serde_json::from_slice(&json).ok())
                .unwrap_or_default();
            let redirect_uris: Vec<String> = meta["redirect_uris"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|u| u.as_str().map(str::to_owned))
                .filter(|u| allowed_redirect(u))
                .collect();
            if redirect_uris.is_empty() {
                return Err("this client_id is damaged; remove the server from your MCP host                             and add it again"
                    .into());
            }
            let name = meta["name"].as_str().unwrap_or("An MCP client");
            return Ok(Client {
                name: name.chars().take(80).collect(),
                redirect_uris,
            });
        }
        if let Some(c) = self.grants.lock().unwrap().clients.get(id) {
            return Ok(c.clone());
        }
        if !id.starts_with("https://") {
            return Err("ssoxy does not know this client_id; remove the server from your MCP                         host and add it again"
                .into());
        }
        let doc = async {
            let resp = http_client()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()?
                .get(id)
                .header(header::ACCEPT, "application/json")
                .send()
                .await?
                .error_for_status()?;
            // shortcut: reads the whole document before checking its size; stream it if a host
            // ever serves a large one.
            resp.bytes().await
        }
        .await
        .map_err(|e| format!("could not fetch the client's metadata document: {e}"))?;
        let meta: Value = (doc.len() <= 64 * 1024)
            .then(|| serde_json::from_slice(&doc).ok())
            .flatten()
            .ok_or("the client's metadata document is not JSON")?;
        if meta["client_id"] != id {
            return Err("the client's metadata document names another client_id".into());
        }
        let client = Client {
            name: client_name(&meta),
            redirect_uris: meta["redirect_uris"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|u| u.as_str().map(str::to_owned))
                .filter(|u| allowed_redirect(u))
                .collect(),
        };
        self.grants
            .lock()
            .unwrap()
            .clients
            .insert(id.to_owned(), client.clone());
        Ok(client)
    }

    /// The authorization request: check it, then show the sign-in page.
    async fn authorize(&self, base: &str, query: Option<&str>) -> Response<RespBody> {
        let q: HashMap<String, String> =
            url::form_urlencoded::parse(query.unwrap_or("").as_bytes())
                .into_owned()
                .collect();
        let param = |k: &str| q.get(k).map(String::as_str).unwrap_or("");
        let client_id = param("client_id").to_owned();
        let client = match self.client(&client_id).await {
            Ok(c) => c,
            Err(why) => return error_page(&why),
        };
        let redirect_uri = match q.get("redirect_uri") {
            Some(u) => u.clone(),
            None if client.redirect_uris.len() == 1 => client.redirect_uris[0].clone(),
            None => return error_page("the request has no redirect_uri"),
        };
        if !client
            .redirect_uris
            .iter()
            .any(|r| same_redirect(r, &redirect_uri))
        {
            return error_page("redirect_uri is not one the client registered");
        }
        if param("response_type") != "code" {
            return error_page("response_type must be code");
        }
        if param("code_challenge").is_empty() || param("code_challenge_method") != "S256" {
            return error_page("the request needs PKCE with S256");
        }
        if q.get("resource").is_some_and(|r| !same_resource(r, base)) {
            return error_page("resource names another server");
        }
        let id = random();
        let page = Page {
            client_id,
            client,
            redirect_uri,
            challenge: param("code_challenge").to_owned(),
            state: q.get("state").cloned(),
            nonce: random(),
            opened: Instant::now(),
        };
        let html = self.page(&id, &page, None);
        let mut grants = self.grants.lock().unwrap();
        grants.pages.retain(|_, p| p.opened.elapsed() < PAGE_TTL);
        grants.pages.insert(id, page);
        html
    }

    /// Whether the session is there, for the sign-in page's script, which asks every 2 seconds.
    async fn session(&self, req: &Request<Incoming>) -> Response<RespBody> {
        let id = url::form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
            .find(|(k, _)| k == "id")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        // Only ssoxy's own page reads it, so another site cannot make ssoxy read the session.
        let cross_site = req
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|v| v != "same-origin");
        if cross_site || !self.grants.lock().unwrap().pages.contains_key(&id) {
            return text(StatusCode::NOT_FOUND, "not found");
        }
        let out = self.probe().await;
        json_reply(
            StatusCode::OK,
            json!({ "signed_in": out.is_none(), "message": on_page(out.as_ref()) }),
        )
    }

    /// The sign-in page's button: opens the login page in the browser ssoxy reads, which need not be
    /// the one showing the page.
    fn open_login(&self, base: &str, req: &Request<Incoming>) -> Response<RespBody> {
        let ours = req
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|o| o.as_bytes() == base.as_bytes());
        let id = url::form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
            .find(|(k, _)| k == "id")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        if !ours || !self.grants.lock().unwrap().pages.contains_key(&id) {
            return text(StatusCode::NOT_FOUND, "not found");
        }
        let (source, login_url) = (self.source.clone(), self.login_url.clone());
        // Opening a browser can block (xdg-open waits on some desktops).
        tokio::task::spawn_blocking(move || source.open_login(&login_url));
        Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(empty())
            .unwrap()
    }

    /// The user's answer on the sign-in page: on Allow with the session there, a code for the host.
    async fn consent(&self, base: &str, req: Request<Incoming>) -> Response<RespBody> {
        // The form on ssoxy's own page, and nothing another site posts.
        let ours = req
            .headers()
            .get(header::ORIGIN)
            .is_some_and(|o| o.as_bytes() == base.as_bytes());
        if !ours {
            return text(
                StatusCode::FORBIDDEN,
                "ssoxy: this form only works on ssoxy's page",
            );
        }
        let Some(body) = read(req, 16 * 1024).await else {
            return text(StatusCode::BAD_REQUEST, "ssoxy: bad form");
        };
        let form: HashMap<String, String> =
            url::form_urlencoded::parse(&body).into_owned().collect();
        let field = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
        let page = {
            let mut grants = self.grants.lock().unwrap();
            match grants.pages.remove(field("id")) {
                Some(p) if p.nonce == field("nonce") && p.opened.elapsed() < PAGE_TTL => p,
                _ => {
                    return error_page(
                        "this sign-in page has expired; sign in from your MCP host again",
                    );
                }
            }
        };
        let mut to = match Url::parse(&page.redirect_uri) {
            Ok(u) => u,
            Err(_) => return error_page("bad redirect_uri"),
        };
        if field("action") == "allow" {
            if let Some(out) = self.probe().await {
                let html = self.page(field("id"), &page, Some(on_page(Some(&out))));
                self.grants
                    .lock()
                    .unwrap()
                    .pages
                    .insert(field("id").to_owned(), page);
                return html;
            }
            let code = random();
            let mut grants = self.grants.lock().unwrap();
            grants.codes.retain(|_, c| c.issued.elapsed() < CODE_TTL);
            grants.codes.insert(
                code.clone(),
                Code {
                    client_id: page.client_id,
                    redirect_uri: page.redirect_uri,
                    challenge: page.challenge,
                    issued: Instant::now(),
                },
            );
            to.query_pairs_mut().append_pair("code", &code);
        } else {
            to.query_pairs_mut().append_pair("error", "access_denied");
        }
        if let Some(state) = &page.state {
            to.query_pairs_mut().append_pair("state", state);
        }
        to.query_pairs_mut().append_pair("iss", base);
        Response::builder()
            .status(StatusCode::SEE_OTHER)
            .header(header::LOCATION, to.as_str())
            .header(header::CACHE_CONTROL, "no-store")
            .body(empty())
            .unwrap()
    }

    async fn token(&self, base: &str, req: Request<Incoming>) -> Response<RespBody> {
        let Some(body) = read(req, 16 * 1024).await else {
            return oauth_error(StatusCode::BAD_REQUEST, "invalid_request", "bad body");
        };
        let form: HashMap<String, String> =
            url::form_urlencoded::parse(&body).into_owned().collect();
        let field = |k: &str| form.get(k).map(String::as_str).unwrap_or("");
        if form
            .get("resource")
            .is_some_and(|r| !same_resource(r, base))
        {
            return oauth_error(
                StatusCode::BAD_REQUEST,
                "invalid_target",
                "resource names another server",
            );
        }
        let client_id = match field("grant_type") {
            "authorization_code" => {
                let code = self.grants.lock().unwrap().codes.remove(field("code"));
                let Some(code) = code.filter(|c| {
                    c.issued.elapsed() < CODE_TTL
                        && c.client_id == field("client_id")
                        && form
                            .get("redirect_uri")
                            .is_none_or(|u| *u == c.redirect_uri)
                        && same(&s256(field("code_verifier")), &c.challenge)
                }) else {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_grant",
                        "bad or expired code",
                    );
                };
                code.client_id
            }
            "refresh_token" => {
                // With the session out, the host must go through the sign-in page again.
                if let Some(why) = self.signed_out.lock().unwrap().clone() {
                    return oauth_error(StatusCode::BAD_REQUEST, "invalid_grant", &why);
                }
                let owner = self
                    .grants
                    .lock()
                    .unwrap()
                    .tokens
                    .redeem(field("refresh_token"), field("client_id"));
                let Some(id) = owner else {
                    return oauth_error(
                        StatusCode::BAD_REQUEST,
                        "invalid_grant",
                        "unknown or expired refresh token",
                    );
                };
                id
            }
            _ => {
                return oauth_error(
                    StatusCode::BAD_REQUEST,
                    "unsupported_grant_type",
                    "authorization_code or refresh_token",
                );
            }
        };
        let (access, refresh) = {
            let mut grants = self.grants.lock().unwrap();
            let issued = grants.tokens.issue(client_id);
            self.keep(&grants.tokens);
            issued
        };
        json_reply(
            StatusCode::OK,
            json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": ACCESS_TTL.as_secs(),
                "refresh_token": refresh,
            }),
        )
    }

    /// The MCP endpoint: with a valid token, the request goes to the remote server through the
    /// proxy; without one, or with the session out, a 401 that sends the host to sign in.
    async fn mcp(&self, base: &str, req: Request<Incoming>) -> Response<RespBody> {
        let token = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim);
        let valid = token.is_some_and(|t| self.grants.lock().unwrap().tokens.valid(t));
        if !valid {
            let why = token.map(|_| "the token is unknown or expired; sign in again");
            return challenge(base, why, None);
        }
        let (parts, body) = req.into_parts();
        let Ok(body) = Limited::new(body, MAX_BODY).collect().await else {
            return text(
                StatusCode::PAYLOAD_TOO_LARGE,
                "ssoxy: request body too large",
            );
        };
        let body = body.to_bytes();
        let mut headers = parts.headers;
        for h in [
            header::HOST,
            header::AUTHORIZATION,
            header::CONTENT_LENGTH,
            header::CONNECTION,
            header::TRANSFER_ENCODING,
            header::UPGRADE,
        ] {
            headers.remove(h);
        }
        let mut waited = false;
        loop {
            let sent = self
                .client
                .request(parts.method.clone(), &self.proxy)
                .headers(headers.clone())
                .bearer_auth(&self.secret)
                .body(body.clone())
                .send()
                .await;
            let resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    let msg = format!("ssoxy: its proxy did not answer: {e}");
                    return text(StatusCode::BAD_GATEWAY, &msg);
                }
            };
            if !matches!(resp.status().as_u16(), 401 | 503) {
                self.note(None);
                return streamed(resp);
            }
            let (status, resp_headers) = (resp.status(), resp.headers().clone());
            let bytes = resp.bytes().await.unwrap_or_default();
            let Some((_, why)) = sign_in_message(&bytes) else {
                return buffered(status, &resp_headers, bytes);
            };
            // As the bridge does: a read of the session due within 3 seconds may find a login
            // that finished meanwhile.
            let soon = resp_headers
                .get(header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                .filter(|s| *s <= 3);
            if let (Some(s), false) = (soon, waited) {
                waited = true;
                tokio::time::sleep(Duration::from_secs(s)).await;
                continue;
            }
            self.note(Some(why.clone()));
            return challenge(base, Some(&why), Some(bytes));
        }
    }

    /// Saves `tokens`, under the grants' lock so saves go in order. A failure is logged once:
    /// hosts then sign in again after a restart.
    fn keep(&self, tokens: &Tokens) {
        let Some(file) = &self.tokens else { return };
        if let Err(e) = tokens.save(file)
            && !self
                .unsaved
                .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            crate::eprintln!(
                "ssoxy: could not save the tokens to {}, so hosts sign in again if ssoxy \
                 restarts: {e}",
                file.display()
            );
        }
    }

    /// Logs a connection refused by the owner check, at most once a minute, with how many were
    /// not logged since.
    fn refused(&self, from: u16) {
        let mut r = self.refused.lock().unwrap();
        if r.0.is_some_and(|at| at.elapsed() < Duration::from_secs(60)) {
            r.1 += 1;
            return;
        }
        let more = std::mem::take(&mut r.1);
        r.0 = Some(Instant::now());
        let more = if more > 0 {
            format!(" ({more} more since the last such line)")
        } else {
            String::new()
        };
        crate::eprintln!(
            "ssoxy: refused a connection from port {from}: not a program of this user's{more}"
        );
    }

    /// Records why the session is out, `None` when it works, and logs when it goes out.
    fn note(&self, out: Option<String>) {
        let mut was = self.signed_out.lock().unwrap();
        if let (None, Some(why)) = (&*was, &out) {
            crate::eprintln!("{why}");
        }
        *was = out;
    }

    /// Reads the session through the proxy ([`probe`]), and logs a sign-out.
    async fn probe(&self) -> Option<(String, String)> {
        let out = probe(&self.client, &self.proxy, &self.secret).await;
        self.note(out.clone().map(|(_, why)| why));
        out
    }

    /// The sign-in page. `still` says why Allow did not go through.
    fn page(&self, id: &str, page: &Page, still: Option<&str>) -> Response<RespBody> {
        let to = Url::parse(&page.redirect_uri)
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(str::to_owned)
                    .or(Some(u.scheme().to_owned()))
            })
            .unwrap_or_default();
        let client = esc(&page.client.name);
        let form = FORM
            .replace("{site}", &esc(&self.site))
            .replace("{id}", &esc(id))
            .replace("{form_nonce}", &esc(&page.nonce))
            .replace("{to}", &esc(&to))
            .replace("{client}", &client);
        SignInPage {
            site: &self.site,
            login: &self.login_url,
            who: &format!("<b>{client}</b>"),
            route: "/authorize",
            id,
            done: &form,
            still: still.unwrap_or(""),
        }
        .render(self.source.sign_in())
    }
}

/// Whether ssoxy's proxy at `url` (the remote endpoint, with the proxy's `secret`) has a working
/// session: `None` when it does, else the code and message of the proxy's answer. A sign-in page's
/// check, and the `mcp` bridge's, so it never makes the proxy guide a sign-in itself.
pub(crate) async fn probe(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
) -> Option<(String, String)> {
    let sent = client
        .get(url)
        .bearer_auth(secret)
        // So that a login page in its place counts as signed out, and the proxy answers JSON.
        .header(header::ACCEPT, "application/json")
        .header(proxy::HOST_SIGNS_IN, "host")
        .timeout(Duration::from_secs(60))
        .send()
        .await;
    match sent {
        Err(e) => Some((
            "unchecked".to_owned(),
            format!("ssoxy could not check the session: {e}"),
        )),
        Ok(r) if !matches!(r.status().as_u16(), 401 | 503) => None,
        Ok(r) => sign_in_message(&r.bytes().await.unwrap_or_default()),
    }
}

/// Allow and Deny on `serve`'s page, once the session is there. `{…}` are filled in, escaped.
const FORM: &str = r#"<form method="post" action="/authorize">
<p>You are signed in to {site}.</p>
<input type="hidden" name="id" value="{id}"><input type="hidden" name="nonce" value="{form_nonce}">
<button class="primary" name="action" value="allow">Allow</button><button name="action" value="deny">Deny</button>
<p class="small">Allow lets {client} use your session for {site} until you sign out there, and takes you back to {to}.</p></form>"#;

/// ssoxy's sign-in page: `serve`'s authorization page, and the page the `mcp` bridge sends a host
/// that signs in through a URL (ADR 0014). It opens the login page in the method's browser, gives
/// its steps, and checks for the session every 2 seconds.
pub(crate) struct SignInPage<'a> {
    pub site: &'a str,
    pub login: &'a Url,
    /// Who asks, as HTML.
    pub who: &'a str,
    /// Where the page's checks go (`{route}/session`) and its button (`{route}/login`), with `id`.
    pub route: &'a str,
    pub id: &'a str,
    /// What the page shows once the session is there, as HTML.
    pub done: &'a str,
    /// Why the last attempt did not go through.
    pub still: &'a str,
}

impl SignInPage<'_> {
    pub(crate) fn render(&self, sign_in: crate::expiry::login::SignIn) -> Response<RespBody> {
        let nonce = random();
        let then = sign_in.then.map(|then| {
            format!(
                ", then {then}. If that closes this page, copy its address first and open it again"
            )
        });
        let guide = format!(
            "Sign in there{}. {}",
            then.unwrap_or_default(),
            sign_in.after.unwrap_or_default()
        );
        // The HTML parts go in last, so nothing in them is taken for a placeholder.
        let html = PAGE
            .replace("{browser}", &esc(&sign_in.browser))
            .replace("{guide}", &esc(guide.trim_end()))
            .replace("{site}", &esc(self.site))
            .replace("{login}", &esc(self.login.as_str()))
            .replace("{route}", &esc(self.route))
            .replace("{id}", &esc(self.id))
            .replace("{script_nonce}", &nonce)
            .replace("{still}", &esc(self.still))
            .replace("{who}", self.who)
            .replace("{done}", self.done);
        let csp = format!(
            "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; \
             connect-src 'self'; frame-ancestors 'none'; base-uri 'none'"
        );
        Response::builder()
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CONTENT_SECURITY_POLICY, csp)
            .header(header::X_FRAME_OPTIONS, "DENY")
            .header(header::REFERRER_POLICY, "no-referrer")
            .header(header::CACHE_CONTROL, "no-store")
            .body(full(html))
            .unwrap()
    }
}

/// The sign-in page. `{…}` are filled in, escaped.
const PAGE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Sign in to {site} - ssoxy</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>body{font:16px system-ui,sans-serif;max-width:36em;margin:3em auto;padding:0 1em;color:#222}
button{font:inherit;padding:.5em 1.2em;margin-right:.5em;border-radius:6px;border:1px solid #888;background:#fff;color:#222;cursor:pointer}
button.primary{background:#1a5fb4;border-color:#1a5fb4;color:#fff}.why{color:#a51d2d}.small{color:#555;font-size:.9em}</style></head>
<body><h1>Sign in to {site}</h1>
<p>{who} wants to use the MCP server at {site} through ssoxy, with the session your browser has there.</p>
<p class="why">{still}</p>
<div id="checking"><p>Checking your session…</p></div>
<div id="out" hidden><p>You are not signed in to {site} where ssoxy reads your session.</p>
<p class="small" id="why"></p>
<p><button id="open" type="button">Open the sign-in page in {browser}</button></p>
<p class="small">Or open <code>{login}</code> in {browser} yourself. {guide} This page goes on by itself once ssoxy finds your session.</p></div>
<div id="in" hidden>{done}</div>
<script nonce="{script_nonce}">
async function check() {
  try {
    const r = await fetch("{route}/session?id={id}", {cache: "no-store"});
    if (r.status === 404) { document.getElementById("checking").textContent = "This sign-in page has expired. Sign in from your MCP host again."; return; }
    const s = await r.json();
    document.getElementById("checking").hidden = true;
    document.getElementById("out").hidden = s.signed_in;
    document.getElementById("in").hidden = !s.signed_in;
    document.getElementById("why").textContent = s.message;
    if (s.signed_in) return;
  } catch (e) {}
  setTimeout(check, 2000);
}
document.getElementById("open").onclick = () => fetch("{route}/login?id={id}", {method: "POST"});
check();
</script></body></html>
"#;

/// The code and message of ssoxy's own answer that asks for a sign-in, as the proxy sends it.
pub(crate) fn sign_in_message(body: &[u8]) -> Option<(String, String)> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let ours = ["session_expired", "session_unreadable", "screen_declined"];
    let code = v["error"].as_str().filter(|c| ours.contains(c))?;
    let msg = v["message"].as_str().unwrap_or_default();
    Some((code.to_owned(), msg.to_owned()))
}

/// What the sign-in page shows of a probe's answer. The page says itself that the user is signed
/// out, and the proxy's text for that is for the host: only why the session could not be read.
pub(crate) fn on_page(out: Option<&(String, String)>) -> &str {
    match out {
        Some((code, why)) if code != "session_expired" => why,
        _ => "",
    }
}

/// The 401 that points the host at ssoxy's metadata (RFC 9728 §5.1). With `why`, the host had a
/// token, which no longer works.
fn challenge(base: &str, why: Option<&str>, body: Option<Bytes>) -> Response<RespBody> {
    let mut value =
        format!(r#"Bearer resource_metadata="{base}/.well-known/oauth-protected-resource/mcp""#);
    if let Some(why) = why {
        // A quoted-string of visible ASCII.
        let why: String = why
            .chars()
            .map(|c| {
                if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                    c
                } else {
                    '\''
                }
            })
            .collect();
        value.push_str(&format!(
            r#", error="invalid_token", error_description="{why}""#
        ));
    }
    let body = body.unwrap_or_else(|| {
        let msg = why.unwrap_or("sign in through your MCP host");
        Bytes::from(
            json!({ "error": "unauthorized", "message": format!("ssoxy: {msg}") }).to_string(),
        )
    });
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(header::WWW_AUTHENTICATE, value)
        .header(header::CONTENT_TYPE, "application/json")
        .body(full(body))
        .unwrap()
}

fn streamed(resp: reqwest::Response) -> Response<RespBody> {
    let mut out = Response::builder().status(resp.status());
    for (k, v) in resp.headers() {
        if !matches!(*k, header::CONNECTION | header::TRANSFER_ENCODING) {
            out = out.header(k, v);
        }
    }
    let body = resp
        .bytes_stream()
        .map_ok(Frame::data)
        .map_err(|e| -> BoxErr { Box::new(e) });
    out.body(BodyExt::boxed(StreamBody::new(body))).unwrap()
}

fn buffered(status: StatusCode, headers: &HeaderMap, body: Bytes) -> Response<RespBody> {
    let mut out = Response::builder().status(status);
    for (k, v) in headers {
        if !matches!(
            *k,
            header::CONNECTION | header::TRANSFER_ENCODING | header::CONTENT_LENGTH
        ) {
            out = out.header(k, v);
        }
    }
    out.body(full(body)).unwrap()
}

/// A redirect URI ssoxy hands a code to: loopback `http` (RFC 8252 §7.3), `https`, or an app's
/// own scheme (§7.1), such as `cursor://`. PKCE keeps a code that lands elsewhere useless.
fn allowed_redirect(uri: &str) -> bool {
    let Ok(u) = Url::parse(uri) else {
        return false;
    };
    let scheme_ok = match u.scheme() {
        "http" => loopback(&u),
        "javascript" | "data" | "file" | "blob" | "about" | "vbscript" | "ws" | "wss" => false,
        _ => true,
    };
    scheme_ok && u.fragment().is_none()
}

fn loopback(u: &Url) -> bool {
    match u.host() {
        Some(Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Exact, but for a loopback redirect's port, which a native app picks when it listens (RFC 8252
/// §7.3).
fn same_redirect(registered: &str, given: &str) -> bool {
    if registered == given {
        return true;
    }
    match (Url::parse(registered), Url::parse(given)) {
        (Ok(mut a), Ok(mut b)) if a.scheme() == "http" && loopback(&a) && loopback(&b) => {
            let _ = (a.set_port(None), b.set_port(None));
            a == b
        }
        _ => false,
    }
}

/// Whether `resource` names this endpoint, with or without a trailing slash.
fn same_resource(resource: &str, base: &str) -> bool {
    resource.trim_end_matches('/') == format!("{base}/mcp")
}

fn client_name(meta: &Value) -> String {
    let name = meta["client_name"].as_str().unwrap_or("An MCP client");
    name.chars().take(80).collect()
}

/// PKCE's S256: BASE64URL(SHA256(verifier)).
fn s256(verifier: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
    B64.encode(digest)
}

/// 256 random bits, URL-safe.
pub(crate) fn random() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("OS RNG");
    B64.encode(b)
}

/// Constant-time comparison, as the proxy's for its secret.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

async fn read(req: Request<Incoming>, limit: usize) -> Option<Bytes> {
    Some(
        Limited::new(req.into_body(), limit)
            .collect()
            .await
            .ok()?
            .to_bytes(),
    )
}

fn full(body: impl Into<Bytes>) -> RespBody {
    Full::new(body.into()).map_err(|e| match e {}).boxed()
}

pub(crate) fn empty() -> RespBody {
    full(Bytes::new())
}

pub(crate) fn text(status: StatusCode, msg: &str) -> Response<RespBody> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(full(format!("{msg}\n")))
        .unwrap()
}

pub(crate) fn json_reply(status: StatusCode, v: Value) -> Response<RespBody> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "no-store")
        .body(full(v.to_string()))
        .unwrap()
}

fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response<RespBody> {
    json_reply(
        status,
        json!({ "error": error, "error_description": description }),
    )
}

fn error_page(why: &str) -> Response<RespBody> {
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>ssoxy</title><h1>ssoxy can't sign in \
         this client</h1><p>{}</p>",
        esc(why)
    );
    Response::builder()
        .status(StatusCode::BAD_REQUEST)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'")
        .body(full(html))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s256_matches_rfc_7636_appendix_b() {
        assert_eq!(
            s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn tokens_outlast_a_restart_and_are_kept_hashed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("serve-1.json");
        let mut t = Tokens::default();
        let (access, refresh) = t.issue("host".into());
        let (_, stale) = t.issue("host".into());
        t.access.insert(s256("old"), 1);
        t.save(&file).unwrap();
        let kept = std::fs::read_to_string(&file).unwrap();
        assert!(
            !kept.contains(&access) && !kept.contains(&refresh),
            "{kept}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let mut t = Tokens::load(&file);
        assert!(t.valid(&access) && !t.valid(&refresh) && !t.valid("old"));
        assert_eq!(t.access.len(), 2, "the expired one is dropped");
        assert_eq!(t.redeem(&stale, "other"), None, "another client's");
        assert_eq!(t.redeem(&stale, "host"), None, "used up by the try");
        assert_eq!(t.redeem(&refresh, "host").as_deref(), Some("host"));
        assert_eq!(t.redeem(&refresh, "host"), None, "used once");
        assert!(Tokens::load(&dir.path().join("missing")).access.is_empty());
    }

    #[tokio::test]
    async fn a_port_in_use_says_so() {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = taken.local_addr().unwrap().port();
        let err = listen(port).await.unwrap_err().to_string();
        assert!(
            err.contains(&format!("port {port} on 127.0.0.1 is in use")),
            "{err}"
        );
    }

    #[test]
    fn redirects_go_to_loopback_https_or_an_app() {
        for ok in [
            "http://127.0.0.1:33418/",
            "http://localhost:5173/callback",
            "http://[::1]:9/cb",
            "https://vscode.dev/redirect",
            "cursor://anysphere.cursor-mcp/oauth/callback",
        ] {
            assert!(allowed_redirect(ok), "{ok}");
        }
        for bad in [
            "http://evil.example/cb",
            "javascript:alert(1)",
            "data:text/html,x",
            "https://a.example/cb#frag",
            "not a url",
        ] {
            assert!(!allowed_redirect(bad), "{bad}");
        }
    }

    #[test]
    fn a_loopback_redirect_may_change_its_port_only() {
        assert!(same_redirect(
            "http://localhost:1/cb",
            "http://localhost:2/cb"
        ));
        assert!(!same_redirect(
            "http://localhost:1/cb",
            "http://localhost:2/other"
        ));
        assert!(!same_redirect(
            "https://a.example/cb",
            "https://a.example:444/cb"
        ));
        assert!(!same_redirect(
            "http://localhost:1/cb",
            "http://127.0.0.1:1/cb"
        ));
    }

    #[test]
    fn only_ssoxy_s_own_sign_in_answers_send_the_host_to_sign_in() {
        let expired = br#"{"error":"session_expired","message":"ssoxy: log in"}"#;
        let (code, msg) = sign_in_message(expired).unwrap();
        assert_eq!(
            (code.as_str(), msg.as_str()),
            ("session_expired", "ssoxy: log in")
        );
        assert_eq!(on_page(Some(&(code, msg))), "");
        assert_eq!(sign_in_message(br#"{"error":"invalid_token"}"#), None);
        assert_eq!(sign_in_message(b"log in"), None);
    }
}
