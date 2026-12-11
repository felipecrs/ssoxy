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
pub mod peer;
mod theme;

use crate::{
    ask::{self, Ask},
    bridge::McpArgs,
    cookie::CookieSource,
    notify::{self, Notify},
    proxy,
    run::random_secret,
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
/// How many sign-in pages may be open at once; a new one closes the oldest.
const MAX_PAGES: usize = 64;
/// Cap on a `client_id`, which for a registered client holds its registration.
const MAX_CLIENT_ID: usize = 4096;
/// How long a client's metadata document is kept: its `max-age`, at most a day, else an hour.
const DOC_TTL: Duration = Duration::from_secs(3600);
const DOC_TTL_MAX: Duration = Duration::from_secs(24 * 3600);
/// How long a metadata document that could not be fetched or used stays refused.
const DOC_FAILED_TTL: Duration = Duration::from_secs(60);
/// Cap on a metadata document, as the CIMD draft recommends (§10.11). Claude Code's, VS Code's and
/// Cursor's are 317 to 642 bytes.
const MAX_DOC: usize = 5 * 1024;
/// How many clients' metadata documents are kept; past it, the one due to expire first goes.
const MAX_DOCS: usize = 64;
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
    /// Where state goes, for core's own tests to name; not a flag. See `RunArgs::state_dir`.
    #[arg(skip)]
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
        url: Some(args.url.clone()),
        login_url: args.login_url,
        notify: Notify::Never,
        ask: Ask::Never,
        seed_cookie: Vec::new(),
        // No open on expiry, as the page guides the host; not through run's init, whose hold would
        // stop the page's own sign-in button too.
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
    let secret = random_secret();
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
                let check = move || peer::same_user(from, port);
                if !tokio::task::spawn_blocking(check).await.unwrap_or(false) {
                    front.refused(from);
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
                "port {port} on 127.0.0.1 is in use, maybe by another `ssoxy mcp --port`; stop that or \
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
    clients: Docs,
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
        let (access, refresh) = (random_secret(), random_secret());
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

#[derive(Clone, Debug, PartialEq)]
struct Client {
    name: String,
    redirect_uris: Vec<String>,
    /// The host of its metadata document, which vouches for the name; none for a registered
    /// client, which named itself.
    from: Option<String>,
}

/// Clients' metadata documents by their URL, the `client_id`: the client, or why it is refused,
/// until when.
#[derive(Default)]
struct Docs(HashMap<String, (Result<Client, String>, Instant)>);

impl Docs {
    fn get(&self, id: &str) -> Option<Result<Client, String>> {
        let (known, until) = self.0.get(id)?;
        (*until > Instant::now()).then(|| known.clone())
    }

    /// Keeps `known` for `keep`. Past [`MAX_DOCS`], the one due to expire first goes.
    fn put(&mut self, id: &str, known: Result<Client, String>, keep: Duration) {
        let now = Instant::now();
        self.0.retain(|_, (_, until)| *until > now);
        if self.0.len() >= MAX_DOCS {
            let first = self.0.iter().min_by_key(|(_, (_, until))| *until);
            let first = first.map(|(id, _)| id.clone()).unwrap_or_default();
            self.0.remove(&first);
        }
        self.0.insert(id.to_owned(), (known, now + keep));
    }
}

struct Page {
    client_id: String,
    client: Client,
    redirect_uri: String,
    challenge: String,
    state: Option<String>,
    /// The authorization request's query, to show the page again.
    query: String,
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
            // Each names the resource its address was made from (RFC 9728 §3.3): the endpoint,
            // or the server's root. Both name this one server.
            (
                Method::GET,
                "/.well-known/oauth-protected-resource"
                | "/.well-known/oauth-protected-resource/mcp",
            ) => {
                let resource = match path.strip_prefix("/.well-known/oauth-protected-resource") {
                    Some("/mcp") => format!("{base}/mcp"),
                    _ => base.clone(),
                };
                json_reply(
                    StatusCode::OK,
                    json!({
                        "resource": resource,
                        "authorization_servers": [base],
                        "bearer_methods_supported": ["header"],
                        "resource_name": format!("{} through ssoxy", self.site),
                    }),
                )
            }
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
        let uris: Vec<String> = strings(&meta["redirect_uris"]).collect();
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
        if id.len() > MAX_CLIENT_ID {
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
        if id.len() > MAX_CLIENT_ID {
            return Err("this client_id is too long".into());
        }
        if let Some(registered) = id.strip_prefix(REGISTERED) {
            let meta: Value = B64
                .decode(registered)
                .ok()
                .and_then(|json| serde_json::from_slice(&json).ok())
                .unwrap_or_default();
            let redirect_uris: Vec<String> = strings(&meta["redirect_uris"])
                .filter(|u| allowed_redirect(u))
                .collect();
            if redirect_uris.is_empty() {
                let why = "this client_id is damaged; remove the server from your MCP host and add \
                           it again";
                return Err(why.into());
            }
            let name = meta["name"].as_str().unwrap_or("An MCP client");
            return Ok(Client {
                name: name.chars().take(80).collect(),
                redirect_uris,
                from: None,
            });
        }
        if !id.starts_with("https://") {
            let why = "ssoxy does not know this client_id; remove the server from your MCP host \
                       and add it again";
            return Err(why.into());
        }
        if let Some(known) = self.grants.lock().unwrap().clients.get(id) {
            return known;
        }
        let (known, keep) = match fetch_client(id).await {
            Ok((client, keep)) => (Ok(client), keep),
            Err(why) => (Err(why), DOC_FAILED_TTL),
        };
        let mut grants = self.grants.lock().unwrap();
        grants.clients.put(id, known.clone(), keep);
        known
    }

    /// The authorization request: check it, then show the sign-in page.
    async fn authorize(&self, base: &str, query: Option<&str>) -> Response<RespBody> {
        let query = query.unwrap_or("");
        let q: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let param = |k: &str| q.get(k).map(String::as_str).unwrap_or("");
        // Shown here, never sent to the redirect: anyone can make up a registered client_id with
        // any redirect_uri, so a redirect without the user's click would be an open redirector
        // (RFC 9700 §4.11.2). First, so a bad request fetches no metadata document.
        if param("response_type") != "code" {
            return error_page("response_type must be code");
        }
        if param("code_challenge").is_empty() || param("code_challenge_method") != "S256" {
            return error_page("the request needs PKCE with S256");
        }
        if q.get("resource").is_some_and(|r| !same_resource(r, base)) {
            return error_page("resource names another server");
        }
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
        let id = random_secret();
        let page = Page {
            client_id,
            client,
            challenge: param("code_challenge").to_owned(),
            redirect_uri,
            state: q.get("state").cloned(),
            query: query.to_owned(),
            opened: Instant::now(),
        };
        let html = self.page(&id, &page);
        let mut grants = self.grants.lock().unwrap();
        grants.pages.retain(|_, p| p.opened.elapsed() < PAGE_TTL);
        if grants.pages.len() >= MAX_PAGES {
            let oldest = grants.pages.iter().min_by_key(|(_, p)| p.opened);
            let oldest = oldest.map(|(id, _)| id.clone()).unwrap_or_default();
            grants.pages.remove(&oldest);
        }
        grants.pages.insert(id, page);
        html
    }

    /// Whether the sign-in page `id` is open.
    fn open(&self, id: &str) -> bool {
        let grants = self.grants.lock().unwrap();
        grants
            .pages
            .get(id)
            .is_some_and(|p| p.opened.elapsed() < PAGE_TTL)
    }

    /// Whether the session is there, for the sign-in page's script, which asks every 2 seconds.
    async fn session(&self, req: &Request<Incoming>) -> Response<RespBody> {
        // Only ssoxy's own page reads it, so another site cannot make ssoxy read the session.
        let cross_site = req
            .headers()
            .get("sec-fetch-site")
            .is_some_and(|v| v != "same-origin");
        if cross_site || !self.open(&page_id(req)) {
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
        if !from_page(base, req) || !self.open(&page_id(req)) {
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
        if !from_page(base, &req) {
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
        let page = self.grants.lock().unwrap().pages.remove(field("id"));
        let Some(page) = page.filter(|p| p.opened.elapsed() < PAGE_TTL) else {
            return error_page("this sign-in page has expired; sign in from your MCP host again");
        };
        if field("action") != "allow" {
            let answer = [("error", "access_denied")];
            return send_back(base, &page.redirect_uri, page.state.as_deref(), &answer);
        }
        // Signed out meanwhile: the page again, as a new one, which says so. A redirect, so that
        // reloading it does not post the form again.
        if self.probe().await.is_some() {
            return Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, format!("/authorize?{}", page.query))
                .header(header::CACHE_CONTROL, "no-store")
                .body(empty())
                .unwrap();
        }
        let code = random_secret();
        {
            let mut grants = self.grants.lock().unwrap();
            grants.codes.retain(|_, c| c.issued.elapsed() < CODE_TTL);
            grants.codes.insert(
                code.clone(),
                Code {
                    client_id: page.client_id,
                    redirect_uri: page.redirect_uri.clone(),
                    challenge: page.challenge,
                    issued: Instant::now(),
                },
            );
        }
        send_back(
            base,
            &page.redirect_uri,
            page.state.as_deref(),
            &[("code", &code)],
        )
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
                        && s256(field("code_verifier")) == c.challenge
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
                // With the session out, the host must go through the sign-in page again, unless
                // the user has signed in again since.
                let out = self.signed_out.lock().unwrap().is_some();
                if out && let Some((_, why)) = self.probe().await {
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
            .and_then(|v| v.split_once(' '))
            // The scheme in any case (RFC 9110 §11.1).
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim());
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
    fn refused(&self, from: SocketAddr) {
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
            "ssoxy: refused a connection from {from}: ssoxy could not tell it comes from a program \
             of this user's on this system. Other users' programs are refused, and so are programs \
             across WSL and Windows{more}"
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
        let out = probe(&self.client, &self.proxy, &self.secret, false).await;
        self.note(out.clone().map(|(_, why)| why));
        out
    }

    /// The sign-in page.
    fn page(&self, id: &str, page: &Page) -> Response<RespBody> {
        // Where Allow sends the user, as the scheme and host, such as cursor://anysphere.cursor-mcp.
        let to = Url::parse(&page.redirect_uri)
            .map(|u| match (u.host_str(), u.port()) {
                (Some(host), Some(port)) => format!("{}://{host}:{port}", u.scheme()),
                (Some(host), None) => format!("{}://{host}", u.scheme()),
                (None, _) => format!("{}:", u.scheme()),
            })
            .unwrap_or_default();
        let client = esc(&page.client.name);
        let form = FORM
            .replace("{site}", &esc(&self.site))
            .replace("{id}", &esc(id))
            .replace("{to}", &esc(&to))
            .replace("{client}", &client);
        SignInPage {
            site: &self.site,
            login: &self.login_url,
            who: &format!("<b>{client}</b> ({})", esc(&named_by(&page.client))),
            route: "/authorize",
            id,
            done: &form,
        }
        .render(self.source.sign_in())
    }
}

/// Whether ssoxy's proxy at `url` (the remote endpoint, with the proxy's `secret`) has a working
/// session: `None` when it does, else the code and message of the proxy's answer. A sign-in page's
/// check, and the `mcp` bridge's, so it never makes the proxy guide a sign-in itself. The request
/// is a `ping` without a session, which a server answers at once, but only once it has checked the
/// sign-in, as it must for every request; a GET could be refused with a 405 before that. With
/// `watch`, the proxy reads the session only where a read costs the user nothing
/// ([`proxy::HOST_SIGNS_IN`]).
pub(crate) async fn probe(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    watch: bool,
) -> Option<(String, String)> {
    let (code, why, _) = probe_answer(client, url, secret, watch).await?;
    Some((code, why))
}

/// [`probe`], and what the proxy's answer tells a host that signs in on ssoxy's page.
pub(crate) async fn probe_answer(
    client: &reqwest::Client,
    url: &str,
    secret: &str,
    watch: bool,
) -> Option<(String, String, Option<String>)> {
    let sent = client
        .post(url)
        .bearer_auth(secret)
        // As a host sends it, so a server takes it as MCP, and the proxy answers JSON.
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .header(proxy::HOST_SIGNS_IN, if watch { "watch" } else { "host" })
        .body(r#"{"jsonrpc":"2.0","id":"ssoxy-probe","method":"ping"}"#)
        .timeout(Duration::from_secs(60))
        .send()
        .await;
    match sent {
        Err(e) => Some((
            "unchecked".to_owned(),
            format!("ssoxy could not check the session: {e}"),
            None,
        )),
        Ok(r) if !matches!(r.status().as_u16(), 401 | 503) => None,
        Ok(r) => sign_in_answer(&r.bytes().await.unwrap_or_default()),
    }
}

/// Allow and Deny on `serve`'s page, once the session is there. `{…}` are filled in, escaped.
const FORM: &str = r#"<form method="post" action="/authorize">
<p>You are signed in to {site}.</p>
<input type="hidden" name="id" value="{id}">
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
}

impl SignInPage<'_> {
    pub(crate) fn render(&self, sign_in: crate::expiry::login::SignIn) -> Response<RespBody> {
        let nonce = random_secret();
        let browser = &sign_in.browser;
        // The method reads the session only with the browser closed, which closes this page too
        // if that browser shows it.
        let then = sign_in.then.as_ref().map(|then| {
            format!(
                ", then {then}. If {browser} shows this page, copy its address first and open it \
                 in another browser: ssoxy reads the session only once {browser} is closed"
            )
        });
        let guide = format!(
            "Sign in there{}. {}",
            then.unwrap_or_default(),
            sign_in.after.as_deref().unwrap_or_default()
        );
        // The HTML parts go in last, so nothing in them is taken for a placeholder.
        let html = PAGE
            .replace("{browser}", &esc(browser))
            .replace("{guide}", &esc(guide.trim_end()))
            .replace("{site}", &esc(self.site))
            .replace("{login}", &esc(self.login.as_str()))
            .replace("{route}", &esc(self.route))
            .replace("{id}", &esc(self.id))
            .replace("{script_nonce}", &nonce)
            .replace("{who}", self.who)
            .replace("{done}", self.done)
            .replace("{theme}", theme::CSS);
        let csp = format!(
            "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'unsafe-inline'; \
             connect-src 'self'; frame-ancestors 'none'; base-uri 'none'"
        );
        Response::builder()
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CONTENT_SECURITY_POLICY, csp)
            .header(header::X_FRAME_OPTIONS, "DENY")
            // Not no-referrer: with it, Chromium sends `Origin: null` on the form's POST, which
            // the Origin check must refuse. same-origin keeps it from the redirect target.
            .header(header::REFERRER_POLICY, "same-origin")
            .header(header::CACHE_CONTROL, "no-store")
            .body(full(html))
            .unwrap()
    }
}

/// The sign-in page. `{…}` are filled in, escaped.
const PAGE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Sign in to {site} - ssoxy</title>
<meta name="viewport" content="width=device-width, initial-scale=1">
<style>{theme}</style></head>
<body><h1 id="title" data-unreadable="ssoxy can't read your session for {site} yet">Sign in to {site}</h1>
<p>{who} wants to use the MCP server at {site} through ssoxy, with the session your browser has there.</p>
<div id="checking"><p>Checking your session…</p></div>
<div id="out" hidden><p id="notin">You are not signed in to {site} where ssoxy reads your session.</p>
<p class="small" id="why"></p>
<div id="steps"><p><button id="open" class="primary" type="button">Open the sign-in page in {browser}</button></p>
<p class="small">Or open <code>{login}</code> in {browser} yourself. {guide}</p></div>
<p class="small">This page goes on by itself once ssoxy finds your session.</p></div>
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
    // A session ssoxy can't read (a browser to start, a site to allow in the extension) is no
    // sign-in: the message above is the step.
    const title = document.getElementById("title");
    if (s.unreadable === true) title.textContent = title.dataset.unreadable;
    document.getElementById("notin").hidden = s.unreadable === true;
    document.getElementById("steps").hidden = s.unreadable === true;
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
    let (code, msg, _) = sign_in_answer(body)?;
    Some((code, msg))
}

/// [`sign_in_message`], and what the answer says to a host that signs in on ssoxy's page, when it
/// asks for one: fixed words, where the first message is the source's own.
pub(crate) fn sign_in_answer(body: &[u8]) -> Option<(String, String, Option<String>)> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let ours = [
        "session_expired",
        proxy::SESSION_UNREADABLE,
        proxy::EXTENSION_NOT_CONNECTED,
        "screen_declined",
    ];
    let code = v["error"].as_str().filter(|c| ours.contains(c))?;
    let msg = v["message"].as_str().unwrap_or_default();
    let host = v["sign_in"]["message"].as_str().map(str::to_owned);
    Some((code.to_owned(), msg.to_owned(), host))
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
/// own scheme (§7.1), such as `cursor://`. PKCE keeps a code that lands elsewhere useless. Apps'
/// schemes can't be listed, so the schemes that run something other than an app's sign-in are:
/// the browser's own, and Windows' shell handlers, which search, open settings or install apps.
fn allowed_redirect(uri: &str) -> bool {
    let Ok(u) = Url::parse(uri) else {
        return false;
    };
    let scheme = u.scheme();
    let scheme_ok = match scheme {
        "http" => loopback(&u),
        "javascript" | "data" | "file" | "blob" | "about" | "vbscript" | "ws" | "wss"
        | "view-source" | "search" | "search-ms" | "shell" | "explorer" | "microsoft-edge"
        | "res" | "its" | "mk" | "hcp" | "smb" | "jar" => false,
        // ms-settings:, ms-appinstaller:, ms-msdt: and the rest of Windows' own.
        _ => !scheme.starts_with("ms-"),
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

/// Whether `resource` names this server: its endpoint, or its root as the root metadata names it
/// (RFC 9728 §3.3), with or without a trailing slash, its scheme and host in any case.
fn same_resource(resource: &str, base: &str) -> bool {
    let (Ok(r), Ok(b)) = (Url::parse(resource), Url::parse(base)) else {
        return false;
    };
    r.origin() == b.origin()
        && r.query().is_none()
        && r.fragment().is_none()
        && matches!(r.path().trim_end_matches('/'), "" | "/mcp")
}

/// Who vouches for the client's name, as the page shows it (CIMD §10.10): the host its metadata
/// document is on, or no one.
fn named_by(client: &Client) -> String {
    match &client.from {
        Some(host) => format!("as {host} describes it"),
        None => "a name it gave itself, which ssoxy can't check".into(),
    }
}

fn client_name(meta: &Value) -> String {
    let name = meta["client_name"].as_str().unwrap_or("An MCP client");
    name.chars().take(80).collect()
}

/// The strings in a JSON array.
fn strings(v: &Value) -> impl Iterator<Item = String> + '_ {
    let all = v.as_array().into_iter().flatten();
    all.filter_map(|u| u.as_str().map(str::to_owned))
}

/// Fetches the metadata document at `id` (OAuth Client ID Metadata Document): the client, and how
/// long to keep it.
async fn fetch_client(id: &str) -> Result<(Client, Duration), String> {
    // https with a path, no fragment or user, as MCP's client registration requires, and in the
    // form a URL parser leaves it, so no `.` or `..` segments.
    let url = Url::parse(id).ok().filter(|u| {
        u.as_str() == id
            && u.path() != "/"
            && u.fragment().is_none()
            && u.username().is_empty()
            && u.password().is_none()
    });
    let url = url.ok_or("the client_id must be an https URL with a path")?;
    let private = "the client's metadata document is on a local or private address, which ssoxy \
                   does not fetch from";
    let addrs = public_addrs(&url).await.ok_or(private)?;
    let mut client = http_client()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10));
    // The name goes to the addresses just checked, so it can't resolve elsewhere for the fetch.
    // Not on the client's resolver, which a proxy's name goes through too: that one may well be
    // on a private address. Through a proxy, the proxy resolves the name.
    if let Some(Host::Domain(name)) = url.host() {
        client = client.resolve_to_addrs(name, &addrs);
    }
    let failed = |e: reqwest::Error| format!("could not fetch the client's metadata document: {e}");
    let resp = async {
        let req = client.build()?.get(url.as_str());
        req.header(header::ACCEPT, "application/json")
            .send()
            .await?
            .error_for_status()
    }
    .await
    .map_err(failed)?;
    let keep = max_age(resp.headers());
    let doc = capped(resp, MAX_DOC).await?;
    Ok((described(id, &doc)?, keep))
}

/// The addresses `url`'s host has here, `None` if any is not public: a metadata document is never
/// fetched from loopback, a private network or another special-use address (CIMD §10.7), and
/// {proxy} passes nothing on to one. None at all is fine: only a proxy can reach such a host then,
/// and it resolves the name itself.
pub(crate) async fn public_addrs(url: &Url) -> Option<Vec<SocketAddr>> {
    let port = url.port_or_known_default().unwrap_or(443);
    let addrs: Vec<SocketAddr> = match url.host() {
        Some(Host::Domain(name)) => tokio::net::lookup_host((name, port))
            .await
            .map(Iterator::collect)
            .unwrap_or_default(),
        Some(Host::Ipv4(ip)) => vec![(ip, port).into()],
        Some(Host::Ipv6(ip)) => vec![(ip, port).into()],
        None => Vec::new(),
    };
    addrs.iter().all(|a| public(a.ip())).then_some(addrs)
}

/// Whether `ip` is a public unicast address: none of RFC 6890's special-use ranges, nor one that
/// stands for such an IPv4 address.
fn public(ip: std::net::IpAddr) -> bool {
    use std::net::{IpAddr, Ipv4Addr};
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_unspecified()
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || a == 0
                || a == 100 && b & 0xc0 == 64 // shared address space, 100.64.0.0/10
                || a == 192 && b == 0 && c == 0 // IETF protocol assignments, 192.0.0.0/24
                || a == 198 && b & 0xfe == 18 // benchmarking, 198.18.0.0/15
                || a >= 240)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let v4 =
                |hi: u16, lo: u16| IpAddr::V4(Ipv4Addr::from(u32::from(hi) << 16 | u32::from(lo)));
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return public(mapped.into());
            }
            // NAT64's well-known prefix (DNS64 answers with it) and 6to4 carry an IPv4 address.
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return public(v4(s[6], s[7]));
            }
            if s[0] == 0x2002 {
                return public(v4(s[1], s[2]));
            }
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || s[0] & 0xffc0 == 0xfec0 // site-local, deprecated
                || s[0] == 0x2001 && s[1] < 0x200 // IETF protocol assignments, 2001::/23
                || s[0] == 0x2001 && s[1] == 0xdb8 // documentation
                || s[0] == 0x64 && s[1] == 0xff9b // NAT64 for local use, 64:ff9b:1::/48
                || s[0] == 0x100 && s[1..4] == [0, 0, 0] // discard-only, 100::/64
                || s[..6] == [0; 6]) // IPv4-compatible, deprecated
        }
    }
}

/// The body of `resp`, refused once it passes `cap` bytes, without reading further.
async fn capped(mut resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    let mut doc = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("could not fetch the client's metadata document: {e}"))?
    {
        if doc.len() + chunk.len() > cap {
            return Err(format!(
                "the client's metadata document is over {} KB",
                cap / 1024
            ));
        }
        doc.extend_from_slice(&chunk);
    }
    Ok(doc)
}

/// The client that the metadata document `doc` at `id` describes. It must name `id`, and have
/// `client_name` and `redirect_uris`.
fn described(id: &str, doc: &[u8]) -> Result<Client, String> {
    let meta: Value = serde_json::from_slice(doc)
        .ok()
        .filter(Value::is_object)
        .ok_or("the client's metadata document is not JSON")?;
    if meta["client_id"] != id {
        return Err("the client's metadata document names another client_id".into());
    }
    if !meta["client_name"].is_string() {
        return Err("the client's metadata document has no client_name".into());
    }
    let redirect_uris: Vec<String> = strings(&meta["redirect_uris"]).collect();
    if redirect_uris.is_empty() {
        return Err("the client's metadata document has no redirect_uris".into());
    }
    Ok(Client {
        name: client_name(&meta),
        redirect_uris: redirect_uris
            .into_iter()
            .filter(|u| allowed_redirect(u))
            .collect(),
        from: Url::parse(id)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned)),
    })
}

/// How long to keep a document by its `Cache-Control`: `max-age`, at most a day, none for
/// `no-store` or `no-cache`, else an hour.
fn max_age(headers: &HeaderMap) -> Duration {
    let directives = headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|d| d.trim().to_ascii_lowercase());
    let secs = directives.filter_map(|d| match d.as_str() {
        "no-store" | "no-cache" => Some(0),
        _ => d.strip_prefix("max-age=")?.parse::<u64>().ok(),
    });
    secs.min()
        .map_or(DOC_TTL, |s| Duration::from_secs(s).min(DOC_TTL_MAX))
}

/// The redirect that gives the host its answer, with `state` and `iss` (RFC 9207).
fn send_back(
    base: &str,
    redirect_uri: &str,
    state: Option<&str>,
    answer: &[(&str, &str)],
) -> Response<RespBody> {
    let Ok(mut to) = Url::parse(redirect_uri) else {
        return error_page("bad redirect_uri");
    };
    {
        let mut q = to.query_pairs_mut();
        q.extend_pairs(answer);
        if let Some(state) = state {
            q.append_pair("state", state);
        }
        q.append_pair("iss", base);
    }
    Response::builder()
        .status(StatusCode::SEE_OTHER)
        .header(header::LOCATION, to.as_str())
        .header(header::CACHE_CONTROL, "no-store")
        .body(empty())
        .unwrap()
}

/// The sign-in page's `id`, from the query.
fn page_id(req: &Request<Incoming>) -> String {
    let query = req.uri().query().unwrap_or("");
    url::form_urlencoded::parse(query.as_bytes())
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}

/// Whether ssoxy's own page sent `req`: its Origin is this endpoint's, never `null`. A browser
/// that sends no Origin must say the request is same-origin in `Sec-Fetch-Site`, which a page
/// can't set; other programs are this user's, as the owner check made sure.
pub(crate) fn from_page(base: &str, req: &Request<Incoming>) -> bool {
    let h = req.headers();
    match h.get(header::ORIGIN) {
        Some(origin) => origin.as_bytes() == base.as_bytes(),
        None => h.get("sec-fetch-site").is_some_and(|v| v == "same-origin"),
    }
}

/// PKCE's S256: BASE64URL(SHA256(verifier)).
fn s256(verifier: &str) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, verifier.as_bytes());
    B64.encode(digest)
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

pub(crate) fn full(body: impl Into<Bytes>) -> RespBody {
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
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>ssoxy</title>\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <style>{}</style><h1>ssoxy can't sign in this client</h1><p>{}</p>",
        theme::CSS,
        esc(why)
    );
    Response::builder()
        .status(StatusCode::BAD_REQUEST)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'unsafe-inline'",
        )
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
            "ms-settings:privacy",
            "ms-appinstaller:?source=https://a.example/x.appx",
            "MS-MSDT:/id",
            "search-ms:query=x",
            "search:query=x",
            "shell:startup",
        ] {
            assert!(!allowed_redirect(bad), "{bad}");
        }
    }

    #[test]
    fn a_metadata_document_names_its_url_and_has_a_name_and_redirects() {
        let id = "https://app.example/client.json";
        let doc = |v: Value| v.to_string().into_bytes();
        let ok = json!({"client_id": id, "client_name": "App", "redirect_uris": ["https://app.example/cb", "javascript:x"]});
        let c = described(id, &doc(ok)).unwrap();
        assert_eq!(
            (c.name.as_str(), c.redirect_uris.as_slice()),
            ("App", ["https://app.example/cb".to_owned()].as_slice())
        );
        // The page names who vouches for the name.
        assert_eq!(named_by(&c), "as app.example describes it");
        let registered = Client { from: None, ..c };
        assert_eq!(
            named_by(&registered),
            "a name it gave itself, which ssoxy can't check"
        );
        for (bad, why) in [
            (
                json!({"client_id": "https://other.example/c.json", "client_name": "App", "redirect_uris": ["https://app.example/cb"]}),
                "another client_id",
            ),
            (
                json!({"client_id": id, "redirect_uris": ["https://app.example/cb"]}),
                "no client_name",
            ),
            (
                json!({"client_id": id, "client_name": "App", "redirect_uris": []}),
                "no redirect_uris",
            ),
            (
                json!({"client_id": id, "client_name": "App"}),
                "no redirect_uris",
            ),
            (json!([id]), "not JSON"),
        ] {
            let err = described(id, &doc(bad)).unwrap_err();
            assert!(err.contains(why), "{err}");
        }
    }

    #[test]
    fn a_metadata_document_is_kept_for_its_max_age_up_to_a_day() {
        let kept = |v: &[&str]| {
            let mut h = HeaderMap::new();
            for v in v {
                h.append(header::CACHE_CONTROL, v.parse().unwrap());
            }
            max_age(&h).as_secs()
        };
        assert_eq!(kept(&[]), 3600);
        assert_eq!(kept(&["public, Max-Age=120"]), 120);
        assert_eq!(kept(&["max-age=999999999"]), 24 * 3600);
        assert_eq!(kept(&["max-age=600", "no-cache"]), 0);
        assert_eq!(kept(&["no-store"]), 0);
        assert_eq!(kept(&["max-age=soon"]), 3600);
    }

    #[test]
    fn metadata_documents_come_only_from_public_addresses() {
        for ok in [
            "93.184.215.14",
            "8.8.8.8",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "2002:808:808::1",
        ] {
            assert!(public(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "192.0.0.8",
            "192.0.2.1",
            "198.18.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "224.0.0.1",
            "::1",
            "::",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1",
            "2002:7f00:1::1",
            "fd00::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "2001:db8::1",
            "2001::1",
            "100::1",
            "::127.0.0.1",
        ] {
            assert!(!public(bad.parse().unwrap()), "{bad}");
        }
    }

    /// A server that never ends its body: reading stops at the cap instead of waiting for it.
    #[tokio::test]
    async fn a_metadata_document_over_the_cap_is_cut_off() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/c.json", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let _ = conn.read(&mut [0; 4096]).await;
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                        transfer-encoding: chunked\r\n\r\n";
            conn.write_all(head.as_bytes()).await.unwrap();
            let chunk = format!("400\r\n{}\r\n", " ".repeat(0x400));
            while conn.write_all(chunk.as_bytes()).await.is_ok() {}
        });
        let resp = http_client().no_proxy().build().unwrap();
        let resp = resp.get(&url).send().await.unwrap();
        let read = tokio::time::timeout(Duration::from_secs(10), capped(resp, MAX_DOC));
        let err = read.await.expect("still reading").unwrap_err();
        assert_eq!(err, "the client's metadata document is over 5 KB");
    }

    #[test]
    fn the_metadata_documents_kept_stay_under_the_cap() {
        let client = Client {
            name: "App".into(),
            redirect_uris: vec!["https://app.example/cb".into()],
            from: Some("app.example".into()),
        };
        let mut docs = Docs::default();
        docs.put("first", Ok(client.clone()), Duration::from_secs(10));
        for i in 0..MAX_DOCS {
            docs.put(
                &format!("{i}"),
                Ok(client.clone()),
                Duration::from_secs(3600),
            );
        }
        assert_eq!(docs.0.len(), MAX_DOCS);
        assert!(docs.get("first").is_none(), "the one due first went");
        assert!(docs.get("0").is_some_and(|c| c.is_ok()));
        // A refusal is kept too, and an expired entry is gone.
        docs.put("bad", Err("no".into()), Duration::from_secs(60));
        assert_eq!(docs.get("bad"), Some(Err("no".into())));
        docs.put("gone", Ok(client), Duration::ZERO);
        assert!(docs.get("gone").is_none());
        assert_eq!(docs.0.len(), MAX_DOCS);
    }

    #[test]
    fn a_resource_names_the_endpoint_or_the_root() {
        let base = "http://127.0.0.1:8931";
        for ok in [
            "http://127.0.0.1:8931/mcp",
            "http://127.0.0.1:8931/mcp/",
            "HTTP://127.0.0.1:8931/mcp",
            "http://127.0.0.1:8931",
            "http://127.0.0.1:8931/",
        ] {
            assert!(same_resource(ok, base), "{ok}");
        }
        for bad in [
            "http://127.0.0.1:8932/mcp",
            "http://localhost:8931/mcp",
            "https://127.0.0.1:8931/mcp",
            "http://127.0.0.1:8931/other",
            "http://127.0.0.1:8931/mcp?x=1",
            "http://127.0.0.1:8931/MCP",
            "/mcp",
        ] {
            assert!(!same_resource(bad, base), "{bad}");
        }
        let base = "http://localhost:8931";
        assert!(same_resource("http://LOCALHOST:8931/mcp", base));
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
