//! Loopback reverse proxy. OWNER: proxy worker (lead).
//!
//! Server side is hyper. How each request is fulfilled is the [`Upstream`] seam: core buffers the
//! request body so it can retry once, runs the security and expiry checks, rewrites headers and
//! `Location`, strips `Set-Cookie` from the child's view, and streams response bodies through so
//! SSE / streamable-HTTP work. The cookie-replay backend lives behind the seam, so a method that
//! proxies through the browser plugs in without touching this loop.
use crate::{
    ask,
    code::Code,
    config::RunArgs,
    expiry::{
        EXPIRED_PREFIX,
        detect::{self, Observed, Verdict},
        login,
    },
    notify,
    upstream::{
        BoxErr, Refresh, RespBody, Upstream, UpstreamRequest, UpstreamResponse, http_client,
    },
};
use anyhow::{Context, Result};
use bytes::Bytes;
use futures_util::{StreamExt, stream};
use http_body_util::{BodyExt, BodyStream, Full, LengthLimitError, Limited, StreamBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::Incoming,
    header::{self, HeaderMap, HeaderName, HeaderValue},
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::net::TcpListener;
use url::Url;

mod csrf;
mod tunnel;
pub use tunnel::CaFile;
mod page;

/// On a request of the `mcp` bridge whose refusal the host shows as a URL elicitation of ssoxy's
/// sign-in page, on every check for the session, and on the `DELETE` that ends its session at
/// exit: an expired session opens nothing, shows no dialog and notifies nothing, as for `serve`.
/// `watch` marks the bridge's own requests (its checks while it waits, that `DELETE`), which read
/// the session only where a read costs the user nothing ([`Upstream::reread_after`]); `host` may
/// read. Never sent on to the site.
pub(crate) const HOST_SIGNS_IN: &str = "ssoxy-sign-in";
/// The code of ssoxy's own 401 for a session it can't read, which is no sign-in to ask for.
pub(crate) const SESSION_UNREADABLE: &str = "session_unreadable";
/// The code of ssoxy's own 401 when the extension it reads the session through can't be reached:
/// the browser is closed, or its host is not set up ([`crate::code::Code::ExtensionNotConnected`]).
pub(crate) const EXTENSION_NOT_CONNECTED: &str = "extension_not_connected";
/// Whether `code` is one of ssoxy's 401s for a session it can't read, which is no sign-in to ask for.
pub(crate) fn is_unreadable(code: &str) -> bool {
    code == SESSION_UNREADABLE || code == EXTENSION_NOT_CONNECTED
}

/// Cap on a buffered request body; larger ones are rejected rather than held in memory.
/// shortcut: 16 MiB request-body cap to keep retry-once simple; raise if a target needs big uploads.
const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

/// The least time between two reads of the session for quiet requests ([`tunnel::quiet`]), which a
/// page can send in a loop.
const QUIET_REREAD_AFTER: Duration = Duration::from_secs(10);

/// The reads quiet requests made ([`quiet_refresh`]).
#[derive(Default)]
struct QuietReads {
    /// When the next may start.
    next: Option<Instant>,
    /// When the last finished, and what it found.
    last: Option<(Instant, Refresh)>,
}

/// Shared state cloned into every request handler.
struct State<U> {
    args: RunArgs,
    target: Url,
    /// Origin of the target, e.g. "https://app.example.org".
    target_origin: String,
    local_url: String,
    secret: String,
    upstream: U,
    /// The client for what goes to the site without the session: with `--allow-anonymous`, a request
    /// without a token, and a request through the tunnel that another site sent
    /// ([`tunnel::signed_in`]).
    direct: reqwest::Client,
    /// Single-flight gate for [`rotate`]: when the last rotation finished and whether it worked.
    rotation: tokio::sync::Mutex<Option<(Instant, bool)>>,
    /// What the proxy knows of the site's session-bound CSRF token.
    csrf: std::sync::Mutex<csrf::Known>,
    /// The reads quiet requests made ([`quiet_refresh`]); held during one, so others wait for it.
    quiet_reads: tokio::sync::Mutex<QuietReads>,
    /// Whether this process's sign-in dialog is open, from the moment it is claimed: requests
    /// that wait for it ([`hold`]) watch it close.
    signing: tokio::sync::watch::Sender<bool>,
    /// Whether ssoxy opened the site to let it renew its own session ([`login::renew`]), which
    /// comes before the dialog: requests wait for it to end, whatever runs them.
    renewing: tokio::sync::watch::Sender<bool>,
    /// Whether `serve` fronts the proxy ([`start_for_serve`]).
    serve: bool,
    /// What answers a `CONNECT` to the site's host, for a site on HTTPS ([`tunnel`]).
    mitm: Option<tunnel::Mitm>,
    /// The `mcp` bridge's sign-in page ([`page`]); `serve` has its own.
    page: Option<page::Page>,
    /// The lines [`say`] printed, for the tests to read.
    #[cfg(test)]
    said: Arc<std::sync::Mutex<Vec<String>>>,
}

pub struct Proxy {
    pub port: u16,
    pub secret: String,
    /// The per-run CA that signs the site's certificate in a tunnel through `{proxy}`, PEM: `{ca}`.
    /// `None` for a site on plain HTTP.
    pub ca_pem: Option<String>,
    _task: tokio::task::JoinHandle<()>,
    sign_in: Box<dyn Fn(String) -> bool + Send + Sync>,
    /// The lines [`say`] printed, for the tests to read.
    #[cfg(test)]
    said: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Proxy {
    /// The per-run CA in a file, for `{ca}`; an error for a site on plain HTTP.
    pub fn ca_file(&self) -> Result<CaFile> {
        CaFile::write(self.ca_pem.as_deref())
    }

    /// The lines the proxy said on stderr ([`say`]).
    #[cfg(test)]
    fn said(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }

    /// Guides the user through signing in, as an expired session does: see [`guide`].
    pub fn sign_in(&self, fallback: String) -> bool {
        (self.sign_in)(fallback)
    }
}

/// Bind 127.0.0.1:args.port, spawn the accept loop, return once listening.
pub async fn start<U: Upstream>(args: &RunArgs, upstream: U, secret: String) -> Result<Proxy> {
    start_as(args, upstream, secret, false).await
}

/// [`start`] behind `serve`, whose MCP host signs in through `serve`'s page: an expired session
/// gets a 401 that says to sign in from the host, and opens nothing, notifies nothing and prints
/// nothing, since `serve` logs when the session ends.
pub(crate) async fn start_for_serve<U: Upstream>(
    args: &RunArgs,
    upstream: U,
    secret: String,
) -> Result<Proxy> {
    start_as(args, upstream, secret, true).await
}

async fn start_as<U: Upstream>(
    args: &RunArgs,
    upstream: U,
    secret: String,
    serve: bool,
) -> Result<Proxy> {
    let target = args.target.clone();
    let target_origin = origin_of(&target);

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], args.port)))
        .await
        .with_context(|| format!("binding 127.0.0.1:{}", args.port))?;
    let port = listener.local_addr()?.port();
    let local_url = format!("http://127.0.0.1:{port}");
    let direct = http_client()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building the HTTP client for requests without the session")?;

    let mitm = tunnel::Mitm::new(&target, &local_url)?;
    let ca_pem = mitm.as_ref().map(|m| m.ca_pem.clone());
    let state = Arc::new(State {
        args: args.clone(),
        target,
        target_origin,
        local_url,
        secret: secret.clone(),
        upstream,
        direct,
        rotation: Default::default(),
        csrf: Default::default(),
        quiet_reads: Default::default(),
        signing: tokio::sync::watch::Sender::new(false),
        renewing: tokio::sync::watch::Sender::new(false),
        serve,
        mitm,
        page: (args.bridge && !serve)
            .then(page::Page::new)
            .transpose()
            .context("building the HTTP client for the sign-in page")?,
        #[cfg(test)]
        said: Default::default(),
    });

    let guided = Arc::clone(&state);
    #[cfg(test)]
    let said = Arc::clone(&state.said);
    let task = tokio::spawn(async move {
        loop {
            let (stream, peer) = match listener.accept().await {
                Ok(v) => v,
                Err(e) => {
                    if let Some(pause) = accept_backoff(&e) {
                        eprintln!("ssoxy: accepting a connection failed: {e}");
                        tokio::time::sleep(pause).await;
                    }
                    continue;
                }
            };
            let state = state.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |req| handle(state.clone(), req, peer));
                // An error here is the client hanging up mid-request, which needs no report.
                let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                    .serve_connection_with_upgrades(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    Ok(Proxy {
        port,
        secret,
        ca_pem,
        _task: task,
        sign_in: Box::new(move |fallback| guide(&guided, fallback)),
        #[cfg(test)]
        said,
    })
}

/// When dialogs are on, opens the login page, lets the site renew its own session if the method
/// can read it meanwhile, and otherwise guides the user through signing in, on a thread of its own
/// ([`login::guide`]), and returns true, as it does while another wrapper's dialog is
/// open. When they are off, or when a dialog closed within the cooldown, it returns false, and the
/// caller tells the user as before. `fallback` is that notice, for a dialog that could not show.
fn guide<U: Upstream>(state: &Arc<State<U>>, fallback: String) -> bool {
    if !ask::available() {
        return false;
    }
    // Taking the site's lock and marking this process's dialog open are one step, so a request
    // that comes in between waits with the dialog instead of finding the lock held elsewhere.
    // With this process's dialog already open, `start` stays `Elsewhere`: a dialog is under way.
    let mut start = login::Start::Elsewhere;
    let how = state.upstream.sign_in();
    state.signing.send_if_modified(|open| {
        if *open {
            return false;
        }
        start = login::start(&state.target, state.args.state_dir.as_deref());
        *open = matches!(start, login::Start::Here(_));
        if *open {
            let renews = !state.args.no_open && !how.renews_within.is_zero();
            state.renewing.send_replace(renews);
        }
        *open
    });
    let held = match start {
        login::Start::Here(held) => held,
        login::Start::Elsewhere => return true,
        login::Start::Skip => return false,
    };
    let state = Arc::clone(state);
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let args = &state.args;
        let login_url = args.login_url.as_ref().unwrap_or(&state.target);
        let guided = login::guide(
            held,
            &state.target,
            login_url,
            args.state_dir.as_deref(),
            args.no_open,
            &how,
            || state.upstream.open_login(login_url),
            || runtime.block_on(state.upstream.reread()),
            || {
                state.renewing.send_replace(false);
            },
        );
        state.signing.send_replace(false);
        if guided == login::Guide::Unshown {
            notify::tell("needs you to log in", &fallback);
        }
    });
    true
}

/// Whether a request that found the session expired waits for this process's sign-in dialog to
/// close, then goes again: in a terminal, where a person waits for the command. Not under an MCP
/// host, which gives a call less time than a sign-in takes, and not for the `mcp` bridge.
fn hold<U>(state: &State<U>) -> bool {
    state.args.terminal && !state.args.bridge && *state.signing.borrow()
}

/// Says `msg` on stderr, at most once a minute across wrappers per `kind`. Only a note: the answer
/// is passed on and nothing is read again, sent again or opened, because ssoxy only suspects the
/// session.
fn say<U>(state: &State<U>, kind: &str, msg: String) {
    let dir = state.args.state_dir.as_deref();
    // Said every time where the claim cannot be kept, rather than never.
    if login::claim(&state.target, dir, kind)
        || login::path(&state.target, dir, kind).is_none_or(|claim| !claim.exists())
    {
        eprintln!("ssoxy: {msg}");
        #[cfg(test)]
        state.said.lock().unwrap().push(msg);
    }
}

/// What to add to a failed attempt's message when reading the session failed.
fn unreadable(found: &login::Renew) -> String {
    match found {
        login::Renew::Failed(why) => {
            format!(
                "; ssoxy could not read your session meanwhile: {}",
                why.trim_end_matches('.')
            )
        }
        _ => String::new(),
    }
}

/// The longest a request waits for the site to renew its own session when the caller is not a
/// terminal: MCP hosts give a call about 30 seconds, and the attempt itself runs on.
const RENEWAL_HOLD: Duration = if cfg!(test) {
    Duration::from_millis(150)
} else {
    Duration::from_secs(25)
};

/// Waits for this process's attempt to let the site renew its session ([`login::renew`]) to end.
/// A terminal waits for as long as it takes; others give up after [`RENEWAL_HOLD`], and get ssoxy's
/// answer for it, since the attempt carries on and a retry finds the session.
async fn renewal_wait<U: Upstream>(state: &State<U>, json: Json) -> Option<Response<RespBody>> {
    let mut over = state.renewing.subscribe();
    let wait = over.wait_for(|on| !on);
    if state.args.terminal {
        let _ = wait.await;
        return None;
    }
    let late = tokio::time::timeout(RENEWAL_HOLD, wait).await.is_err();
    late.then(|| renewing_answer(state, json))
}

/// The 401 for a request that came while ssoxy, or another wrapper, lets the site renew its
/// session, or that stopped waiting for it. It is the answer of an expired session as it always
/// was (the same code and the same words, which clients and the lab's checks match), with the
/// attempt added: the site may renew it, so a retry in a moment may work without logging in.
fn renewing_answer<U: Upstream>(state: &State<U>, json: Json) -> Response<RespBody> {
    let login_url = state.args.login_url.as_ref().unwrap_or(&state.target);
    eprintln!(
        "ssoxy: session for {} expired: log in in your browser, then retry; ssoxy also opened the \
         site to renew the session itself, so retry in a moment first",
        state.target_origin
    );
    let msg = format!(
        "{EXPIRED_PREFIX}{} expired; log in at {login_url} in your browser, then retry. \
         ssoxy also opened the site in your browser to renew the session itself: retry in a \
         moment, and log in only if that still fails",
        state.target_origin
    );
    sign_in_answer(
        state,
        json,
        StatusCode::UNAUTHORIZED,
        "session_expired",
        None,
        &msg,
    )
}

/// After the session was read again, a write may need the site's CSRF token again: returns
/// whether the token was asked for already. Only a write whose issuers all said they have none
/// was; issuers that could not say may have refused the old session.
fn new_session<U>(state: &State<U>, tokened: bool) -> bool {
    let mut known = state.csrf.lock().unwrap();
    let settled = std::mem::take(&mut known.none);
    tokened && settled && known.token.is_none()
}

/// How long to wait after a failed accept. A connection reset or aborted before it was accepted is
/// that client's problem: carry on at once. Anything else, such as running out of file descriptors
/// (EMFILE), fails again right away, so wait a second instead of spinning, as axum's `serve` does.
fn accept_backoff(e: &std::io::Error) -> Option<Duration> {
    use std::io::ErrorKind::*;
    match e.kind() {
        ConnectionRefused | ConnectionAborted | ConnectionReset => None,
        _ => Some(Duration::from_secs(1)),
    }
}

fn origin_of(u: &Url) -> String {
    // url::Origin::ascii_serialization gives scheme://host[:port] with no trailing slash.
    u.origin().ascii_serialization()
}

/// One of ssoxy's own answers, never the site's. JSON when the client takes it, since API clients
/// parse an error body as JSON and report a parse error for text: mcp-grafana's go-openapi client
/// reads it into Grafana's `{"message": ...}` error, and argocd-mcp calls `response.json()` on
/// every answer. `code` names the error for programs; `msg` is for people.
fn answer(json: Json, status: StatusCode, code: &str, msg: &str) -> Response<RespBody> {
    let (content_type, body) = match json {
        Json::Yes => (
            "application/json",
            serde_json::json!({ "error": code, "message": msg }).to_string(),
        ),
        Json::WithErrors => (
            "application/json",
            serde_json::json!({ "error": code, "message": msg, "errors": [msg] }).to_string(),
        ),
        Json::No => ("text/plain; charset=utf-8", format!("{msg}\n")),
    };
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(
            Full::new(Bytes::from(body))
                .map_err(|e| -> BoxErr { match e {} })
                .boxed(),
        )
        .unwrap()
}

/// [`answer`] for one that asks for a sign-in. To the `mcp` bridge it also names the sign-in page
/// ([`page`]) and what a host says with it, for a host that signs in through a URL.
fn sign_in_answer<U: Upstream>(
    state: &State<U>,
    json: Json,
    status: StatusCode,
    code: &str,
    // What to do, for `extension_not_connected`: the source's fixed words, read once with the code.
    ask: Option<&str>,
    msg: &str,
) -> Response<RespBody> {
    // An expired session of a jar with no login in it: say that too, for the caller to act on.
    let note = (code == "session_expired")
        .then(|| state.upstream.anonymous())
        .flatten();
    let msg = &match note {
        Some(note) => format!("{msg}. {note}"),
        None => msg.to_owned(),
    };
    let Some(page) = state.page.as_ref().filter(|_| json == Json::Yes) else {
        return answer(json, status, code, msg);
    };
    // A session that can't be read is no sign-in to ask for. What the host is told is fixed, with
    // the host only: the source's own words (a path, a profile) stay on stderr, and, for a
    // click, on ssoxy's page (ADR 0043).
    let message = match code {
        SESSION_UNREADABLE => format!(
            "ssoxy can't read your session for {} yet. If the ssoxy extension lists {} under \
             \"Requested by ssoxy\", click its icon and click Allow there; else ssoxy's stderr says \
             why",
            state.target_origin,
            state.target.host_str().unwrap_or_default()
        ),
        // `ask` is the source's fixed words for what the user does, as it knows the cause.
        EXTENSION_NOT_CONNECTED => format!(
            "ssoxy can't use its extension to read your session for {} yet. {}. ssoxy's stderr says \
             why",
            state.target_origin,
            ask.unwrap_or_default().trim_end_matches('.')
        ),
        _ => format!(
            "Sign in to {} so that ssoxy can use your browser session there",
            state.target_origin
        ),
    };
    let page = serde_json::json!({ "url": page.url(&state.local_url), "message": message });
    let body = serde_json::json!({ "error": code, "message": msg, "sign_in": page });
    crate::serve::json_reply(status, body)
}

/// The form of ssoxy's own answer to a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Json {
    /// Plain text, for a client that doesn't take JSON.
    No,
    /// `{"error": code, "message": msg}`, for every other client.
    Yes,
    /// JSON with the message in an `errors` list too, for Vault's Go client, which prints only
    /// that list (`api.ResponseError`) and sends `X-Vault-Request: true` on every request. Other
    /// clients read `errors` their own way: go-containerregistry's expects objects in it.
    WithErrors,
}

/// What a request's `Accept` says about JSON.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Accept {
    /// Names a JSON type: `application/json` or a `+json` one.
    Json,
    /// Takes JSON among anything else: `*/*` (what Node's `fetch`, Python's requests and curl
    /// send) or `application/*`, or has no `Accept` at all, as from Go's HTTP client.
    Any,
    /// Names only other types, such as `text/html`.
    Other,
}

impl Accept {
    fn of(header: Option<&HeaderValue>) -> Self {
        let Some(header) = header else {
            return Self::Any;
        };
        let mut any = false;
        for range in header.to_str().unwrap_or_default().split(',') {
            let media = range.split(';').next().unwrap_or_default().trim();
            let is = |t: &str| media.eq_ignore_ascii_case(t);
            let suffix = media.len().checked_sub(5).and_then(|i| media.get(i..));
            if is("application/json") || suffix.is_some_and(|s| s.eq_ignore_ascii_case("+json")) {
                return Self::Json;
            }
            any |= is("*/*") || is("application/*");
        }
        if any { Self::Any } else { Self::Other }
    }
}

/// The site's address for a command that uses ssoxy as its HTTP proxy through {proxy}. `.invalid`
/// never resolves (RFC 6761), so a client that goes around its proxy fails at DNS instead of
/// sending its own credentials to the site in clear text.
const FORWARD_HOST: &str = "ssoxy.invalid";

/// Reject requests that are not clearly from the local non-browser client, else return the URL the
/// client addresses ssoxy by ([`base_of`]) and whether the request goes without the session. One
/// that `may_be_anonymous` (--allow-anonymous, no credentials) skips only the token check, and must
/// then go without it. Boxed: a response is large, and the `Ok` path is the common one.
fn security_reject<U>(
    state: &State<U>,
    req: &Request<Incoming>,
    json: Json,
    may_be_anonymous: bool,
) -> Result<(String, bool), Box<Response<RespBody>>> {
    // Host must be the loopback address we advertised, or the site's through {proxy}. HTTP/2
    // carries it in `:authority`, and a request to a proxy in the request line, which hyper both
    // put in the URI; a proxy then ignores Host (RFC 9112, section 3.2.2).
    let base = req
        .uri()
        .authority()
        .map(|a| a.as_str())
        .or_else(|| req.headers().get(header::HOST)?.to_str().ok())
        .and_then(|authority| base_of(state, authority));
    let refuse = |status, code, msg: &str| Err(Box::new(answer(json, status, code, msg)));
    let proxy_auth = req.headers().contains_key(header::PROXY_AUTHORIZATION);
    let token_msg = "ssoxy: missing or wrong token: send the token ssoxy put in place of {token} \
                     in Authorization or Proxy-Authorization, as `Bearer <token>`, `<scheme> \
                     <token>` or the Basic auth password, or use {proxy} as the command's HTTP proxy";
    let Some(base) = base else {
        // A request to a proxy names a URL, which a web page that rebinds a name can't: challenge a
        // client that sends a proxy's password only once asked.
        if req.uri().scheme().is_some() && !proxy_auth {
            return Err(Box::new(challenge(json, token_msg)));
        }
        // Names no site: a web page that rebinds a name to 127.0.0.1 can read this answer.
        let msg = format!(
            "ssoxy: bad Host header: ssoxy answers only at {}, and at http://{FORWARD_HOST} as \
             the command's HTTP proxy through {{proxy}}",
            state.local_url
        );
        return refuse(StatusCode::FORBIDDEN, "bad_host", &msg);
    };
    // Browsers always attach Origin / Sec-Fetch-Site; the legitimate client does not, but for
    // `request`, which sends what its caller gave. No page has its token.
    let own = state.args.headers_as_written
        && carries(req.headers(), header::AUTHORIZATION, &state.secret);
    if !own
        && (req.headers().contains_key(header::ORIGIN)
            || req.headers().contains_key("sec-fetch-site"))
    {
        return refuse(
            StatusCode::FORBIDDEN,
            "browser_request",
            "ssoxy: browser-originated requests are not allowed",
        );
    }
    // A browser sends no Origin on a GET it sends without CORS, nor Sec-Fetch-* to http://, so a
    // page that a browser through {proxy} loads from elsewhere shows only in its Referer: one from
    // anywhere but ssoxy's name or the site. A page that sends none still passes, so a browser
    // through {proxy} bypasses its proxy for ssoxy.invalid.
    let referer = req
        .headers()
        .get(header::REFERER)
        .and_then(|v| v.to_str().ok())
        .filter(|r| !r.trim().is_empty());
    let from = referer.map(|r| Url::parse(r).ok().map(|u| origin_of(&u)));
    if base != state.local_url
        && let Some(from) = from
        && from.as_deref() != Some(base.as_str())
        && from.as_deref() != Some(state.target_origin.as_str())
    {
        return refuse(
            StatusCode::FORBIDDEN,
            "browser_request",
            "ssoxy: browser-originated requests are not allowed",
        );
    }
    // {proxy} always carries the token, so a request to ssoxy as a proxy is never anonymous: a
    // client that sends the token only when challenged (.NET) gets the 407 below.
    if may_be_anonymous && base == state.local_url {
        return Ok((base, true));
    }
    // The per-run secret the command got from {token} or {proxy}, on every other request, in any
    // field of either header: `Proxy-Authorization` leaves `Authorization` to the command's own
    // credentials.
    let h = req.headers();
    if carries(h, header::AUTHORIZATION, &state.secret)
        || carries(h, header::PROXY_AUTHORIZATION, &state.secret)
    {
        return Ok((base, false));
    }
    if base != state.local_url && !proxy_auth {
        return Err(Box::new(challenge(json, token_msg)));
    }
    refuse(StatusCode::FORBIDDEN, "bad_token", token_msg)
}

/// What a browser's `User-Agent` names: its engine or itself. A command that names one too gets
/// the quiet rules at `http://ssoxy.invalid` (no login page, no read of Chromium's cookies after
/// expiry, and no session from the capture method), the safe side to err on, so the list leans wide.
/// PowerShell's `Mozilla/`, curl's and a bot's in the classic `Mozilla/5.0 (compatible; …)` form
/// name none; a crawler's that copies a browser's, as Googlebot's current one does, names one.
const BROWSER_TOKENS: [&[u8]; 10] = [
    b"AppleWebKit/",
    b"Gecko",
    b"Firefox/",
    b"Chrome/",
    b"Safari/",
    b"Trident/",
    b"Servo/",
    b"Ladybird/",
    b"NetSurf/",
    b"Lightpanda/",
];

/// Whether `req` carries a browser's `User-Agent`, one that names a browser or its engine
/// ([`BROWSER_TOKENS`]). A request with `Sec-Fetch-Site` never gets here: security_reject refuses
/// it first. A tool that imitates a browser may or may not name one, by the fingerprint it picks.
fn browser_agent(req: &Request<Incoming>) -> bool {
    req.headers()
        .get(header::USER_AGENT)
        .is_some_and(|ua| names_a_browser(ua.as_bytes()))
}

/// Bytes, not text: a `User-Agent` that isn't ASCII still counts by what it names.
fn names_a_browser(ua: &[u8]) -> bool {
    BROWSER_TOKENS
        .iter()
        .any(|t| ua.windows(t.len()).any(|w| w == *t))
}

/// The URL the client addresses ssoxy by, from the request's `authority`: ssoxy's own
/// `http://127.0.0.1:<port>`, or `http://ssoxy.invalid` ([`FORWARD_HOST`]) as the command's HTTP
/// proxy through {proxy}. `None` for any other host, such as one a web page's DNS rebinding sends.
fn base_of<U>(state: &State<U>, authority: &str) -> Option<String> {
    let port = state.local_url.rsplit(':').next().unwrap_or("");
    if authority == format!("127.0.0.1:{port}") || authority == format!("localhost:{port}") {
        return Some(state.local_url.clone());
    }
    let a: hyper::http::uri::Authority = authority.parse().ok()?;
    (a.host().eq_ignore_ascii_case(FORWARD_HOST) && a.port_u16().unwrap_or(80) == 80)
        .then(|| format!("http://{FORWARD_HOST}"))
}

/// Whether `req` is an `http://` request through {proxy} to any host but ssoxy's own names (on any
/// port): the site's own `http://` URL, or another host. It carries the token, so no web page sent
/// it.
fn passes_by<U>(state: &State<U>, req: &Request<Incoming>) -> bool {
    req.uri().scheme() == Some(&hyper::http::uri::Scheme::HTTP)
        && req.uri().authority().is_some_and(|a| {
            !a.host().eq_ignore_ascii_case(FORWARD_HOST) && base_of(state, a.as_str()).is_none()
        })
        && carries(req.headers(), header::PROXY_AUTHORIZATION, &state.secret)
}

/// Whether a field `name` of `headers` holds the token, in any form [`token_ok`] takes.
fn carries(headers: &HeaderMap, name: HeaderName, secret: &str) -> bool {
    let mut fields = headers.get_all(name).into_iter();
    fields.any(|v| token_ok(v.to_str().ok(), secret))
}

/// Drops every `Authorization` field that holds the secret: ssoxy's. What is left is the command's
/// own credentials, sent beside the secret in `Proxy-Authorization`.
fn drop_secret(h: &mut HeaderMap, secret: &str) {
    let own: Vec<_> = h
        .get_all(header::AUTHORIZATION)
        .iter()
        .filter(|v| !holds_secret(v, secret))
        .cloned()
        .collect();
    h.remove(header::AUTHORIZATION);
    for v in own {
        h.append(header::AUTHORIZATION, v);
    }
}

/// ssoxy's `407` with `msg`: Java's, .NET's and Chromium's HTTP clients, and curl's
/// `--proxy-anyauth`, send a proxy's password only once challenged.
fn challenge(json: Json, msg: &str) -> Response<RespBody> {
    let status = StatusCode::PROXY_AUTHENTICATION_REQUIRED;
    let mut resp = answer(json, status, "bad_token", msg);
    let realm = HeaderValue::from_static("Basic realm=\"ssoxy\"");
    resp.headers_mut().insert(header::PROXY_AUTHENTICATE, realm);
    resp
}

/// The addresses ssoxy passes a request for `url` on to: `None` when any is local or private
/// ([`crate::serve::public_addrs`]), which a web page could reach through a name it rebinds, and
/// none at all when the name doesn't resolve.
async fn passable(url: &Url) -> Option<Vec<SocketAddr>> {
    #[cfg(test)]
    if tests::UNRESOLVED.get() && url.host_str() == Some("localhost") {
        return Some(vec![]);
    }
    #[cfg(test)]
    if tests::LOOPBACK.get()
        && let Some(url::Host::Ipv4(ip)) = url.host()
        && ip.is_loopback()
    {
        return Some(vec![(ip, url.port_or_known_default()?).into()]);
    }
    crate::serve::public_addrs(url).await
}

/// Sends a request [`passes_by`] on as it came, without the session and without ssoxy's token, and
/// its answer back as it came.
async fn pass_http<U>(state: &State<U>, req: Request<Incoming>, json: Json) -> Response<RespBody> {
    let (parts, body) = req.into_parts();
    let mut headers = parts.headers;
    strip_hop_by_hop(&mut headers);
    headers.remove(header::HOST);
    drop_secret(&mut headers, &state.secret);
    let failed = |status, code, why: &str| {
        let msg = format!("ssoxy: could not pass on to {}: {why}", parts.uri);
        answer(json, status, code, &msg)
    };
    let Ok(url) = Url::parse(&parts.uri.to_string()) else {
        return failed(StatusCode::BAD_REQUEST, "bad_url", "not a URL");
    };
    let Some(addrs) = passable(&url).await else {
        return failed(StatusCode::FORBIDDEN, "private_address", tunnel::PRIVATE);
    };
    // The name goes to the addresses just checked, so a rebinding can't send it elsewhere, and one
    // that didn't resolve goes nowhere rather than to a second, unchecked lookup. Through ssoxy's
    // own proxy, that proxy resolves it.
    let mut client = http_client().redirect(reqwest::redirect::Policy::none());
    if let Some(url::Host::Domain(name)) = url.host() {
        client = client.resolve_to_addrs(name, &addrs);
    }
    let client = match client.build() {
        Ok(c) => c,
        Err(e) => return failed(StatusCode::BAD_GATEWAY, "upstream_failed", &e.to_string()),
    };
    let method = parts.method.clone();
    let sent = client
        .request(parts.method.clone(), url)
        .headers(headers)
        .body(reqwest::Body::wrap(body))
        .send()
        .await;
    match sent {
        Ok(resp) => {
            let mut resp = crate::upstream::streamed(resp);
            strip_hop_by_hop(&mut resp.headers);
            // As in build_response: the body's framing sets the length.
            if method != Method::HEAD && resp.status != StatusCode::NOT_MODIFIED {
                resp.headers.remove(header::CONTENT_LENGTH);
            }
            let mut out = Response::new(resp.body);
            *out.status_mut() = resp.status;
            *out.headers_mut() = resp.headers;
            out
        }
        // With no address, a direct connection fails at once (hyper-util's `NotConnected`); any
        // other failure is the proxy's that ssoxy's own requests go through.
        Err(e) if e.is_connect() && addrs.is_empty() => {
            failed(StatusCode::BAD_GATEWAY, "connect_failed", &unresolved(e))
        }
        Err(e) => {
            let msg = format!("ssoxy: request failed: {:#}", anyhow::Error::from(e));
            answer(json, StatusCode::BAD_GATEWAY, "upstream_failed", &msg)
        }
    }
}

/// Why a request to a name with no address failed to connect. Sent directly, it fails at once
/// (hyper-util's `NotConnected`); any other failure is the proxy's that ssoxy's own requests use.
fn unresolved(e: reqwest::Error) -> String {
    let direct = std::iter::successors(Some(&e as &dyn std::error::Error), |e| e.source())
        .filter_map(|e| e.downcast_ref::<std::io::Error>())
        .any(|e| e.kind() == std::io::ErrorKind::NotConnected);
    if direct {
        return "its name doesn't resolve".to_owned();
    }
    format!(
        "its name doesn't resolve here, and the proxy ssoxy goes through failed: {:#}",
        anyhow::Error::from(e)
    )
}

/// The secret as `Bearer <secret>`, any other `<scheme> <secret>` (such as `Token`), or the
/// password of `Basic` with any user name, since tools differ in which one they can send.
fn token_ok(authorization: Option<&str>, secret: &str) -> bool {
    use base64::Engine;
    let Some((scheme, credentials)) = authorization.and_then(|v| v.trim().split_once(' ')) else {
        return false;
    };
    let credentials = credentials.trim();
    if scheme.eq_ignore_ascii_case("basic") {
        let Ok(decoded) = base64::engine::general_purpose::STANDARD.decode(credentials) else {
            return false;
        };
        return std::str::from_utf8(&decoded)
            .ok()
            .and_then(|s| s.split_once(':'))
            .is_some_and(|(_, password)| same(password, secret));
    }
    same(credentials, secret)
}

/// Constant-time comparison, so another local user cannot time their way to the secret.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// One request, from `peer`.
async fn handle<U: Upstream>(
    state: Arc<State<U>>,
    req: Request<Incoming>,
    peer: std::net::SocketAddr,
) -> Result<Response<RespBody>, BoxErr> {
    if let Some(page) = &state.page
        && let Some(resp) = page::answer(&state, page, &req, peer).await
    {
        return Ok(resp);
    }
    if let Some(resp) = tunnel::crl(&state, &req) {
        return Ok(resp);
    }
    let accept = Accept::of(req.headers().get(header::ACCEPT));
    // Named no type: no `Accept`, or `*/*` alone. A list that holds it, as a page load's does, names
    // some.
    let untyped = req.headers().get(header::ACCEPT).is_none_or(|v| v == "*/*");
    let vault = req
        .headers()
        .get("x-vault-request")
        .is_some_and(|v| v == "true");
    // ssoxy's own answers are JSON for every client that takes it, and always for `serve`, which
    // reads them to send the host to sign in, also for a GET that takes only an event stream.
    let json = match accept {
        _ if state.serve => Json::Yes,
        Accept::Other => Json::No,
        _ if vault => Json::WithErrors,
        _ => Json::Yes,
    };
    // A site may answer these with the request it got, the session's Cookie header and all.
    let method = req.method().as_str();
    if method.eq_ignore_ascii_case("TRACE") || method.eq_ignore_ascii_case("TRACK") {
        return Ok(answer(
            json,
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "ssoxy: TRACE and TRACK are refused: the answer would hold your session's cookies",
        ));
    }
    if req.method() == Method::CONNECT {
        return Ok(match tunnel::connect(state, req, json, peer) {
            tunnel::Connect::Answered(resp) => resp,
            tunnel::Connect::Elsewhere(req, authority) => tunnel::pass(req, authority, json).await,
        });
    }
    // With --allow-anonymous, a request at {url} with neither Authorization nor
    // Proxy-Authorization goes to the site without the session, through this client. Decided once,
    // in security_reject, so the token check and the session agree.
    let has = |name| req.headers().contains_key(name);
    let bare = !has(header::AUTHORIZATION) && !has(header::PROXY_AUTHORIZATION);
    // A request through a tunnel to the site carried the token in its CONNECT, and addresses the
    // site itself, so Location needs no rewriting.
    let tunneled = req.extensions().get::<tunnel::Tunneled>().is_some();
    if tunneled && tunnel::framed_elsewhere(&req) {
        return Ok(answer(
            json,
            StatusCode::FORBIDDEN,
            "framed",
            "ssoxy: the site doesn't load in another site's frame through ssoxy",
        ));
    }
    // A browser's request there keeps its own Origin and Referer; a command's gets the site's, as
    // at {url}.
    let browser = tunneled && req.headers().contains_key("sec-fetch-site");
    // One that another site sent there goes without it.
    let (base, anonymous) = if tunneled {
        let signed_in = tunnel::signed_in(&req, &state.target_origin);
        (state.target_origin.clone(), !signed_in)
    } else {
        if passes_by(&state, &req) {
            return Ok(pass_http(&state, req, json).await);
        }
        match security_reject(&state, &req, json, state.args.allow_anonymous && bare) {
            Ok(ok) => ok,
            Err(rej) => return Ok(*rej),
        }
    };
    // A request a page may have sent finds an expired session quietly: nothing opens, notifies or
    // asks. In the tunnel, any browser request but one the user made by opening the site; at
    // http://ssoxy.invalid, one with a browser's User-Agent (one that names a browser or engine),
    // which another site's page can't change there: Chromium ignores a page's, and Firefox sends
    // it only after a preflight with Origin, which security_reject refuses. The site's own pages,
    // as ssoxy serves them there to a Firefox-based browser that doesn't bypass ssoxy.invalid, can,
    // with a same-origin fetch, and their Referer is their own: such a request counts as a
    // command's. At {url}, a command's request, whatever its User-Agent.
    let quiet = if tunneled {
        tunnel::quiet(&req)
    } else {
        base != state.local_url && browser_agent(&req)
    };
    let anonymous = anonymous.then_some(&state.direct);
    // A WebSocket needs a tunnel through both hops, which ssoxy does not build. Say so, instead of
    // passing on the site's `101 Switching Protocols` to a client that then waits forever. Other
    // upgrades (such as curl's `h2c`) are dropped with the hop-by-hop headers, as a server may.
    let websocket = req
        .headers()
        .get_all(header::UPGRADE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.to_ascii_lowercase().contains("websocket"));
    if websocket {
        return Ok(answer(
            json,
            StatusCode::NOT_IMPLEMENTED,
            "websocket_unsupported",
            "ssoxy: WebSocket connections are not supported",
        ));
    }

    let (parts, body) = req.into_parts();
    let signs_in = parts
        .headers
        .get(HOST_SIGNS_IN)
        .filter(|_| state.args.bridge);
    let host_signs_in = state.serve || signs_in.is_some() || quiet;
    // The bridge's own request: from the last read, where a read costs the user something. A quiet
    // one reads only through quiet_refresh.
    let from_last_read = signs_in.is_some_and(|v| v == "watch")
        && state.upstream.reread_after() > crate::cookie::REREAD_AFTER;
    let path_q = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/")
        .to_string();
    let method = parts.method.clone();

    // Buffer the request body (small for MCP) so we can retry once. The cap applies while reading.
    let collected = match Limited::new(body, MAX_REQUEST_BODY).collect().await {
        Ok(c) => c.to_bytes(),
        Err(e) if e.is::<LengthLimitError>() => {
            return Ok(answer(
                json,
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                "ssoxy: request body too large",
            ));
        }
        Err(e) => {
            return Ok(answer(
                json,
                StatusCode::BAD_REQUEST,
                "bad_body",
                &format!("ssoxy: could not read the request body: {e}"),
            ));
        }
    };

    // One request template, built once and cloned per attempt. Headers are sanitized here; the
    // upstream backend adds whatever it needs (the cookie-replay backend adds the Cookie header).
    let mut request = UpstreamRequest {
        method: method.clone(),
        path_and_query: path_q,
        headers: build_upstream_headers(&state, &parts.headers, browser),
        body: collected,
    };
    // The command's own credentials go to the site: a 401 may be about them, not the session.
    let own_authorization = request.headers.contains_key(header::AUTHORIZATION);

    // An anonymous request goes to the site without the session, and its answer comes back as sent:
    // an expired session is not its business.
    if let Some(direct) = anonymous {
        let url = format!("{}{}", state.target_origin, request.path_and_query);
        let sent = direct
            .request(request.method, url)
            .headers(request.headers)
            .body(request.body)
            .send()
            .await;
        return Ok(match sent {
            Ok(resp) => build_response(&state, &base, &method, crate::upstream::streamed(resp)),
            Err(e) => answer(
                json,
                StatusCode::BAD_GATEWAY,
                "upstream_failed",
                &format!(
                    "ssoxy: upstream request failed: {:#}",
                    anyhow::Error::from(e)
                ),
            ),
        });
    }

    // What `limits` narrows the session to (ADR 0092), checked on the URL as it is sent. What
    // ssoxy sends on its own, a CSRF token's GET and Grafana's token rotation, is not the client's.
    // A URL that doesn't parse isn't sent either.
    let sent_as = format!("{}{}", state.target_origin, request.path_and_query);
    if let Ok(url) = Url::parse(&sent_as)
        && let Err(e) =
            state
                .args
                .limits
                .check_request(method.as_str(), &url, &request.headers, &request.body)
    {
        say(&state, "not-permitted", e.to_string());
        return Ok(answer(
            json,
            StatusCode::FORBIDDEN,
            Code::NotPermitted.as_str(),
            &format!("ssoxy: {e}"),
        ));
    }

    // A write carries the site's CSRF token once the site asked for one, unless the client sent
    // its own.
    let writes = !method.is_safe();
    if writes
        && let Some(t) = state.csrf.lock().unwrap().token.clone()
        && !request.headers.contains_key(&t.name)
    {
        request.headers.insert(t.name, t.value);
    }

    let (mut retried, mut rotated, mut tokened, mut held) = (false, false, false, false);
    let mut waited = false;
    loop {
        let sent = Instant::now();
        let mut resp = match state.upstream.send(request.clone()).await {
            Ok(r) => r,
            Err(e) => {
                return Ok(answer(
                    json,
                    StatusCode::BAD_GATEWAY,
                    "upstream_failed",
                    &format!("ssoxy: upstream request failed: {e:#}"),
                ));
            }
        };

        let get = |name| resp.headers.get(name).and_then(|h| h.to_str().ok());
        let path = request.path_and_query.split('?').next().unwrap_or_default();
        let untyped_mcp = state.args.mcp && untyped;
        // A login page served in place of the data an MCP server asked for without naming a type:
        // only its form tells, so look for one before passing the page on (ADR 0063). A download
        // is no such page.
        let sign_in_form = untyped_mcp
            && !browser
            && !quiet
            && resp.status.is_success()
            && get(header::CONTENT_TYPE).map(detect::media_type).as_deref() == Some("text/html")
            && detect::is_api_path(path)
            && !resp.headers.contains_key(header::CONTENT_DISPOSITION)
            && detect::has_sign_in_form(&peek(&mut resp.body).await, get(header::CONTENT_ENCODING));
        let verdict = match detect::judge(&Observed {
            status: resp.status.as_u16(),
            location: get(header::LOCATION),
            content_type: get(header::CONTENT_TYPE),
            client_accepts_json: accept == Accept::Json,
            untyped_mcp,
            sign_in_form,
            own_authorization,
            path,
            target: &state.target,
            // A JSON-RPC call of `mcp` and `serve` is no write a site handles and sends on to pay,
            // and their sign-in reads the `401` of every answer that looks like an expiry.
            write: writes && !state.args.bridge && !state.serve,
            login: state.args.login_url.as_ref(),
        }) {
            Verdict::Expired | Verdict::Unsure
                if tunneled
                    && resp.status.is_redirection()
                    && !tunnel::to_login(
                        get(header::LOCATION),
                        &state.target,
                        state.args.login_url.as_ref(),
                    ) =>
            {
                Verdict::Fine
            }
            verdict => verdict,
        };
        // A 403 answering a write may be the site's CSRF check: Jenkins refuses a missing crumb so
        // (with JSON when the client asks for JSON, as MCP clients do), and TeamCity a missing
        // X-TC-CSRF-Token. Get the token as the site's own pages do, and retry once with it unless
        // the write already carried it.
        if resp.status == StatusCode::FORBIDDEN
            && writes
            && !tokened
            && !state.csrf.lock().unwrap().none
        {
            tokened = true;
            let token = csrf::fetch(&state.upstream, &request).await;
            if let Some(t) = remember(&state, &request, token) {
                request.headers.insert(t.name, t.value);
                continue;
            }
        }
        if verdict == Verdict::Fine {
            if retried {
                // The session read again works: whoever was signing in is done, Continue or not.
                login::renewed();
            }
            // The login page to a client that asked for no type in particular ([`Accept::Any`]): it
            // may have followed a redirect to it, and would fail on the HTML with nothing to tell
            // why, or have fetched it on purpose. Not for a browser, which loads it for the person
            // signing in.
            if !browser
                && !quiet
                && accept == Accept::Any
                && method == Method::GET
                && detect::is_login_page(resp.status.as_u16(), get(header::CONTENT_TYPE), path)
            {
                let login_url = state.args.login_url.as_ref().unwrap_or(&state.target);
                let msg = format!(
                    "{} answered with its login page; if the command expected data, the session \
                     may have expired: log in at {login_url}, then retry",
                    state.target_origin
                );
                say(&state, "login-page", msg);
            }
            return Ok(build_response(&state, &base, &method, resp));
        }
        // A write the site may have handled (it went on to a payment page, it showed a
        // confirmation) is not sent again on a guess that a gateway sent the client to sign in:
        // that would run it twice. Pass the answer on, and say that it may be a sign-in.
        if verdict == Verdict::Unsure {
            if retried {
                login::renewed();
            }
            let login_url = state.args.login_url.as_ref().unwrap_or(&state.target);
            let msg = format!(
                "{} answered {} to a {method}, which may be a sign-in page, or the site handled \
                 the write: check before sending it again. If you are logged out, log in at \
                 {login_url}",
                state.target_origin,
                resp.status.as_u16()
            );
            say(&state, "write", msg);
            return Ok(build_response(&state, &base, &method, resp));
        }

        // Grafana's session is valid but its token is due for rotation: rotate it, as Grafana's web
        // page does, and retry once. A 401 to the session never reaches the command, so its body
        // can be read; it is a short JSON error, and a longer one or another type is not Grafana's.
        // A 401 to the command's own credentials does reach it, body and all, so it stays unread.
        if resp.status == StatusCode::UNAUTHORIZED
            && !rotated
            && !own_authorization
            && get(header::CONTENT_TYPE).map(detect::media_type).as_deref()
                == Some("application/json")
        {
            let mut body = Vec::new();
            while body.len() <= 64 * 1024
                && let Some(Ok(frame)) = resp.body.frame().await
            {
                body.extend(frame.into_data().unwrap_or_default());
            }
            let encoding = resp.headers.get(header::CONTENT_ENCODING);
            if detect::grafana_wants_rotation(&body, encoding.and_then(|v| v.to_str().ok())) {
                rotated = true;
                if rotate(&state, &request, sent).await {
                    continue;
                }
            }
        }

        // While ssoxy lets the site renew the session by itself, a read now would only repeat the
        // attempt's. Wait for it, once, and go again with what it read.
        if !host_signs_in && !waited && *state.renewing.borrow() {
            waited = true;
            drop(resp);
            if let Some(late) = renewal_wait(&state, json).await {
                return Ok(late);
            }
            (retried, tokened) = (true, new_session(&state, tokened));
            continue;
        }

        // The upstream backend re-reads its session once before we give up, but not for the
        // bridge's watch where a read costs the user something. The response waits, unread, and
        // streams through if it is passed on after all.
        let read = if retried || from_last_read {
            None
        } else if quiet {
            quiet_refresh(&state, sent).await
        } else {
            Some(state.upstream.refresh(sent).await)
        };
        let (failed, next_read) = match read {
            None => (None, None),
            Some(read) => match read {
                Refresh::Renewed => {
                    // The session read again may hand out a token, and may have outdated the one
                    // a write carries: ask again.
                    (retried, tokened) = (true, new_session(&state, tokened));
                    continue;
                }
                Refresh::LoggedOut => (None, None),
                Refresh::Stale(left) => (None, Some(left)),
                // The sign-in this process guides is under way: Chrome on Windows keeps its
                // cookies locked until the user quits it, as the dialog asks.
                Refresh::Failed(_) if login::guiding() => (None, None),
                // No `Retry-After`: the fix (a browser to start, a keychain to unlock) is the
                // user's, and a retry within seconds would only fail the same way.
                Refresh::Failed(why) => (Some(why), None),
                // The user said no to the screen just now: nothing to notify or open, and no
                // sign-in to ask for, which would ask again.
                Refresh::Declined(why) => {
                    return Ok(answer(
                        json,
                        StatusCode::SERVICE_UNAVAILABLE,
                        "screen_declined",
                        &format!("ssoxy: {why}"),
                    ));
                }
            },
        };
        let dir = state.args.state_dir.as_deref();
        let login_url = state
            .args
            .login_url
            .clone()
            .unwrap_or_else(|| state.target.clone());
        // Something other than the login stands in the way (the source printed it in full): say
        // so, and leave the login page shut. Once a minute across wrappers, like the notices below.
        let failed = failed.map(|why| {
            let msg = format!(
                "could not re-read the session for {}: {why}",
                state.target_origin
            );
            if !host_signs_in && login::claim(&state.target, dir, "failed") {
                notify::desktop("failed", &msg);
            }
            msg
        });
        if verdict == Verdict::Suspect {
            // A 403 that survives the refresh is the site refusing a permission, or a browser
            // that is logged out too: Jenkins and oauth2-proxy answer both with a 403 page. So is
            // a 401 to the command's own credentials, which may be what the site refuses. Pass it
            // on as sent and open nothing, but say where to log in. Not even a refresh that calls
            // the session logged out opens the login page: the methods that proxy through the
            // browser say that without reading anything.
            if failed.is_none() {
                let status = resp.status.as_u16();
                let msg = format!(
                    "{} answered {status}; if that is because you are logged out, log in at \
                     {login_url}, then retry",
                    state.target_origin
                );
                if !host_signs_in && login::claim(&state.target, dir, "forbidden") {
                    notify::tell(&format!("got a {status}"), &msg);
                } else {
                    eprintln!("ssoxy: {msg}");
                }
            }
            return Ok(build_response(&state, &base, &method, resp));
        }
        if let Some(msg) = failed {
            let ask = state.upstream.unreachable();
            return Ok(sign_in_answer(
                &state,
                json,
                StatusCode::UNAUTHORIZED,
                match ask {
                    Some(_) => EXTENSION_NOT_CONNECTED,
                    None => SESSION_UNREADABLE,
                },
                ask.as_deref(),
                // Not "expired": with the browser not running, ssoxy may never have read one.
                &format!("ssoxy {msg}"),
            ));
        }
        // Confirmed expired: answer 401 and keep running, so the next call re-reads cookies.
        let notice = |opened: bool| {
            format!(
                "session for {} expired: log in in your browser{}, then retry",
                state.target_origin,
                if opened {
                    " (ssoxy is opening the login page)"
                } else {
                    ""
                }
            )
        };
        if !host_signs_in && guide(&state, notice(!state.args.no_open)) {
            // The site may renew its own session now that it is open: wait for that, once. It is
            // bounded by the method's own time ([`login::SignIn::renews_within`]), unlike a
            // sign-in, and the session read meanwhile reseeded the jar. If it did not work, the
            // request goes on to the dialog as before.
            if !waited && *state.renewing.borrow() {
                waited = true;
                drop(resp);
                if let Some(late) = renewal_wait(&state, json).await {
                    return Ok(late);
                }
                (retried, tokened) = (true, new_session(&state, tokened));
                continue;
            }
            // Once, so a dialog closed without a session ends in the 401 below.
            if !held && hold(&state) {
                held = true;
                eprintln!(
                    "ssoxy: session for {} expired: sign in as ssoxy's dialog asks, and the \
                     command carries on",
                    state.target_origin
                );
                // The site's answer is not passed on: free its connection for the wait.
                drop(resp);
                let _ = state.signing.subscribe().wait_for(|open| !open).await;
                (retried, tokened) = (true, new_session(&state, tokened));
                continue;
            }
            // Another wrapper's attempt to let the site renew itself is no dialog yet.
            if login::renewing_elsewhere(&state.target, dir) {
                return Ok(renewing_answer(&state, json));
            }
            eprintln!(
                "ssoxy: session for {} expired: sign in as ssoxy's dialog asks, then retry",
                state.target_origin
            );
            return Ok(sign_in_answer(
                &state,
                json,
                StatusCode::UNAUTHORIZED,
                "session_expired",
                None,
                &format!(
                    "{EXPIRED_PREFIX}{} expired; sign in at {login_url} as ssoxy's dialog \
                     asks, then retry",
                    state.target_origin
                ),
            ));
        }
        // By a read older than the request, the answer says when the next read is, in whole
        // seconds, in words and in `Retry-After`: a login since then works from then on. The mcp
        // bridge waits for a short one.
        let after = next_read.map(|left| left.as_millis().div_ceil(1000) as u64);
        let retry_after = |mut resp: Response<RespBody>| {
            if let Some(s) = after {
                resp.headers_mut()
                    .insert(header::RETRY_AFTER, header::HeaderValue::from(s));
            }
            resp
        };
        if host_signs_in {
            let msg = match &state.page {
                Some(page) => format!(
                    "{EXPIRED_PREFIX}{} expired; sign in at {}",
                    state.target_origin,
                    page.url(&state.local_url)
                ),
                // An MCP host signs in through serve's or the bridge's own sign-in; a browser
                // request in the tunnel is a scraper's, whose user signs in to the site.
                None if state.serve || signs_in.is_some() => format!(
                    "{EXPIRED_PREFIX}{} expired; sign in again from your MCP host",
                    state.target_origin
                ),
                // A quiet request reads the session again only where a read shows nothing.
                None if state.upstream.reads_silently() => format!(
                    "{EXPIRED_PREFIX}{0} expired; sign in to {0} again, then retry",
                    state.target_origin
                ),
                // Running the command again reads the session where the method reads at start
                // (cookies); where only a request with the user in it reads (capture's
                // dialog, --read-on-request), a method that reads silently is the way.
                None => format!(
                    "{EXPIRED_PREFIX}{} expired, and a request that a page may have sent \
                     (with Sec-Fetch-Site, or a browser's User-Agent) doesn't make ssoxy read \
                     your browser with this method: sign in and run the command again, or use a \
                     method that reads silently (cookies with Firefox, or extension)",
                    state.target_origin
                ),
            };
            let resp = sign_in_answer(
                &state,
                json,
                StatusCode::UNAUTHORIZED,
                "session_expired",
                None,
                &msg,
            );
            return Ok(retry_after(resp));
        }
        let mut expired = format!(
            "{EXPIRED_PREFIX}{} expired; log in at {login_url} in your browser, then retry{}",
            state.target_origin,
            after.map(|s| format!(" in {s}s")).unwrap_or_default()
        );
        // Without a dialog, opening the site is the whole attempt: this wrapper opens it, gives it
        // the time to renew the session by itself, and says to log in as before if it did not.
        let how = state.upstream.sign_in();
        let (mut told, mut meanwhile) = (false, String::new());
        let opened = if !state.args.no_open && !how.renews_within.is_zero() {
            let mut start = login::Start::Elsewhere;
            state.renewing.send_if_modified(|on| {
                if *on {
                    return false;
                }
                start = login::start(&state.target, dir);
                *on = matches!(start, login::Start::Here(_));
                *on
            });
            match start {
                login::Start::Here(held) => {
                    let (site, runtime) = (Arc::clone(&state), tokio::runtime::Handle::current());
                    let (url, msg) = (login_url.clone(), notice(true));
                    // On a thread of its own, which goes on after a caller that is not a terminal
                    // stops waiting for it: it tells the user the outcome.
                    let task = tokio::task::spawn_blocking(move || {
                        let found = login::renew_alone(
                            held,
                            &site.target,
                            &url,
                            site.args.state_dir.as_deref(),
                            &how,
                            || site.upstream.open_login(&url),
                            || runtime.block_on(site.upstream.reread()),
                        );
                        site.renewing.send_replace(false);
                        if found != login::Renew::Back {
                            notify::tell("needs you to log in", &{
                                let why = unreadable(&found);
                                format!("{msg}{why}")
                            });
                        }
                        found
                    });
                    drop(resp);
                    let found = if state.args.terminal {
                        task.await.ok()
                    } else {
                        tokio::time::timeout(RENEWAL_HOLD, task)
                            .await
                            .ok()
                            .and_then(Result::ok)
                    };
                    match found {
                        None => return Ok(renewing_answer(&state, json)),
                        Some(login::Renew::Back) => {
                            (retried, tokened) = (true, new_session(&state, tokened));
                            continue;
                        }
                        Some(found) => {
                            (told, meanwhile) = (true, unreadable(&found));
                            true
                        }
                    }
                }
                // Another request of this process started it between the check above and here.
                login::Start::Elsewhere if !waited && *state.renewing.borrow() => {
                    waited = true;
                    drop(resp);
                    if let Some(late) = renewal_wait(&state, json).await {
                        return Ok(late);
                    }
                    (retried, tokened) = (true, new_session(&state, tokened));
                    continue;
                }
                login::Start::Elsewhere if login::renewing_elsewhere(&state.target, dir) => {
                    return Ok(renewing_answer(&state, json));
                }
                _ => false,
            }
        } else {
            login::open_once(&state.target, dir, state.args.no_open, || {
                // Opening a browser can block (xdg-open waits on some desktops), so it runs off
                // the async workers, and the client gets its answer meanwhile.
                let state = Arc::clone(&state);
                tokio::task::spawn_blocking(move || state.upstream.open_login(&login_url));
            })
        };
        expired.push_str(&meanwhile);
        // `opened` is also true where `no_open` (`limits`, `--no-open`) kept the page shut.
        let msg = notice(opened && !state.args.no_open);
        // Only the wrapper that won the login dedupe notifies, so one expiry is one
        // notification however many requests and wrappers hit it.
        if !told {
            if opened {
                notify::tell("needs you to log in", &msg);
            } else {
                eprintln!("ssoxy: {msg}");
            }
        }
        let resp = sign_in_answer(
            &state,
            json,
            StatusCode::UNAUTHORIZED,
            "session_expired",
            None,
            &expired,
        );
        return Ok(retry_after(resp));
    }
}

/// Reads the session for a quiet request, which a page may send in a loop: only where a read shows
/// nothing ([`Upstream::reads_silently`]), else `None`, and at most once every
/// [`QUIET_REREAD_AFTER`]. Concurrent ones wait for one read and share what it found. Within the
/// wait, the answer is the last read's failure, or `Stale` with the time left, for `Retry-After`.
async fn quiet_refresh<U: Upstream>(state: &State<U>, sent: Instant) -> Option<Refresh> {
    if !state.upstream.reads_silently() {
        return None;
    }
    let mut quiet = state.quiet_reads.lock().await;
    // A read that finished after this request went out answers it too.
    if let Some((at, found)) = &quiet.last
        && *at > sent
    {
        return Some(found.clone());
    }
    let now = Instant::now();
    if let Some(left) = quiet.next.and_then(|n| n.checked_duration_since(now))
        && !left.is_zero()
    {
        return Some(match &quiet.last {
            Some((_, failed @ Refresh::Failed(_))) => failed.clone(),
            _ => Refresh::Stale(left),
        });
    }
    // Before the read: one whose request is cancelled (hyper drops the handler when the client
    // hangs up) still counts.
    let (reads, next) = (state.upstream.reads(), quiet.next);
    quiet.next = Some(now + QUIET_REREAD_AFTER);
    let found = state.upstream.refresh(sent).await;
    // An outcome the upstream reused from its own last read spends nothing here.
    if state.upstream.reads() == reads {
        quiet.next = next;
        return Some(found);
    }
    quiet.last = Some((Instant::now(), found.clone()));
    Some(found)
}

/// Keeps the CSRF token a refused write fetched, and returns it when the write should be retried
/// with it: only when it did not carry it already, since the site then refused it for a reason the
/// token does not fix, such as a missing permission.
fn remember<U>(
    state: &State<U>,
    request: &UpstreamRequest,
    fetched: csrf::Fetched,
) -> Option<csrf::Token> {
    let mut known = state.csrf.lock().unwrap();
    let t = match fetched {
        csrf::Fetched::Token(t) => t,
        // A site that never handed out a token has none. One that did keeps it: its issuer may
        // answer so while the session is logged out.
        csrf::Fetched::NoIssuer => {
            known.none = known.token.is_none();
            return None;
        }
        // Nothing settled: the next refused write asks again.
        csrf::Fetched::Unknown => return None,
    };
    let retry = request.headers.get(&t.name) != Some(&t.value);
    if retry && known.token.is_none() && !state.args.quiet {
        eprintln!(
            "ssoxy: {} wants a CSRF token on writes; sending its {}, retrying",
            state.target_origin, t.name
        );
    }
    known.token = Some(t.clone());
    retry.then_some(t)
}

/// Rotates Grafana's session token with `POST <sub path>/api/user/auth-tokens/rotate`, as
/// Grafana's web page does. It goes through the upstream like any request, so the new cookie it
/// sets lands where the session lives: the cookie-replay jar, or the browser. Returns whether it
/// worked.
///
/// Single-flight: concurrent 401s rotate once, and a request that went out before the last
/// rotation finished takes its outcome instead of rotating again. The rotation runs in a task of
/// its own, so a client that hangs up mid-rotation does not lose the new token.
async fn rotate<U: Upstream>(
    state: &Arc<State<U>>,
    request: &UpstreamRequest,
    sent: Instant,
) -> bool {
    let mut headers = request.headers.clone();
    headers.remove(header::CONTENT_TYPE);
    headers.remove(header::CONTENT_ENCODING);
    let post = UpstreamRequest {
        method: Method::POST,
        path_and_query: detect::grafana_rotate_path(&request.path_and_query),
        headers,
        body: Bytes::new(),
    };
    let state = Arc::clone(state);
    let task = tokio::spawn(async move {
        let mut last = state.rotation.lock().await;
        if let Some((when, ok)) = *last
            && when > sent
        {
            return ok;
        }
        let ok = match state.upstream.send(post).await {
            Ok(resp) if resp.status.is_success() => {
                if !state.args.quiet {
                    eprintln!(
                        "ssoxy: rotated Grafana's session token for {}, retrying",
                        state.target_origin
                    );
                }
                true
            }
            Ok(resp) => {
                eprintln!(
                    "ssoxy: Grafana at {} refused to rotate the session token: {}",
                    state.target_origin, resp.status
                );
                false
            }
            Err(e) => {
                eprintln!("ssoxy: rotating Grafana's session token failed: {e:#}");
                false
            }
        };
        *last = Some((Instant::now(), ok));
        ok
    });
    task.await.unwrap_or(false)
}

/// Removes the hop-by-hop fields, which describe one connection and must not be forwarded (RFC 9110
/// section 7.6.1): `Connection` and every field it names, plus the ones that always are.
fn strip_hop_by_hop(h: &mut HeaderMap) {
    let named: Vec<HeaderName> = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for name in named {
        h.remove(name);
    }
    for name in [
        header::CONNECTION,
        header::TE,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
        header::PROXY_AUTHORIZATION,
        header::PROXY_AUTHENTICATE,
    ] {
        h.remove(name);
    }
    h.remove("keep-alive");
    h.remove("proxy-connection");
}

/// How long [`peek`] holds an answer back: a sign-in page arrives at once, and a page that trickles
/// in or stays open must reach the command.
const PEEK_WAIT: Duration = Duration::from_secs(2);

/// The start of `body`, up to [`detect::SIGN_IN_READ`] or what arrives within [`PEEK_WAIT`], read
/// ahead and put back, so that all of it still streams to the command, a break off included.
async fn peek(body: &mut RespBody) -> Vec<u8> {
    let mut rest = std::mem::take(body);
    let (mut frames, mut start, mut more) = (Vec::new(), Vec::new(), true);
    // Cut off between two frames: what was read is in `frames`, and the rest is still in `rest`.
    let _ = tokio::time::timeout(PEEK_WAIT, async {
        while more && start.len() < detect::SIGN_IN_READ {
            let frame = rest.frame().await;
            more = matches!(frame, Some(Ok(_)));
            if let Some(data) = frame.as_ref().and_then(|f| f.as_ref().ok()?.data_ref()) {
                start.extend_from_slice(data);
            }
            frames.extend(frame);
        }
    })
    .await;
    // A body that ended is not asked for more.
    let rest = stream::iter(more.then(|| BodyStream::new(rest))).flatten();
    *body = BodyExt::boxed(StreamBody::new(stream::iter(frames).chain(rest)));
    start
}

/// Headers forwarded upstream: inbound minus hop-by-hop, Host, Cookie and ssoxy's token, plus
/// Origin/Referer/XHR rewrites. A browser's request through a tunnel keeps its own Origin, Referer
/// and `Sec-Fetch-*`, which it sets for the site as it would without ssoxy. `request` keeps what
/// its caller gave with -H, and gets the rewrites for the rest.
fn build_upstream_headers<U>(state: &State<U>, inbound: &HeaderMap, browser: bool) -> HeaderMap {
    let mut h = inbound.clone();
    strip_hop_by_hop(&mut h);
    for k in [header::HOST, header::COOKIE, header::CONTENT_LENGTH] {
        h.remove(k);
    }
    // ssoxy's own, for the `mcp` bridge: never sent on to the site.
    h.remove(HOST_SIGNS_IN);
    drop_secret(&mut h, &state.secret);
    if browser {
        return h;
    }
    let written = state.args.headers_as_written;
    if !written {
        for k in [header::ORIGIN, header::REFERER] {
            h.remove(k);
        }
        h.remove("sec-fetch-site");
        h.remove("sec-fetch-mode");
        h.remove("sec-fetch-dest");
        h.remove("sec-fetch-user");
    }
    // The site's own pages send its origin. The `mcp` bridge is no page, and MCP servers must
    // refuse an Origin they do not expect, against DNS rebinding: mcp-grafana's default is none.
    if !state.args.bridge
        && let Ok(v) = HeaderValue::from_str(&state.target_origin)
    {
        h.entry(header::ORIGIN).or_insert(v);
    }
    if let Ok(v) = HeaderValue::from_str(&format!("{}/", state.target_origin)) {
        h.entry(header::REFERER).or_insert(v);
    }
    if !state.args.no_xhr_header && !(written && h.contains_key("x-requested-with")) {
        h.insert(
            "x-requested-with",
            HeaderValue::from_static("XMLHttpRequest"),
        );
    }
    h
}

/// Whether an `Authorization` value holds the secret in any form, not only one [`token_ok`] takes
/// (`Token token="<secret>"`, the user name of `Basic`), so that ssoxy never sends it to the site.
fn holds_secret(value: &HeaderValue, secret: &str) -> bool {
    use base64::Engine;
    let raw = String::from_utf8_lossy(value.as_bytes());
    raw.contains(secret)
        || raw.split([' ', '\t', ',', '"']).any(|word| {
            let decoded = base64::engine::general_purpose::STANDARD.decode(word);
            decoded.is_ok_and(|d| String::from_utf8_lossy(&d).contains(secret))
        })
}

/// `loc` rewritten to the proxy when it points at `target`, else `None`. Compares the parsed
/// origin, so `http://app.test:8080` is not taken for a target at `http://app.test:808`.
fn rewrite_location(loc: &str, target: &Url, local_url: &str) -> Option<String> {
    let parsed = if loc.starts_with("//") {
        target.join(loc) // scheme-relative
    } else {
        Url::parse(loc)
    };
    let u = parsed.ok().filter(|u| u.origin() == target.origin())?;
    Some(format!("{local_url}{}", &u[url::Position::BeforePath..]))
}

/// The upstream response for the child. Its body streams through, so a body the site cuts short
/// reaches the child cut short (an error), never as a complete one. Its headers lose `Set-Cookie`
/// (the child never sees the site's cookies; the upstream backend already captured them) and the
/// hop-by-hop fields, and a `Location` that points at the target is rewritten to `base`, the URL
/// the client addressed ssoxy by.
fn build_response<U>(
    state: &State<U>,
    base: &str,
    method: &Method,
    resp: UpstreamResponse,
) -> Response<RespBody> {
    let mut headers = resp.headers;
    strip_hop_by_hop(&mut headers);
    headers.remove(header::SET_COOKIE);
    // The outgoing body framing sets the length, except where there is no body to frame: a HEAD
    // answer and a 304 report the length of the body they stand for.
    if method != Method::HEAD && resp.status != StatusCode::NOT_MODIFIED {
        headers.remove(header::CONTENT_LENGTH);
    }
    if let Some(loc) = headers.get(header::LOCATION).and_then(|v| v.to_str().ok())
        && let Some(local) = rewrite_location(loc, &state.target, base)
        && let Ok(v) = HeaderValue::from_str(&local)
    {
        headers.insert(header::LOCATION, v);
    }
    let mut out = Response::new(resp.body);
    *out.status_mut() = resp.status;
    *out.headers_mut() = headers;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    thread_local! {
        /// Lets {proxy} pass on to a loopback address, where a test's own servers are. Per thread:
        /// a `#[tokio::test]` runs the proxy on its own.
        pub(super) static LOOPBACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Has `localhost` resolve to nothing, so a test sees whether the proxy looks it up again.
        pub(super) static UNRESOLVED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// A site that answers every request with `status`, `headers` and `body` (cut short with an
    /// error when `broken`), except Jenkins' and TeamCity's token issuers with `issuers` when set
    /// (cut short when `issuers_cut`), whose refresh returns `refresh`, and whose login page takes
    /// `login_takes` to open. `seen` counts what the proxy did with it.
    struct Fake {
        status: u16,
        headers: Vec<(&'static str, &'static str)>,
        body: &'static str,
        broken: bool,
        issuers: Option<(u16, &'static str)>,
        issuers_cut: bool,
        refresh: Refresh,
        login_takes: Duration,
        /// Whether reading the session shows nothing ([`Upstream::reads_silently`]).
        silent: bool,
        /// What [`Upstream::anonymous`] says.
        anonymous: Option<String>,
        seen: Arc<Seen>,
    }

    #[derive(Default)]
    struct Seen {
        sent: AtomicUsize,
        /// Each request the site got, as `METHOD path`.
        requests: std::sync::Mutex<Vec<String>>,
        refreshes: AtomicUsize,
        logins: AtomicUsize,
        /// The headers of the last request the site got.
        headers: std::sync::Mutex<HeaderMap>,
    }

    impl Fake {
        fn new(status: u16) -> Self {
            Self {
                status,
                headers: vec![],
                body: "",
                broken: false,
                issuers: None,
                issuers_cut: false,
                refresh: Refresh::LoggedOut,
                login_takes: Duration::ZERO,
                silent: false,
                anonymous: None,
                seen: Arc::default(),
            }
        }
    }

    impl Upstream for Fake {
        async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
            self.seen.sent.fetch_add(1, SeqCst);
            let request = format!("{} {}", req.method, req.path_and_query);
            self.seen.requests.lock().unwrap().push(request);
            *self.seen.headers.lock().unwrap() = req.headers;
            let issuer = ["/crumbIssuer/api/json", "/authenticationTest.html?csrf"]
                .iter()
                .any(|p| req.path_and_query.ends_with(p));
            let (status, body, cut) = match self.issuers {
                Some((status, body)) if issuer => (status, body, self.issuers_cut),
                _ => (self.status, self.body, self.broken),
            };
            let mut headers = HeaderMap::new();
            for (k, v) in &self.headers {
                headers.append(*k, HeaderValue::from_static(v));
            }
            let mut frames: Vec<Result<hyper::body::Frame<Bytes>, BoxErr>> =
                vec![Ok(hyper::body::Frame::data(Bytes::from(body)))];
            if cut {
                frames.push(Err("the site hung up".into()));
            }
            let body = http_body_util::StreamBody::new(futures_util::stream::iter(frames));
            Ok(UpstreamResponse {
                status: StatusCode::from_u16(status).unwrap(),
                headers,
                body: BodyExt::boxed(body),
            })
        }

        async fn refresh(&self, _: Instant) -> Refresh {
            self.seen.refreshes.fetch_add(1, SeqCst);
            self.refresh.clone()
        }

        fn open_login(&self, _: &Url) {
            std::thread::sleep(self.login_takes);
            self.seen.logins.fetch_add(1, SeqCst);
        }

        fn reads_silently(&self) -> bool {
            self.silent
        }

        fn reads(&self) -> u64 {
            self.seen.refreshes.load(SeqCst) as u64
        }

        fn anonymous(&self) -> Option<String> {
            self.anonymous.clone()
        }
    }

    /// A real proxy for `http://app.test` in front of `upstream`, with the secret `s3cret`.
    async fn serve(upstream: Fake) -> (Proxy, tempfile::TempDir) {
        serve_at("http://app.test", upstream).await
    }

    /// A real proxy for `target` in front of `upstream`, with the secret `s3cret`.
    async fn serve_at(target: &str, upstream: impl Upstream) -> (Proxy, tempfile::TempDir) {
        serve_with(target, upstream, &[]).await
    }

    /// [`serve_at`], with more `flags`.
    async fn serve_with(
        target: &str,
        upstream: impl Upstream,
        flags: &[&str],
    ) -> (Proxy, tempfile::TempDir) {
        serve_for(Front::Run, target, upstream, flags).await
    }

    /// What fronts the proxy: `run`, the `mcp` bridge or `serve`.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Front {
        Run,
        Bridge,
        Serve,
        Request,
    }

    /// [`serve_with`] for `front`.
    async fn serve_for(
        front: Front,
        target: &str,
        upstream: impl Upstream,
        flags: &[&str],
    ) -> (Proxy, tempfile::TempDir) {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: RunArgs,
        }
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().to_str().unwrap();
        let mut argv = vec!["t", target, "--env", "T={token}"];
        argv.extend_from_slice(flags);
        argv.extend(["--", "x"]);
        let mut cli = Cli::try_parse_from(argv).unwrap();
        cli.run.state_dir = Some(state.into());
        // Not from the environment: these tests count the pages opened, and none opens for real.
        cli.run.no_open = flags.contains(&"--no-open");
        cli.run.bridge = front == Front::Bridge;
        cli.run.headers_as_written = front == Front::Request;
        let proxy = match front {
            Front::Serve => start_for_serve(&cli.run, upstream, "s3cret".into()).await,
            _ => start(&cli.run, upstream, "s3cret".into()).await,
        }
        .unwrap();
        (proxy, dir)
    }

    fn client() -> reqwest::Client {
        http_client()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
    }

    /// `GET /data` with `Accept: application/json` through a proxy in front of `upstream`: the
    /// status and body the command gets, and what the proxy did with the site.
    async fn get_json(upstream: Fake) -> (u16, String, Arc<Seen>) {
        let seen = upstream.seen.clone();
        let (proxy, _dir) = serve(upstream).await;
        let resp = client()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        (status, resp.text().await.unwrap(), seen)
    }

    /// Waits for the login page to have been opened `n` times: it opens off the request's task.
    async fn logins_reach(seen: &Seen, n: usize) {
        for _ in 0..100 {
            if seen.logins.load(SeqCst) >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(seen.logins.load(SeqCst), n);
    }

    #[tokio::test]
    async fn only_a_logged_out_session_opens_the_login_page() {
        let mut locked = Fake::new(401);
        locked.refresh = Refresh::Failed("unlock the keychain".into());
        let (status, body, seen) = get_json(locked).await;
        assert_eq!(status, 401);
        assert!(body.contains("unlock the keychain"), "{body}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            seen.logins.load(SeqCst),
            0,
            "logging in would not fix a locked keychain"
        );
        let (status, body, seen) = get_json(Fake::new(401)).await;
        assert_eq!(status, 401);
        assert!(body.contains("log in"), "{body}");
        logins_reach(&seen, 1).await;
    }

    /// A site that answers 401 until the proxy reads the session again, then 200.
    #[derive(Default)]
    struct Relogged(std::sync::atomic::AtomicBool);

    impl Upstream for Relogged {
        async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
            let status = if self.0.load(SeqCst) { 200 } else { 401 };
            Fake::new(status).send(req).await
        }

        async fn refresh(&self, _: Instant) -> Refresh {
            self.0.store(true, SeqCst);
            Refresh::Renewed
        }
    }

    #[tokio::test]
    async fn a_request_that_works_on_a_session_read_again_closes_the_sign_in() {
        let (proxy, _dir) = serve_at("http://app.test", Relogged::default()).await;
        let resp = client()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert!(login::was_renewed());
    }

    #[tokio::test]
    async fn a_failed_read_while_this_process_guides_a_sign_in_is_that_sign_in() {
        crate::ask::tests::answering(&[]);
        login::set_guiding(true);
        let mut locked = Fake::new(401);
        locked.refresh = Refresh::Failed("quit Chrome first".into());
        let (proxy, dir) = serve(locked).await;
        let resp = client()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret")
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .unwrap();
        login::set_guiding(false);
        let body = resp.text().await.unwrap();
        assert!(body.contains("as ssoxy's dialog asks"), "{body}");
        let failed = std::fs::read_dir(dir.path()).unwrap().any(|f| {
            f.unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".failed")
        });
        assert!(!failed, "no failure notice over the dialog");
    }

    /// The `mcp` bridge answers a signed-out `initialize` itself, so its first request shows the
    /// dialog as for `run`: the host doesn't stop ssoxy, and the dialog with it.
    #[tokio::test]
    async fn an_mcp_bridge_is_guided_from_its_first_request() {
        crate::ask::tests::answering(&[]);
        let site = Fake::new(401);
        let mut args = {
            use clap::Parser;
            #[derive(Parser)]
            struct Cli {
                #[command(flatten)]
                run: RunArgs,
            }
            Cli::parse_from(["t", "http://app.test", "--env", "T={token}", "--", "x"]).run
        };
        let dir = tempfile::tempdir().unwrap();
        args.state_dir = Some(dir.path().to_owned());
        // Even in a terminal: the bridge's request never waits for the dialog.
        (args.bridge, args.terminal) = (true, true);
        let proxy = start(&args, site, "s3cret".into()).await.unwrap();
        let get = |path: &str| {
            client()
                .get(format!("http://127.0.0.1:{}{path}", proxy.port))
                .bearer_auth("s3cret")
                .header(header::ACCEPT, "application/json")
                .send()
        };
        let body = get("/data").await.unwrap().text().await.unwrap();
        assert!(body.contains("as ssoxy's dialog asks"), "{body}");
    }

    /// A site whose app session is stale behind a perimeter that still lets requests through: every
    /// path but its login page redirects to `login`, and the login page is HTML with 200.
    struct StaleApp {
        login: &'static str,
        seen: Arc<Seen>,
    }

    impl Upstream for StaleApp {
        async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
            self.seen
                .requests
                .lock()
                .unwrap()
                .push(format!("{} {}", req.method, req.path_and_query));
            let mut page = Fake::new(200);
            page.headers = vec![("content-type", "text/html; charset=UTF-8")];
            page.body = "<html>Sign in</html>";
            if !req.path_and_query.starts_with("/login") {
                page = Fake::new(302);
                page.headers = vec![("location", self.login)];
            }
            page.send(req).await
        }

        async fn refresh(&self, _: Instant) -> Refresh {
            self.seen.refreshes.fetch_add(1, SeqCst);
            Refresh::LoggedOut
        }

        fn open_login(&self, _: &Url) {
            self.seen.logins.fetch_add(1, SeqCst);
        }
    }

    /// `GET /api/x` with `accept` to a [`StaleApp`] redirecting to `login`, with the redirect
    /// followed or not: the answer's status and body, what the site saw, and what the proxy said
    /// on stderr.
    async fn get_stale(
        login: &'static str,
        accept: &str,
        follow: bool,
    ) -> (u16, String, Arc<Seen>, Vec<String>) {
        let seen = Arc::<Seen>::default();
        let site = StaleApp {
            login,
            seen: seen.clone(),
        };
        let (proxy, _dir) = serve_with("http://app.test", site, &["--no-open"]).await;
        let policy = if follow {
            reqwest::redirect::Policy::default()
        } else {
            reqwest::redirect::Policy::none()
        };
        let resp = http_client()
            .redirect(policy)
            .build()
            .unwrap()
            .get(format!("http://127.0.0.1:{}/api/x", proxy.port))
            .bearer_auth("s3cret")
            .header(header::ACCEPT, accept)
            .send()
            .await
            .unwrap();
        (
            resp.status().as_u16(),
            resp.text().await.unwrap(),
            seen,
            proxy.said(),
        )
    }

    #[tokio::test]
    async fn a_stale_app_session_that_redirects_to_its_login_page_is_an_expired_session() {
        // A JSON client follows the redirect by itself and takes the login page for the answer, so
        // the redirect is the answer to refuse.
        for login in [
            "/login?redirectTo=%2Fapi%2Fx",
            "http://app.test/login",
            "//app.test/login",
            "/users/sign_in",
        ] {
            let (status, body, seen, _) = get_stale(login, "application/json", false).await;
            assert_eq!(status, 401, "{login}: {body}");
            assert!(body.contains("expired"), "{login}: {body}");
            assert_eq!(
                seen.refreshes.load(SeqCst),
                1,
                "{login}: read the session again"
            );
            assert_eq!(
                seen.requests.lock().unwrap().len(),
                1,
                "{login}: not followed"
            );
        }
        // The same answer when the client follows it and the proxy sees the login page too.
        let (status, body, ..) = get_stale("/login", "application/json", true).await;
        assert_eq!(status, 401, "{body}");
    }

    #[tokio::test]
    async fn a_redirect_to_a_login_page_passes_to_a_client_that_did_not_ask_for_json() {
        // A browser's page load or a scraper is sent to the login page by the site itself.
        for accept in ["text/html", "*/*"] {
            let (status, _, seen, said) = get_stale("/login", accept, false).await;
            assert_eq!(status, 302, "{accept}");
            assert_eq!(seen.refreshes.load(SeqCst), 0, "{accept}");
            assert_eq!(seen.logins.load(SeqCst), 0, "{accept}");
            assert!(said.is_empty(), "{accept}: the 302 is the answer: {said:?}");
        }
    }

    #[tokio::test]
    async fn an_mcp_server_that_names_no_type_is_told_the_session_expired() {
        // mcp-grafana's Loki calls send no `Accept`, and its client follows the redirect itself.
        for (accept, expired) in [
            (None, true),
            (Some("*/*"), true),
            (Some("text/html"), false),
            // A list that holds `*/*`, as a page load's does, names types.
            (Some("text/html,application/xhtml+xml,*/*;q=0.8"), false),
        ] {
            let seen = Arc::<Seen>::default();
            let site = StaleApp {
                login: "/login",
                seen: seen.clone(),
            };
            let (proxy, _dir) = serve_with("http://app.test", site, &["--no-open", "--mcp"]).await;
            let mut req = http_client()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap()
                .get(format!("http://127.0.0.1:{}/api/x", proxy.port))
                .bearer_auth("s3cret");
            if let Some(accept) = accept {
                req = req.header(header::ACCEPT, accept);
            }
            let status = req.send().await.unwrap().status().as_u16();
            assert_eq!(status, if expired { 401 } else { 302 }, "{accept:?}");
            assert_eq!(seen.refreshes.load(SeqCst), usize::from(expired));
        }
    }

    #[tokio::test]
    async fn the_login_page_a_client_that_asked_for_no_type_follows_to_is_passed_on_and_noted() {
        // `*/*` is what curl, Node's `fetch` and Python's requests send, and Go's client sends none
        // (the same class). The client may have wanted the page, so it gets it untouched, with a
        // line on stderr for the case that it did not.
        let (status, body, seen, said) = get_stale("/login", "*/*", true).await;
        assert_eq!((status, body.as_str()), (200, "<html>Sign in</html>"));
        assert_eq!(
            *seen.requests.lock().unwrap(),
            ["GET /api/x", "GET /login"],
            "followed by the client, not retried"
        );
        assert_eq!(seen.refreshes.load(SeqCst), 0);
        assert_eq!(seen.logins.load(SeqCst), 0);
        assert_eq!(
            said,
            [
                "http://app.test answered with its login page; if the command expected data, the \
                 session may have expired: log in at http://app.test/, then retry"
            ]
        );
    }

    #[tokio::test]
    async fn a_login_page_the_client_asked_for_a_page_with_is_not_noted() {
        // `text/html` asks for pages. (A client that asked for JSON is an expiry, with its own
        // flow.)
        let (status, _, _, said) = get_stale("/login", "text/html", true).await;
        assert_eq!(status, 200);
        assert!(said.is_empty(), "{said:?}");
    }

    #[tokio::test]
    async fn only_a_get_of_a_login_page_served_as_html_is_noted_once_a_minute() {
        let mut page = Fake::new(200);
        page.headers = vec![("content-type", "text/html")];
        page.body = "<html>page</html>";
        let (proxy, _dir) = serve_with("http://app.test", page, &["--no-open"]).await;
        // A page that is not a login page, a login form that is posted, and a path that only
        // holds the word.
        for (method, path) in [
            (Method::GET, "/docs"),
            (Method::POST, "/login"),
            (Method::GET, "/loginfo"),
        ] {
            let (status, _) = call(&proxy, method.clone(), path).await;
            assert_eq!(status, 200, "{method} {path}");
            assert!(
                proxy.said().is_empty(),
                "{method} {path}: {:?}",
                proxy.said()
            );
        }
        let (status, _) = call(&proxy, Method::GET, "/login?next=%2Fdocs").await;
        assert_eq!(status, 200);
        assert_eq!(proxy.said().len(), 1);
        // The cooldown: the same page again within the minute says nothing.
        call(&proxy, Method::GET, "/login?next=%2Fdocs").await;
        assert_eq!(proxy.said().len(), 1, "{:?}", proxy.said());
    }

    #[tokio::test]
    async fn a_login_page_that_is_not_html_or_not_a_success_is_not_noted() {
        for (status, content_type) in [(200, "application/json"), (404, "text/html")] {
            let mut page = Fake::new(status);
            page.headers = vec![("content-type", content_type)];
            let (proxy, _dir) = serve_with("http://app.test", page, &["--no-open"]).await;
            assert_eq!(call(&proxy, Method::GET, "/login").await.0, status);
            assert!(proxy.said().is_empty(), "{status} {content_type}");
        }
    }

    #[tokio::test]
    async fn a_sign_in_form_served_to_an_mcp_server_s_api_call_is_an_expired_session() {
        // A real local site, which gzips the page, as Go's client takes it. `*/*` names no type.
        let (proxy, _dir, _site) = behind(session(), &["--mcp", "--no-open"]).await;
        let (status, body) = get(&proxy, "/form/api/items").await;
        assert_eq!(status, 401, "{body}");
        assert!(body.contains(r#""error":"session_expired""#), "{body}");
        // What is read ahead to look for the form still reaches the command, and all that follows.
        let (status, body) = call(&proxy, Method::GET, "/form/api/report").await;
        assert_eq!(status, 200);
        assert!(body == crate::testkit::big_report(), "{} bytes", body.len());
        // Without `--mcp` the command may show the page to a person, and gets it.
        let (proxy, _dir, _site) = behind(session(), &["--no-open"]).await;
        let (status, body) = call(&proxy, Method::GET, "/form/api/items").await;
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("j_security_check"), "{body}");
    }

    #[tokio::test]
    async fn an_mcp_server_s_html_is_passed_on_unless_it_asks_to_sign_in_at_an_api() {
        const FORM: &str = r#"<form><input name=p type=password></form>"#;
        const SAML: &str = r#"<form><input type="hidden" name="SAMLRequest" value="x"/></form>"#;
        // A single-page app's shell, which holds its dialogs in scripts.
        const SHELL: &str = r#"<div id=root></div><script>t='<input type="password">'</script>"#;
        const HTML: (&str, &str) = ("content-type", "text/html");
        const FILE: (&str, &str) = ("content-disposition", "attachment; filename=a.html");
        for (path, accept, headers, page, expired) in [
            ("/api/x", "*/*", &[HTML][..], FORM, true),
            ("/grafana/api/x", "*/*", &[HTML], SAML, true),
            // A page with a password field that is no API's, such as an account's settings.
            ("/account/password", "*/*", &[HTML], FORM, false),
            // A download, a page asked for as one, and an app's shell served for any path.
            ("/api/files/a.html", "*/*", &[HTML, FILE], FORM, false),
            ("/api/x", "text/html", &[HTML], FORM, false),
            ("/api/x", "text/html, */*", &[HTML], FORM, false),
            ("/api/nothing", "*/*", &[HTML], SHELL, false),
        ] {
            let mut site = Fake::new(200);
            (site.headers, site.body) = (headers.to_vec(), page);
            let seen = site.seen.clone();
            let flags = ["--mcp", "--no-open"];
            let (proxy, _dir) = serve_with("http://app.test", site, &flags).await;
            let (status, body) = call_accepting(&proxy, Method::GET, path, accept).await;
            if expired {
                assert_eq!(status, 401, "{path}: {body}");
            } else {
                assert_eq!((status, body.as_str()), (200, page), "{path} {accept}");
            }
            let reads = seen.refreshes.load(SeqCst);
            assert_eq!(reads, usize::from(expired), "{path} {accept}");
        }
        // A write the site may have handled is not sent again for it.
        let mut site = Fake::new(200);
        (site.headers, site.body) = (vec![HTML], FORM);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_with("http://app.test", site, &["--mcp", "--no-open"]).await;
        let (status, body) = call(&proxy, Method::POST, "/api/x").await;
        assert_eq!((status, body.as_str()), (200, FORM));
        assert_eq!(seen.sent.load(SeqCst), 1);
        assert_eq!(proxy.said().len(), 1);
        // A page that breaks off while it is read ahead still breaks off for the command.
        let mut cut = Fake::new(200);
        (cut.headers, cut.body, cut.broken) = (vec![HTML], "partial", true);
        let (proxy, _dir) = serve_with("http://app.test", cut, &["--mcp", "--no-open"]).await;
        let request = client()
            .get(format!("http://127.0.0.1:{}/api/x", proxy.port))
            .bearer_auth("s3cret");
        let got = async { request.send().await?.bytes().await }.await;
        assert!(got.is_err(), "a cut-short body read as complete: {got:?}");
    }

    #[tokio::test]
    async fn a_write_is_not_sent_again_for_a_login_page_named_as_a_page() {
        // A password change that ends at the sign-in page, or a site that sends the client on to
        // another's: it may have handled the write.
        for (location, accept, flags) in [
            ("/login.jsp", "application/json", &[][..]),
            ("/Account/Login.aspx", "*/*", &["--mcp"]),
            ("https://pay.test/login.do", "*/*", &["--mcp"]),
        ] {
            let mut site = Fake::new(302);
            site.headers = vec![("location", location)];
            site.refresh = Refresh::Renewed;
            let seen = site.seen.clone();
            let (proxy, _dir) = serve_with("http://app.test", site, flags).await;
            let status = send_write(&proxy, Method::POST, accept).await.status();
            assert_eq!(status, 302, "{location}");
            assert_eq!(seen.sent.load(SeqCst), 1, "{location}");
        }
    }

    #[tokio::test]
    async fn a_browser_through_proxy_gets_the_sign_in_form_and_a_command_does_not() {
        let mut site = Fake::new(200);
        site.headers = vec![("content-type", "text/html")];
        site.body = "<input type=password>";
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_with("http://app.test", site, &["--mcp", "--no-open"]).await;
        let get = || through(&proxy, "s3cret").get("http://ssoxy.invalid/api/x");
        // A browser the server drives, which names itself: the person may be signing in there.
        let browser = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36";
        let resp = get().header(header::USER_AGENT, browser).send();
        assert_eq!(resp.await.unwrap().status(), 200);
        assert_eq!(seen.refreshes.load(SeqCst), 0);
        assert_eq!(get().send().await.unwrap().status(), 401);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_a_page_load_gets_the_sign_in_form_and_a_command_does_not() {
        let mut site = Fake::new(200);
        site.headers = vec![("content-type", "text/html")];
        site.body = "<input type=password>";
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_with("https://app.test", site, &["--mcp", "--no-open"]).await;
        let get = || tunneled(&proxy).get("https://app.test/api/x");
        // The user opening it in a browser, which `quiet` doesn't cover: `Sec-Fetch-Site: none`.
        let resp = within(get().header("sec-fetch-site", "none").send()).await;
        assert_eq!(resp.unwrap().status(), 200);
        assert_eq!(seen.refreshes.load(SeqCst), 0);
        assert_eq!(within(get().send()).await.unwrap().status(), 401);
    }

    /// A site whose HTML answer sends its start and never ends.
    struct Open;

    impl Upstream for Open {
        async fn send(&self, _: UpstreamRequest) -> Result<UpstreamResponse> {
            let mut headers = HeaderMap::new();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));
            let first = Ok(hyper::body::Frame::data(Bytes::from_static(b"<p>1</p>")));
            let body = StreamBody::new(stream::iter([first]).chain(stream::pending()));
            Ok(UpstreamResponse {
                status: StatusCode::OK,
                headers,
                body: BodyExt::boxed(body),
            })
        }

        async fn refresh(&self, _: Instant) -> Refresh {
            Refresh::LoggedOut
        }

        fn open_login(&self, _: &Url) {}
    }

    #[tokio::test]
    async fn an_answer_that_stays_open_is_passed_on_after_a_short_look() {
        let (proxy, _dir) = serve_with("http://app.test", Open, &["--mcp", "--no-open"]).await;
        let request = client()
            .get(format!("http://127.0.0.1:{}/api/x", proxy.port))
            .bearer_auth("s3cret");
        let sent = tokio::time::timeout(Duration::from_secs(10), request.send()).await;
        let mut resp = sent.expect("held back").unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.chunk().await.unwrap().unwrap(), "<p>1</p>");
    }

    /// What the site sent for a write, as `(status, headers)`, which `judge` takes for an unsure
    /// expiry from a client that asked for JSON: the site may have handled the write.
    const WRITE_ANSWERS: [(u16, &[(&str, &str)]); 2] = [
        // On to a payment provider, a confirmation page.
        (302, &[("location", "https://pay.test/done")]),
        (200, &[("content-type", "text/html")]),
    ];

    /// `method /api/x` with `accept` and an empty JSON body to `proxy`, the redirect not followed.
    async fn send_write(proxy: &Proxy, method: Method, accept: &str) -> reqwest::Response {
        http_client()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
            .request(method, format!("http://127.0.0.1:{}/api/x", proxy.port))
            .bearer_auth("s3cret")
            .header(header::ACCEPT, accept)
            .body("{}")
            .send()
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_request_limits_refuse_never_reaches_the_site() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: RunArgs,
        }
        let dir = tempfile::tempdir().unwrap();
        let argv = ["t", "http://app.test", "--env", "T={token}", "--", "x"];
        let mut cli = Cli::try_parse_from(argv).unwrap();
        cli.run.state_dir = Some(dir.path().into());
        cli.run.no_open = true;
        let mut config = crate::settings::Config::default();
        let read_only = crate::limits::Limit {
            read_only: true,
            ..Default::default()
        };
        config.limits.insert("app.test".into(), read_only);
        cli.run.limits = crate::limits::Limits::of(&config);
        let upstream = Fake::new(200);
        let seen = upstream.seen.clone();
        let proxy = start(&cli.run, upstream, "s3cret".into()).await.unwrap();

        let got = send_write(&proxy, Method::GET, "application/json").await;
        assert_eq!(got.status(), 200);
        let refused = send_write(&proxy, Method::DELETE, "application/json").await;
        assert_eq!(refused.status(), 403);
        let refused: serde_json::Value =
            serde_json::from_slice(&refused.bytes().await.unwrap()).unwrap();
        assert_eq!(refused["error"], "not_permitted");
        let message = refused["message"].as_str().unwrap();
        assert!(
            message.starts_with(crate::limits::REFUSED_PREFIX),
            "{message}"
        );
        assert_eq!(*seen.requests.lock().unwrap(), ["GET /api/x"]);
    }

    #[tokio::test]
    async fn a_write_that_may_have_been_handled_is_not_sent_again_and_the_answer_is_the_site_s() {
        // A second send runs it twice: a payment redirect and a confirmation page say nothing
        // about the session. (Axios' Accept, which names JSON among others.)
        for (status, headers) in WRITE_ANSWERS {
            for method in [Method::POST, Method::PUT, Method::DELETE] {
                let mut site = Fake::new(status);
                site.headers = headers.to_vec();
                // What makes the proxy send a request again.
                site.refresh = Refresh::Renewed;
                let seen = site.seen.clone();
                let (proxy, _dir) = serve_with("http://app.test", site, &["--no-open"]).await;
                let accept = "application/json, text/plain, */*";
                let resp = send_write(&proxy, method.clone(), accept).await;
                let what = format!("{method} {status} {headers:?}");
                assert_eq!(seen.sent.load(SeqCst), 1, "{what}: sent once");
                assert_eq!(resp.status().as_u16(), status, "{what}");
                assert_eq!(seen.refreshes.load(SeqCst), 0, "{what}");
                assert_eq!(seen.logins.load(SeqCst), 0, "{what}");
                let said = proxy.said();
                assert_eq!(said.len(), 1, "{what}: {said:?}");
                assert!(
                    said[0].starts_with(&format!(
                        "http://app.test answered {status} to a {method}, which may be a sign-in \
                         page, or the site handled the write: check before sending it again."
                    )),
                    "{what}: {said:?}"
                );
            }
        }
    }

    /// A gateway that sends everything to `login` until the session is read again, then lets the
    /// site answer.
    struct Gateway {
        login: &'static str,
        renewed: std::sync::atomic::AtomicBool,
        /// The requests the site itself answered.
        handled: Arc<AtomicUsize>,
        seen: Arc<Seen>,
    }

    impl Upstream for Gateway {
        async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
            let line = format!("{} {}", req.method, req.path_and_query);
            self.seen.requests.lock().unwrap().push(line);
            let mut page = Fake::new(302);
            page.headers = vec![("location", self.login)];
            if self.renewed.load(SeqCst) {
                self.handled.fetch_add(1, SeqCst);
                page = Fake::new(200);
                page.headers = vec![("content-type", "application/json")];
                page.body = "{}";
            }
            page.send(req).await
        }

        async fn refresh(&self, _: Instant) -> Refresh {
            self.seen.refreshes.fetch_add(1, SeqCst);
            self.renewed.store(true, SeqCst);
            Refresh::Renewed
        }

        fn open_login(&self, _: &Url) {
            self.seen.logins.fetch_add(1, SeqCst);
        }
    }

    #[tokio::test]
    async fn a_write_a_gateway_sends_to_its_login_page_is_an_expired_session_and_handled_once() {
        // An auth layer in front of the site answers before the site handles the write, so the
        // session is read again and the write goes again with it: `ssoxy mcp` and `serve` send
        // every call as a POST that accepts JSON, and read this flow to start the sign-in.
        for (login, flags) in [
            (
                "https://team.sso.test/cdn-cgi/access/login/app?kid=1",
                &[][..],
            ),
            ("/login?next=%2Fapi%2Fx", &[][..]),
            (
                "https://idp.test/authorize?client=1",
                &["--login-url", "https://idp.test/authorize"][..],
            ),
        ] {
            for method in [Method::POST, Method::DELETE] {
                let seen = Arc::<Seen>::default();
                let handled = Arc::<AtomicUsize>::default();
                let site = Gateway {
                    login,
                    renewed: Default::default(),
                    handled: handled.clone(),
                    seen: seen.clone(),
                };
                let flags = [&["--no-open"][..], flags].concat();
                let (proxy, _dir) = serve_with("http://app.test", site, &flags).await;
                let resp = send_write(&proxy, method.clone(), MCP_ACCEPTS).await;
                let what = format!("{method} {login}");
                assert_eq!(resp.status(), 200, "{what}");
                assert_eq!(seen.refreshes.load(SeqCst), 1, "{what}");
                assert_eq!(handled.load(SeqCst), 1, "{what}: the site handled it once");
                assert_eq!(seen.requests.lock().unwrap().len(), 2, "{what}");
                assert!(proxy.said().is_empty(), "{what}: {:?}", proxy.said());
            }
        }
    }

    #[tokio::test]
    async fn a_write_a_gateway_sends_to_its_login_page_answers_401_for_the_bridge_to_read() {
        // The session cannot be read again: the answer `ssoxy mcp` and `serve` read to sign in.
        let mut site = Fake::new(302);
        site.headers = vec![("location", "https://team.sso.test/cdn-cgi/access/login/app")];
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_with("http://app.test", site, &["--no-open"]).await;
        let resp = send_write(&proxy, Method::POST, MCP_ACCEPTS).await;
        assert_eq!(resp.status(), 401);
        assert!(resp.text().await.unwrap().contains("session_expired"));
        assert_eq!(seen.refreshes.load(SeqCst), 1);
    }

    #[tokio::test]
    async fn only_run_is_unsure_of_a_write_redirected_to_an_identity_provider() {
        // `/authorize` names no login page, so `run` cannot tell it from a payment page. `mcp` and
        // `serve` send JSON-RPC calls, which a site does not answer so, and read the `401`.
        for front in [Front::Run, Front::Bridge, Front::Serve] {
            let mut site = Fake::new(302);
            site.headers = vec![("location", "https://idp.test/authorize?client=1")];
            let (proxy, _dir) = serve_for(front, "http://app.test", site, &["--no-open"]).await;
            let resp = send_write(&proxy, Method::POST, MCP_ACCEPTS).await;
            if front == Front::Run {
                assert_eq!(resp.status(), 302);
                assert_eq!(proxy.said().len(), 1);
            } else {
                assert_eq!(resp.status(), 401, "{front:?}");
                assert!(proxy.said().is_empty(), "{front:?}: {:?}", proxy.said());
                let body = resp.text().await.unwrap();
                assert!(body.contains("expired"), "{front:?}: {body}");
            }
        }
    }

    #[tokio::test]
    async fn a_write_the_site_refused_with_a_401_is_sent_again_with_the_session_read_again() {
        let mut site = Fake::new(401);
        site.refresh = Refresh::Renewed;
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_with("http://app.test", site, &["--no-open"]).await;
        let (status, _) = call_accepting(&proxy, Method::POST, "/api/x", "application/json").await;
        assert_eq!(status, 401);
        assert_eq!(seen.refreshes.load(SeqCst), 1);
        assert_eq!(seen.sent.load(SeqCst), 2, "refused, so sent again");
    }

    #[tokio::test]
    async fn a_write_the_site_refused_with_a_403_page_is_sent_again_with_the_session_read_again() {
        let mut site = Fake::new(403);
        site.headers = vec![("content-type", "text/html")];
        site.refresh = Refresh::Renewed;
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_with("http://app.test", site, &["--no-open"]).await;
        let resp = send_write(&proxy, Method::POST, "text/html").await;
        assert_eq!(resp.status(), 403);
        assert_eq!(seen.refreshes.load(SeqCst), 1);
        let writes = |r: &String| r.starts_with("POST ");
        assert_eq!(
            seen.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| writes(r))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn a_normal_redirect_passes_without_a_note() {
        // A JSON client's redirect to another path of the site is the site's own business.
        let (status, _, seen, said) = get_stale("/new", "application/json", false).await;
        assert_eq!(status, 302);
        assert_eq!(seen.refreshes.load(SeqCst), 0);
        assert_eq!(seen.logins.load(SeqCst), 0);
        assert!(said.is_empty(), "{said:?}");
    }

    /// A site the user signs in to while ssoxy guides them: 401 until `signed_in`. Its login page
    /// opens until the test says it has, so the sign-in this process guides stays under way.
    struct SignsIn {
        signed_in: Arc<std::sync::atomic::AtomicBool>,
        opened: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl Upstream for SignsIn {
        async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
            let status = if self.signed_in.load(SeqCst) {
                200
            } else {
                401
            };
            Fake::new(status).send(req).await
        }

        fn open_login(&self, _: &Url) {
            let _ = self.opened.lock().unwrap().recv();
        }
    }

    #[test]
    fn in_a_terminal_requests_wait_for_the_sign_in_and_go_again() {
        // Worker threads, as `run` has: requests that find the session expired together reach
        // the sign-in lock at once. Dialogs are on for each of them.
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .on_thread_start(|| crate::ask::tests::answering(&[]))
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let signed_in = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (opened, open) = std::sync::mpsc::channel();
            let site = SignsIn {
                signed_in: signed_in.clone(),
                opened: std::sync::Mutex::new(open),
            };
            let mut args = {
                use clap::Parser;
                #[derive(Parser)]
                struct Cli {
                    #[command(flatten)]
                    run: RunArgs,
                }
                Cli::parse_from(["t", "http://app.test", "--env", "T={token}", "--", "x"]).run
            };
            let dir = tempfile::tempdir().unwrap();
            args.state_dir = Some(dir.path().to_owned());
            (args.terminal, args.no_open) = (true, false);
            let proxy = start(&args, site, "s3cret".into()).await.unwrap();
            let requests: Vec<_> = (0..8)
                .map(|_| {
                    tokio::spawn(
                        client()
                            .get(format!("http://127.0.0.1:{}/data", proxy.port))
                            .bearer_auth("s3cret")
                            .send(),
                    )
                })
                .collect();
            tokio::time::sleep(Duration::from_millis(300)).await;
            let answered = requests.iter().filter(|r| r.is_finished()).count();
            assert_eq!(answered, 0, "answered while the user signs in");
            signed_in.store(true, SeqCst);
            opened.send(()).unwrap();
            for request in requests {
                assert_eq!(request.await.unwrap().unwrap().status(), 200);
            }
        });
    }

    /// A site that renews its own session once the browser opens it, which the Nth read of the
    /// session finds: 401 until then. Counts the pages opened and the reads.
    struct Renews {
        renews_at: usize,
        within: Duration,
        reads: Arc<std::sync::atomic::AtomicUsize>,
        opened: Arc<std::sync::atomic::AtomicUsize>,
        /// Ends the attempt, as a read that fails does, once a test has what it needs.
        stop: Arc<std::sync::atomic::AtomicBool>,
    }

    impl Renews {
        fn new(renews_at: usize) -> Self {
            Self {
                renews_at,
                within: Duration::from_secs(30),
                reads: Arc::default(),
                opened: Arc::default(),
                stop: Arc::default(),
            }
        }
    }

    impl Upstream for Renews {
        async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
            let renewed = self.reads.load(SeqCst) >= self.renews_at;
            Fake::new(if renewed { 200 } else { 401 }).send(req).await
        }

        fn open_login(&self, _: &Url) {
            self.opened.fetch_add(1, SeqCst);
        }

        fn sign_in(&self) -> login::SignIn {
            login::SignIn {
                renews_within: self.within,
                ..Default::default()
            }
        }

        async fn reread(&self) -> Refresh {
            if self.stop.load(SeqCst) {
                return Refresh::Declined("stopped".into());
            }
            if self.reads.fetch_add(1, SeqCst) + 1 >= self.renews_at {
                Refresh::Renewed
            } else {
                Refresh::LoggedOut
            }
        }
    }

    async fn get_data(proxy: &Proxy) -> reqwest::Response {
        client()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret")
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .unwrap()
    }

    /// A request to a site that renews its own session when the browser opens it: the request
    /// waits for that, the browser opens once, and the answer is the renewed session's.
    async fn renewed_without_a_word() {
        let site = Renews::new(2);
        let (reads, opened) = (site.reads.clone(), site.opened.clone());
        let (proxy, _dir) = serve_at("http://app.test", site).await;
        assert_eq!(get_data(&proxy).await.status(), 200);
        assert_eq!((reads.load(SeqCst), opened.load(SeqCst)), (2, 1));
    }

    #[tokio::test]
    async fn an_expired_session_the_site_renews_itself_goes_unnoticed() {
        renewed_without_a_word().await;
    }

    #[tokio::test]
    async fn so_it_does_with_a_dialog_ready_to_show() {
        // The dialog never shows: no answer is queued for it.
        crate::ask::tests::answering(&[]);
        renewed_without_a_word().await;
    }

    #[tokio::test]
    async fn a_site_that_does_not_renew_costs_the_wait_and_then_the_usual_answer() {
        let mut site = Renews::new(usize::MAX);
        site.within = Duration::from_millis(30);
        let (reads, opened) = (site.reads.clone(), site.opened.clone());
        let (proxy, _dir) = serve_at("http://app.test", site).await;
        let started = Instant::now();
        let resp = get_data(&proxy).await;
        assert_eq!(resp.status(), 401);
        assert!(
            resp.text()
                .await
                .unwrap()
                .contains("log in at http://app.test/")
        );
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!((1..=31).contains(&reads.load(SeqCst)));
        assert_eq!(opened.load(SeqCst), 1);
    }

    /// What the lab's checks and every client match in the answer of an expired session, which a
    /// request that stopped waiting for the site to renew it gets too.
    fn assert_still_the_expired_answer(body: &str) {
        assert!(body.contains(r#""error":"session_expired""#), "{body}");
        assert!(
            body.contains("the session for http://app.test expired; log in at http://app.test/"),
            "{body}"
        );
    }

    /// `GET /data` from every one of `n` clients at once.
    async fn get_all(proxy: &Proxy, n: usize) -> Vec<reqwest::Response> {
        let each: Vec<_> = (0..n).map(|_| get_data(proxy)).collect();
        futures_util::future::join_all(each).await
    }

    #[tokio::test]
    async fn requests_that_come_while_the_site_renews_wait_for_it_with_the_one_that_opened_it() {
        // No dialog: only the first opens the site and reads, and the others wait for it too.
        let site = Renews::new(3);
        let (reads, opened) = (site.reads.clone(), site.opened.clone());
        let (proxy, _dir) = serve_at("http://app.test", site).await;
        for resp in get_all(&proxy, 4).await {
            assert_eq!(resp.status(), 200);
        }
        assert_eq!(opened.load(SeqCst), 1);
        assert_eq!(reads.load(SeqCst), 3);
    }

    #[tokio::test]
    async fn a_site_that_needs_a_real_sign_in_is_opened_once_a_minute_not_once_a_wait() {
        let mut site = Renews::new(usize::MAX);
        site.within = Duration::from_millis(60);
        let (reads, opened) = (site.reads.clone(), site.opened.clone());
        let (proxy, _dir) = serve_at("http://app.test", site).await;
        for resp in get_all(&proxy, 3).await {
            assert_eq!(resp.status(), 401);
        }
        let (read, tabs) = (reads.load(SeqCst), opened.load(SeqCst));
        assert_eq!(tabs, 1, "one tab however many requests");
        assert!(read >= 1, "{read} reads: it waited");
        // The cooldown counts from the end of the wait: the next request is answered with no
        // wait (no read) and no tab.
        assert_eq!(get_data(&proxy).await.status(), 401);
        assert_eq!((reads.load(SeqCst), opened.load(SeqCst)), (read, tabs));
    }

    #[tokio::test]
    async fn a_failed_renewal_goes_on_to_the_dialog_s_answer_after_one_wait() {
        crate::ask::tests::answering(&[]);
        let mut site = Renews::new(usize::MAX);
        site.within = Duration::from_millis(60);
        let (reads, opened) = (site.reads.clone(), site.opened.clone());
        let (proxy, _dir) = serve_at("http://app.test", site).await;
        let resp = get_data(&proxy).await;
        assert_eq!(resp.status(), 401);
        let body = resp.text().await.unwrap();
        // Which 401 depends on whether the dialog, which cannot show here, has closed by the time
        // the request goes again (sign in as it asks, or log in as before); both say the session
        // expired, and the site was opened once, and read, before either.
        assert!(body.contains(r#""error":"session_expired""#), "{body}");
        assert!(
            body.contains("dialog asks") || body.contains("log in at http://app.test/"),
            "{body}"
        );
        assert_eq!(opened.load(SeqCst), 1);
        assert!(reads.load(SeqCst) >= 1, "it waited for the site");
    }

    #[tokio::test]
    async fn outside_a_terminal_a_request_waits_less_than_a_host_gives_a_call() {
        // The attempt has an hour, and ends when the test says: so the answer came while it ran.
        let mut site = Renews::new(usize::MAX);
        site.within = Duration::from_secs(3600);
        let stop = site.stop.clone();
        let (proxy, _dir) = serve_at("http://app.test", site).await;
        let resp = get_data(&proxy).await;
        assert_eq!(resp.status(), 401);
        let body = resp.text().await.unwrap();
        assert_still_the_expired_answer(&body);
        assert!(body.contains("retry in a moment"), "{body}");
        stop.store(true, SeqCst);
    }

    #[tokio::test]
    async fn another_wrapper_waiting_for_the_site_is_told_to_retry_not_to_sign_in() {
        let site = Renews::new(1);
        let (reads, opened) = (site.reads.clone(), site.opened.clone());
        let (proxy, dir) = serve_at("http://app.test", site).await;
        let target = Url::parse("http://app.test").unwrap();
        // The other wrapper holds the site's lock and says it is waiting.
        let login::Start::Here(_held) = login::start(&target, Some(dir.path())) else {
            panic!("nothing else holds the site");
        };
        let marker = login::path(&target, Some(dir.path()), "renewing").unwrap();
        std::fs::write(marker, "99999999999").unwrap();
        let resp = get_data(&proxy).await;
        assert_eq!(resp.status(), 401);
        let body = resp.text().await.unwrap();
        assert_still_the_expired_answer(&body);
        assert!(body.contains("retry in a moment"), "{body}");
        assert!(!body.contains("dialog asks"), "{body}");
        assert_eq!((reads.load(SeqCst), opened.load(SeqCst)), (0, 0));
    }

    #[tokio::test]
    async fn a_run_that_opens_no_page_waits_for_nothing() {
        let site = Renews::new(1);
        let (reads, opened) = (site.reads.clone(), site.opened.clone());
        let (proxy, _dir) = serve_with("http://app.test", site, &["--no-open"]).await;
        assert_eq!(get_data(&proxy).await.status(), 401);
        assert_eq!((reads.load(SeqCst), opened.load(SeqCst)), (0, 0));
    }

    #[tokio::test]
    async fn an_answer_by_an_older_read_says_when_the_next_one_is() {
        let stale = Refresh::Stale(Duration::from_millis(2100));
        for (refresh, after) in [(stale, Some("3")), (Refresh::LoggedOut, None)] {
            let mut site = Fake::new(401);
            site.refresh = refresh;
            let (proxy, _dir) = serve(site).await;
            let resp = client()
                .get(format!("http://127.0.0.1:{}/data", proxy.port))
                .bearer_auth("s3cret")
                .header(header::ACCEPT, "application/json")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 401);
            let retry_after = resp.headers().get(header::RETRY_AFTER);
            assert_eq!(retry_after.map(|v| v.to_str().unwrap()), after);
            let body = resp.text().await.unwrap();
            assert_eq!(body.contains("then retry in 3s"), after.is_some(), "{body}");
        }
    }

    #[tokio::test]
    async fn a_refused_permission_reaches_the_command_as_sent() {
        // A JSON 403 is the API's answer: no refresh, no login page.
        let mut denied = Fake::new(403);
        denied.headers = vec![("content-type", "application/json")];
        denied.body = r#"{"message":"Permission denied"}"#;
        let (status, body, seen) = get_json(denied).await;
        assert_eq!(
            (status, body.as_str()),
            (403, r#"{"message":"Permission denied"}"#)
        );
        assert_eq!(seen.refreshes.load(SeqCst), 0);

        // A 403 page may be a sign-in page: re-read the session and retry once, then pass on the
        // answer, and never open the login page for it.
        let mut page = Fake::new(403);
        page.headers = vec![("content-type", "text/html")];
        page.body = "<h1>Forbidden</h1>";
        page.refresh = Refresh::Renewed;
        let (status, body, seen) = get_json(page).await;
        assert_eq!((status, body.as_str()), (403, "<h1>Forbidden</h1>"));
        assert_eq!(seen.refreshes.load(SeqCst), 1);
        assert_eq!(seen.sent.load(SeqCst), 2, "retried once");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.logins.load(SeqCst), 0);

        // An error page is not a login page, even to a client that asked for JSON.
        for status in [404, 502] {
            let mut error = Fake::new(status);
            error.headers = vec![("content-type", "text/html")];
            error.body = "<h1>Oops</h1>";
            let (got, body, seen) = get_json(error).await;
            assert_eq!((got, body.as_str()), (status, "<h1>Oops</h1>"));
            assert_eq!(seen.refreshes.load(SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn a_401_to_the_command_s_own_credentials_opens_no_login_page() {
        // The site refuses the command's own token: re-read the session, then pass the site's 401
        // on as sent, JSON body included (Argo CD's and Grafana's are JSON).
        for (content_type, body) in [
            ("text/plain", "bad token"),
            (
                "application/json",
                r#"{"error":"invalid session","code":16}"#,
            ),
        ] {
            let mut refused = Fake::new(401);
            refused.headers = vec![("content-type", content_type)];
            refused.body = body;
            let seen = refused.seen.clone();
            let (proxy, _dir) = serve(refused).await;
            let resp = client()
                .get(format!("http://127.0.0.1:{}/data", proxy.port))
                .header(header::PROXY_AUTHORIZATION, "Bearer s3cret")
                .bearer_auth("expired-argocd-token")
                .header(header::ACCEPT, "application/json")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 401, "{content_type}");
            assert_eq!(resp.text().await.unwrap(), body, "{content_type}");
            assert_eq!(seen.refreshes.load(SeqCst), 1, "{content_type}");
            assert_eq!(seen.sent.load(SeqCst), 1, "{content_type}");
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(seen.logins.load(SeqCst), 0, "{content_type}");
        }
    }

    #[tokio::test]
    async fn a_403_a_fresh_session_does_not_fix_says_where_to_log_in() {
        // Jenkins and oauth2-proxy answer a logged-out browser with a 403 page too, so the user
        // hears about it, though the answer passes on as sent and no login page opens.
        for refresh in [Refresh::Renewed, Refresh::LoggedOut] {
            let mut page = Fake::new(403);
            page.headers = vec![("content-type", "text/html")];
            page.refresh = refresh.clone();
            let seen = page.seen.clone();
            let (proxy, dir) = serve(page).await;
            let resp = client()
                .get(format!("http://127.0.0.1:{}/job", proxy.port))
                .bearer_auth("s3cret")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 403, "{refresh:?}");
            let told = std::fs::read_dir(dir.path())
                .unwrap()
                .any(|e| e.unwrap().path().extension() == Some("forbidden".as_ref()));
            assert!(told, "no notice after {refresh:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(seen.logins.load(SeqCst), 0, "{refresh:?}");
        }
    }

    #[tokio::test]
    async fn api_clients_get_ssoxy_s_own_answers_as_json() {
        // mcp-grafana's go-openapi client reads a 401 body as JSON, and argocd-mcp calls
        // `response.json()` on every answer: a text body reached the model as a parse error. Vault's
        // Go client prints only an `errors` list, and without one the model read "Code: 401.
        // Errors:" and nothing more.
        for (accept, vault_request) in [
            ("application/json", None),
            ("*/*", None),
            ("text/html", None),
            ("*/*", Some("true")),
            ("*/*", Some("false")),
            ("text/html", Some("true")),
        ] {
            let vault = vault_request == Some("true");
            let (proxy, _dir) = serve(Fake::new(401)).await;
            let mut req = client()
                .get(format!("http://127.0.0.1:{}/api/search", proxy.port))
                .bearer_auth("s3cret")
                .header(header::ACCEPT, accept);
            if let Some(value) = vault_request {
                req = req.header("x-vault-request", value);
            }
            let resp = req.send().await.unwrap();
            assert_eq!(resp.status(), 401);
            let content_type = resp.headers()[header::CONTENT_TYPE].to_str().unwrap();
            let json = content_type == "application/json";
            let case = format!("{accept}, X-Vault-Request {vault_request:?}");
            assert_eq!(json, accept != "text/html", "{case}: {content_type}");
            let body = resp.text().await.unwrap();
            let msg = match json {
                true => {
                    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
                    assert_eq!(v["error"], "session_expired");
                    // Only for Vault: argocd-mcp would show the message twice, and
                    // go-containerregistry reads `errors` as a list of objects.
                    match vault {
                        true => assert_eq!(v["errors"], serde_json::json!([v["message"]])),
                        false => assert!(v.get("errors").is_none(), "{case}: {body}"),
                    }
                    v["message"].as_str().unwrap().to_owned()
                }
                false => body,
            };
            assert!(msg.contains("log in at http://app.test/"), "{msg}");
        }
    }

    #[tokio::test]
    async fn an_expired_session_says_when_the_browser_held_no_login() {
        let ask = async |upstream: Fake| {
            let (proxy, _dir) = serve(upstream).await;
            let resp = client()
                .get(format!("http://127.0.0.1:{}/api/search", proxy.port))
                .bearer_auth("s3cret")
                .header(header::ACCEPT, "application/json")
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 401);
            resp.text().await.unwrap()
        };
        let mut guest = Fake::new(401);
        guest.anonymous = Some("None of the 2 cookie(s) looks like a login".into());
        let body = ask(guest).await;
        assert!(body.contains(r#""error":"session_expired""#), "{body}");
        assert!(body.contains("log in at http://app.test/"), "{body}");
        assert!(
            body.contains("None of the 2 cookie(s) looks like a login"),
            "{body}"
        );
        let body = ask(Fake::new(401)).await;
        assert!(!body.contains("looks like a login"), "{body}");
    }

    #[test]
    fn accept_says_who_asks_for_json_and_who_takes_it() {
        // Go's HTTP client sends no Accept; Node's fetch, Python's requests and curl send `*/*`.
        for (header, want) in [
            (None, Accept::Any),
            (Some("*/*"), Accept::Any),
            (Some("Application/*;q=0.5"), Accept::Any),
            (Some("text/html, */*"), Accept::Any),
            (Some("application/json, text/event-stream"), Accept::Json),
            (Some("text/html, application/problem+JSON"), Accept::Json),
            (Some("text/html"), Accept::Other),
            (Some("text/event-stream"), Accept::Other),
            (Some("text/plain, text/*"), Accept::Other),
            (Some("json"), Accept::Other),
        ] {
            let got = Accept::of(header.map(HeaderValue::from_static).as_ref());
            assert_eq!(got, want, "{header:?}");
        }
    }

    #[tokio::test]
    async fn a_body_the_site_cuts_short_is_not_passed_on_whole() {
        // A same-host redirect goes through the expiry check, which used to buffer it and turn a
        // body that broke off into an empty one.
        let mut cut = Fake::new(302);
        cut.headers = vec![("location", "/elsewhere")];
        cut.body = "partial";
        cut.broken = true;
        let (proxy, _dir) = serve(cut).await;
        let request = client()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret");
        // The child sees the break, while reading the head or the body.
        let got = async { request.send().await?.bytes().await }.await;
        assert!(got.is_err(), "a cut-short body read as complete: {got:?}");
    }

    #[tokio::test]
    async fn the_login_page_opens_without_holding_up_the_answer() {
        // A single-threaded runtime, like a busy one: a blocking open would stall the answer.
        let mut slow = Fake::new(401);
        slow.login_takes = Duration::from_secs(3);
        let started = std::time::Instant::now();
        let (status, _, seen) = get_json(slow).await;
        assert_eq!(status, 401);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the answer waited for the browser: {:?}",
            started.elapsed()
        );
        assert_eq!(seen.refreshes.load(SeqCst), 1);
    }

    /// A browser whose session for the fake site is the cookie `name=value`, scoped to `path`.
    struct Browser {
        name: &'static str,
        value: &'static str,
        path: &'static str,
    }

    impl crate::cookie::CookieSource for Browser {
        fn load(&self, target: &Url) -> Result<crate::cookie::Found> {
            Ok(crate::cookie::Found {
                warnings: Vec::new(),
                profile: "test".into(),
                cookies: vec![crate::cookie::Cookie {
                    name: self.name.into(),
                    value: self.value.into(),
                    domain: target.host_str().unwrap().into(),
                    path: self.path.into(),
                    secure: false,
                    http_only: true,
                    expires: None,
                    partition_key: None,
                }],
            })
        }

        fn open_login(&self, _: &Url) {}
    }

    /// A proxy with `flags` that replays `browser`'s session to the fake site.
    async fn behind(
        browser: Browser,
        flags: &[&str],
    ) -> (Proxy, tempfile::TempDir, crate::testkit::FakeUpstream) {
        use crate::cookie::CookieSource;
        let site = crate::testkit::start();
        let target = Url::parse(&site.origin()).unwrap();
        let seed = browser.load(&target).unwrap().cookies;
        let upstream =
            crate::upstream::CookieReplayUpstream::new(target, seed, Arc::new(browser)).unwrap();
        let (proxy, dir) = serve_with(&site.origin(), upstream, flags).await;
        (proxy, dir, site)
    }

    /// A proxy that replays the browser's `grafana_session=<session>` to the fake site's Grafana,
    /// scoped to its sub path as Grafana scopes it.
    async fn grafana(
        session: &'static str,
    ) -> (Proxy, tempfile::TempDir, crate::testkit::FakeUpstream) {
        let browser = Browser {
            name: "grafana_session",
            value: session,
            path: "/grafana",
        };
        behind(browser, &[]).await
    }

    /// The status and body the command gets for `GET path` through `proxy`, asking for gzip as
    /// Go's HTTP client does.
    async fn get(proxy: &Proxy, path: &str) -> (u16, String) {
        let resp = client()
            .get(format!("http://127.0.0.1:{}{path}", proxy.port))
            .bearer_auth("s3cret")
            .header(header::ACCEPT_ENCODING, "gzip")
            .send()
            .await
            .unwrap();
        (resp.status().as_u16(), resp.text().await.unwrap())
    }

    /// A logged-in session for the whole fake site, `JSESSIONID=s1`, as Jenkins and TeamCity keep.
    fn session() -> Browser {
        Browser {
            name: "JSESSIONID",
            value: "s1",
            path: "/",
        }
    }

    /// The status and body the command gets for `method path` through `proxy`, with the token.
    async fn call(proxy: &Proxy, method: Method, path: &str) -> (u16, String) {
        call_accepting(proxy, method, path, "*/*").await
    }

    /// [`call`], with the command accepting `accept`.
    async fn call_accepting(
        proxy: &Proxy,
        method: Method,
        path: &str,
        accept: &str,
    ) -> (u16, String) {
        let resp = client()
            .request(method, format!("http://127.0.0.1:{}{path}", proxy.port))
            .bearer_auth("s3cret")
            .header(header::ACCEPT, accept)
            .send()
            .await
            .unwrap();
        (resp.status().as_u16(), resp.text().await.unwrap())
    }

    /// What an MCP client accepts, which gets Jenkins' refusals as JSON.
    const MCP_ACCEPTS: &str = "application/json, text/event-stream";

    #[tokio::test]
    async fn a_write_gets_the_csrf_token_the_site_asks_for_once_per_session() {
        // Jenkins and TeamCity, each under a sub path, so the token is found under a directory of
        // the request's path and not at the root.
        let jenkins = r#"{"csrf":{"jenkins-crumb":"c-s1"}}"#.to_owned();
        let token = crate::testkit::tc_token("s1");
        let teamcity = format!(r#"{{"csrf":{{"x-tc-csrf-token":"{token}"}}}}"#);
        for (path, accept, sent) in [
            ("/jenkins/job/x/build", "*/*", &jenkins),
            ("/jenkins/job/x/build", MCP_ACCEPTS, &jenkins),
            ("/tc/app/mcp", MCP_ACCEPTS, &teamcity),
        ] {
            let (proxy, _dir, site) = behind(session(), &[]).await;
            let write = || call_accepting(&proxy, Method::POST, path, accept);
            assert_eq!(write().await, (200, sent.into()), "{path} {accept}");
            assert_eq!(site.tokens.load(SeqCst), 1, "{path} {accept}");
            // Later writes carry it from the start, so the site never refuses them, and reads never
            // carry it.
            assert_eq!(write().await, (200, sent.into()));
            assert_eq!(site.tokens.load(SeqCst), 1, "{path} {accept}: asked again");
            let (_, echo) = call(&proxy, Method::GET, "/echo").await;
            assert!(echo.contains(r#""csrf":{}"#), "a read carried it: {echo}");
        }
    }

    #[tokio::test]
    async fn the_token_is_asked_for_uncompressed() {
        // The command takes gzip, which Jenkins would gzip its crumb for, and ssoxy reads the crumb
        // as it comes.
        let (proxy, _dir, _site) = behind(session(), &[]).await;
        let resp = client()
            .post(format!(
                "http://127.0.0.1:{}/jenkins/job/x/build",
                proxy.port
            ))
            .bearer_auth("s3cret")
            .header(header::ACCEPT_ENCODING, "gzip")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let body = resp.text().await.unwrap();
        assert_eq!(body, r#"{"csrf":{"jenkins-crumb":"c-s1"}}"#);
    }

    #[tokio::test]
    async fn a_new_session_gets_a_new_csrf_token() {
        let (proxy, _dir, site) = behind(session(), &[]).await;
        assert_eq!(
            call(&proxy, Method::POST, "/jenkins/job/x/build").await.0,
            200
        );
        // Jenkins forgets the session the crumb was made for, so the crumb sent along is refused.
        assert_eq!(call(&proxy, Method::GET, "/jenkins/relogin").await.0, 200);
        let (status, body) = call(&proxy, Method::POST, "/jenkins/job/x/build").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body, r#"{"csrf":{"jenkins-crumb":"c-renewed"}}"#);
        assert_eq!(site.tokens.load(SeqCst), 2);
    }

    #[tokio::test]
    async fn a_403_no_token_fixes_reaches_the_command_after_one_try() {
        let (proxy, _dir, site) = behind(session(), &[]).await;
        // A read is never a CSRF check.
        let (status, _) = call(&proxy, Method::GET, "/jenkins/job/denied/build").await;
        assert_eq!(status, 403);
        assert_eq!(site.tokens.load(SeqCst), 0);
        for (accept, refusal, tokens) in [
            ("*/*", "<h1>No valid crumb was included</h1>", 1),
            (
                MCP_ACCEPTS,
                r#"{"message":"No valid crumb was included"}"#,
                2,
            ),
        ] {
            let call = call_accepting(&proxy, Method::POST, "/jenkins/job/denied/build", accept);
            let (status, body) = tokio::time::timeout(Duration::from_secs(10), call)
                .await
                .expect("the write kept retrying");
            assert_eq!((status, body.as_str()), (403, refusal));
            assert_eq!(site.tokens.load(SeqCst), tokens, "{accept}");
        }
    }

    /// What `site` got for `writes` POSTs to `path` through a proxy, each refused.
    async fn refused_writes(site: Fake, path: &str, writes: usize) -> Vec<String> {
        let seen = site.seen.clone();
        let (proxy, _dir) = serve(site).await;
        for _ in 0..writes {
            assert_eq!(call(&proxy, Method::POST, path).await.0, 403);
        }
        seen.requests.lock().unwrap().clone()
    }

    const CRUMB: &str = r#"{"crumb":"c1","crumbRequestField":"Jenkins-Crumb"}"#;

    #[tokio::test]
    async fn refused_writes_ask_for_the_token_only_while_it_may_help() {
        let denied = |issuers| {
            let mut site = Fake::new(403);
            site.headers = vec![("content-type", "application/json")];
            site.body = r#"{"message":"Permission denied"}"#;
            site.issuers = Some(issuers);
            site
        };
        let cut = |issuers| Fake {
            issuers_cut: true,
            ..denied(issuers)
        };
        // A site whose issuers say there is none, with a 404 or a page, is asked once per session,
        // at both issuers under the origin's root and the path's first two directories. A crumb
        // padded past 4 KiB is a page too.
        let padded: &'static str = format!("{CRUMB}{}", " ".repeat(4096)).leak();
        for answer in [(404, ""), (200, "<h1>Dashboard</h1>"), (200, padded)] {
            let got = refused_writes(denied(answer), "/a/b/c", 3).await;
            let asked = got.iter().filter(|r| r.starts_with("GET ")).count();
            assert_eq!((got.len() - asked, asked), (3, 6), "{answer:.30?}: {got:?}");
        }
        // Issuers that could not say are asked again on the next refusal: an error status, a
        // redirect, or a crumb cut short.
        let (write, crumb) = ("POST /x", "GET /crumbIssuer/api/json");
        let asked = [write, crumb, "GET /authenticationTest.html?csrf"];
        for (answer, site) in [
            ("500", denied((500, ""))),
            ("302", denied((302, ""))),
            ("401", denied((401, ""))),
            ("403", denied((403, ""))),
            ("cut", cut((200, CRUMB))),
        ] {
            let got = refused_writes(site, "/x", 2).await;
            assert_eq!(got, [asked, asked].concat(), "{answer}");
        }
        // A write that already carried the site's crumb is not sent again with it.
        let got = refused_writes(denied((200, CRUMB)), "/x", 2).await;
        assert_eq!(got, [write, crumb, write, write, crumb]);
    }

    #[tokio::test]
    async fn a_session_read_again_is_asked_for_its_token_again() {
        // A 403 page to a write: ssoxy asks for a token, reads the session again, and retries.
        let (write, crumb, tc) = (
            "POST /x",
            "GET /crumbIssuer/api/json",
            "GET /authenticationTest.html?csrf",
        );
        let none = [write, crumb, tc, write];
        for (issuers, writes, sent) in [
            // A site with no issuer is asked once per write, since a session read again may have
            // one to hand out.
            ((404, ""), 2, [none, none].concat()),
            // Issuers that could not say may have refused the old session: they are asked again
            // with the new one.
            ((500, ""), 1, vec![write, crumb, tc, write, crumb, tc]),
            // The crumb fixes nothing: the write is tried with it, then asked for it again after
            // the read, since a new session outdates it.
            ((200, CRUMB), 1, vec![write, crumb, write, write, crumb]),
        ] {
            let mut page = Fake::new(403);
            page.headers = vec![("content-type", "text/html")];
            page.body = "<h1>No valid crumb was included</h1>";
            page.issuers = Some(issuers);
            page.refresh = Refresh::Renewed;
            let seen = page.seen.clone();
            assert_eq!(
                refused_writes(page, "/x", writes).await,
                sent,
                "{}",
                issuers.0
            );
            assert_eq!(seen.refreshes.load(SeqCst), writes);
        }
    }

    #[tokio::test]
    async fn only_run_s_command_gets_the_site_s_origin() {
        // `run`'s command gets the Origin and Referer the site's pages send. The `mcp` bridge's
        // requests get no Origin, which MCP servers check against DNS rebinding.
        use crate::cookie::CookieSource;
        let (run, _dir, site) = behind(session(), &[]).await;
        let target = Url::parse(&site.origin()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mcp = crate::bridge::McpArgs {
            url: Some(target.join("/mcp").unwrap()),
            login_url: None,
            notify: crate::notify::Notify::Never,
            ask: crate::ask::Ask::Never,
            seed_cookie: vec![],
            no_open: true,
            state_dir: Some(dir.path().into()),
        };
        let seed = session().load(&target).unwrap().cookies;
        let upstream =
            crate::upstream::CookieReplayUpstream::new(target, seed, Arc::new(session())).unwrap();
        let args = mcp.into_run().unwrap();
        let bridge = start(&args, upstream, "s3cret".into()).await.unwrap();
        for (proxy, origin) in [(&run, site.origin()), (&bridge, String::new())] {
            let (_, echo) = call(proxy, Method::GET, "/echo").await;
            let echo: serde_json::Value = serde_json::from_str(&echo).unwrap();
            assert_eq!(echo["origin"], origin);
            assert_eq!(echo["referer"], format!("{}/", site.origin()));
        }
    }

    #[tokio::test]
    async fn calls_without_the_token_are_refused_unless_allowed() {
        let (proxy, _dir, _site) = behind(session(), &[]).await;
        let resp = client()
            .get(format!("http://127.0.0.1:{}/echo", proxy.port))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403);
        assert!(resp.text().await.unwrap().contains("bad_token"));
    }

    /// `GET /data` with `headers` through a proxy in front of a site that answers 200: the status
    /// and body the command gets, and what the site got.
    async fn sent_with(headers: &[(&str, &str)]) -> (u16, String, Arc<Seen>) {
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve(site).await;
        let mut req = client().get(format!("http://127.0.0.1:{}/data", proxy.port));
        for (name, value) in headers {
            req = req.header(*name, *value); // appends, so a name can repeat
        }
        let resp = req.send().await.unwrap();
        let status = resp.status().as_u16();
        (status, resp.text().await.unwrap(), seen)
    }

    /// `Basic` with `ssoxy:s3cret`, as an HTTP client sends the credentials of `{proxy}`.
    const PROXY_BASIC: &str = "Basic c3NveHk6czNjcmV0";

    #[tokio::test]
    async fn the_token_in_proxy_authorization_leaves_authorization_to_the_command() {
        for token in ["Bearer s3cret", PROXY_BASIC] {
            let headers = [
                ("proxy-authorization", token),
                ("authorization", "Bearer own"),
            ];
            let (status, _, seen) = sent_with(&headers).await;
            assert_eq!(status, 200, "{token}");
            let sent = seen.headers.lock().unwrap().clone();
            assert_eq!(sent[header::AUTHORIZATION], "Bearer own", "{token}");
            assert!(!sent.contains_key(header::PROXY_AUTHORIZATION), "{token}");
        }
        // Any field of either header may carry the token, not only the first.
        for headers in [
            &[
                ("proxy-authorization", "Bearer nope"),
                ("proxy-authorization", "Bearer s3cret"),
            ][..],
            &[
                ("authorization", "Bearer own"),
                ("authorization", "Bearer s3cret"),
            ],
        ] {
            let (status, body, seen) = sent_with(headers).await;
            assert_eq!(status, 200, "{headers:?}: {body}");
            let sent = seen.headers.lock().unwrap().clone();
            let values: Vec<_> = sent.get_all(header::AUTHORIZATION).iter().collect();
            assert!(values.iter().all(|v| *v == "Bearer own"), "{values:?}");
        }
    }

    #[tokio::test]
    async fn the_token_never_reaches_the_site() {
        for headers in [
            &[("authorization", "Bearer s3cret")][..],
            &[
                ("authorization", "Bearer s3cret"),
                ("proxy-authorization", "Bearer s3cret"),
            ],
            &[
                ("proxy-authorization", "Bearer s3cret"),
                ("authorization", PROXY_BASIC),
            ],
            // Another proxy's credentials beside the token are dropped, as they always were.
            &[
                ("authorization", "Token s3cret"),
                ("proxy-authorization", "Basic eDp5"),
            ],
        ] {
            let (status, _, seen) = sent_with(headers).await;
            assert_eq!(status, 200, "{headers:?}");
            let sent = seen.headers.lock().unwrap().clone();
            assert!(
                !sent.contains_key(header::AUTHORIZATION),
                "{headers:?}: {sent:?}"
            );
            assert!(
                !sent.contains_key(header::PROXY_AUTHORIZATION),
                "{headers:?}"
            );
        }
        // Of two Authorization fields, the command's own goes on and the token does not.
        let both = [
            ("authorization", "Bearer s3cret"),
            ("authorization", "Bearer own"),
        ];
        let (status, _, seen) = sent_with(&both).await;
        assert_eq!(status, 200);
        let sent = seen.headers.lock().unwrap().clone();
        let values: Vec<_> = sent.get_all(header::AUTHORIZATION).iter().collect();
        assert_eq!(values, ["Bearer own"]);
        // Nor does the token in a form ssoxy doesn't take it in, beside the one it does.
        for odd in [
            "Basic czNjcmV0Og==", // s3cret:
            "Basic czNjcmV0Ong=", // s3cret:x
            "Token token=\"s3cret\"",
            "Bearer\ts3cret",
            "Bearer s3cret,",
        ] {
            let headers = [
                ("proxy-authorization", "Bearer s3cret"),
                ("authorization", odd),
            ];
            let (status, _, seen) = sent_with(&headers).await;
            assert_eq!(status, 200, "{odd}");
            let sent = seen.headers.lock().unwrap().clone();
            assert!(!sent.contains_key(header::AUTHORIZATION), "{odd}");
        }
    }

    #[tokio::test]
    async fn a_request_without_the_token_in_either_header_is_refused() {
        for headers in [
            &[][..],
            &[("authorization", "Bearer own")],
            &[
                ("proxy-authorization", "Bearer nope"),
                ("authorization", "Bearer own"),
            ],
            &[("proxy-authorization", "Bearer s3cre")],
            &[("proxy-authorization", "Basic c3NveHk6bm9wZQ==")],
        ] {
            let (status, body, seen) = sent_with(headers).await;
            assert_eq!(status, 403, "{headers:?}");
            assert!(body.contains("bad_token"), "{headers:?}: {body}");
            assert_eq!(seen.sent.load(SeqCst), 0, "{headers:?}");
        }
    }

    /// A client that sends every http:// request through `proxy` as its HTTP proxy, with `secret`
    /// as the password, as `HTTP_PROXY={proxy}` makes the command's do.
    fn through(proxy: &Proxy, secret: &str) -> reqwest::Client {
        let url = format!("http://ssoxy:{secret}@127.0.0.1:{}", proxy.port);
        http_client()
            .redirect(reqwest::redirect::Policy::none())
            .proxy(reqwest::Proxy::http(url).unwrap())
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn as_the_command_s_http_proxy_ssoxy_serves_only_the_site() {
        let mut site = Fake::new(302);
        site.headers = vec![("location", "https://app.test/next")];
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let resp = through(&proxy, "s3cret")
            .get("http://ssoxy.invalid/data?x=1")
            .bearer_auth("own")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 302);
        // A redirect within the site comes back to ssoxy.invalid, which goes through ssoxy.
        assert_eq!(
            resp.headers()[header::LOCATION],
            "http://ssoxy.invalid/next"
        );
        assert_eq!(seen.requests.lock().unwrap().as_slice(), ["GET /data?x=1"]);
        let sent = seen.headers.lock().unwrap().clone();
        assert_eq!(sent[header::AUTHORIZATION], "Bearer own");
        assert!(!sent.contains_key(header::PROXY_AUTHORIZATION));
        // Another port of ssoxy's name, or a wrong token, is refused before the site sees it, and
        // the refusal doesn't name the site.
        for (url, secret, error) in [
            ("http://app.test/data", "nope", "bad_host"),
            ("http://ssoxy.invalid:8080/data", "s3cret", "bad_host"),
            ("http://ssoxy.invalid/data", "nope", "bad_token"),
        ] {
            let resp = through(&proxy, secret).get(url).send().await.unwrap();
            assert_eq!(resp.status(), 403, "{url}");
            let body = resp.text().await.unwrap();
            assert!(body.contains(error), "{url}: {body}");
            assert!(!body.contains("app.test"), "{url}: {body}");
        }
        // A client that sends a proxy's password only once challenged, as Java's and .NET's do,
        // gets the challenge.
        let unchallenged = http_client()
            .proxy(reqwest::Proxy::http(format!("http://127.0.0.1:{}", proxy.port)).unwrap())
            .build()
            .unwrap();
        let resp = unchallenged
            .get("http://ssoxy.invalid/data")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 407);
        assert_eq!(
            resp.headers()[header::PROXY_AUTHENTICATE],
            "Basic realm=\"ssoxy\""
        );
        assert!(resp.text().await.unwrap().contains("bad_token"));
        assert_eq!(seen.sent.load(SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_the_site_gets_the_session_as_its_own_pages_ask() {
        let mut site = Fake::new(200);
        site.body = "hello";
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let ca = proxy.ca_pem.as_deref().expect("a CA for an https site");
        let client = http_client()
            .proxy(
                reqwest::Proxy::https(format!("http://ssoxy:s3cret@127.0.0.1:{}", proxy.port))
                    .unwrap(),
            )
            .add_root_certificate(reqwest::Certificate::from_pem(ca.as_bytes()).unwrap())
            .build()
            .unwrap();
        let resp = client
            .get("https://app.test/data?x=1")
            .header(header::ORIGIN, "https://app.test")
            .header("sec-fetch-site", "same-origin")
            .header(header::COOKIE, "the=command's");
        let resp = within(resp.send()).await.unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(within(resp.text()).await.unwrap(), "hello");
        assert_eq!(seen.requests.lock().unwrap().as_slice(), ["GET /data?x=1"]);
        // The page's own headers go as sent, without the ones ssoxy adds for a command; the
        // command's cookies never do.
        let sent = seen.headers.lock().unwrap().clone();
        assert_eq!(sent[header::ORIGIN], "https://app.test");
        assert_eq!(sent["sec-fetch-site"], "same-origin");
        assert!(!sent.contains_key("x-requested-with"));
        assert!(!sent.contains_key(header::COOKIE));
        assert!(!sent.contains_key(header::PROXY_AUTHORIZATION));
    }

    /// The site's certificate in the tunnel names the CA's CRL on ssoxy's own address, which any
    /// program there may read without the token, as Windows' TLS does, and nothing else may.
    #[tokio::test]
    async fn the_tunnel_s_certificate_names_a_crl_ssoxy_serves() {
        let (proxy, _dir) = serve_at("https://app.test", Fake::new(200)).await;
        let ca = proxy.ca_pem.as_deref().unwrap();
        let mut roots = rustls::RootCertStore::empty();
        let ca: rustls::pki_types::CertificateDer =
            rustls::pki_types::pem::PemObject::from_pem_slice(ca.as_bytes()).unwrap();
        roots.add(ca).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let (conn, head) = connect(&proxy, "app.test:443", PROXY_AUTH).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let name = rustls::pki_types::ServerName::try_from("app.test").unwrap();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(tls));
        let tls = within(tls.connect(name, conn)).await.unwrap();
        let leaf = tls.get_ref().1.peer_certificates().unwrap()[0].to_vec();
        let base = format!("http://127.0.0.1:{}/.ssoxy/crl/", proxy.port);
        let at = leaf.windows(base.len()).position(|w| w == base.as_bytes());
        let rest = &leaf[at.expect("no CRL in the site's certificate")..];
        let end = rest.windows(4).position(|w| w == b".crl").unwrap() + 4;
        let url = std::str::from_utf8(&rest[..end]).unwrap();
        let resp = within(client().get(url).send()).await.unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers()[header::CONTENT_TYPE], "application/pkix-crl");
        let crl = resp.bytes().await.unwrap();
        // An X.509 CRL, DER: a SEQUENCE.
        assert_eq!(crl[0], 0x30, "{crl:?}");
        // Another name there, or the CRL's path under another host, gets no CRL.
        let other = format!("{base}{}.crl", "0".repeat(64));
        let resp = within(client().get(&other).send()).await.unwrap();
        assert_ne!(resp.status(), 200);
        let rebound = client().get(url).header(header::HOST, "evil.test").send();
        assert_eq!(within(rebound).await.unwrap().status(), 403);
    }

    /// Sends `CONNECT authority` with `auth` on a new connection to `proxy`, and returns the
    /// connection and the answer's head.
    async fn connect(
        proxy: &Proxy,
        authority: &str,
        auth: &str,
    ) -> (tokio::net::TcpStream, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut conn = tokio::net::TcpStream::connect(("127.0.0.1", proxy.port))
            .await
            .unwrap();
        let req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n{auth}\r\n");
        conn.write_all(req.as_bytes()).await.unwrap();
        let mut head = vec![0; 1024];
        let read = conn.read(&mut head);
        let n = tokio::time::timeout(Duration::from_secs(10), read)
            .await
            .expect("no answer")
            .unwrap();
        (conn, String::from_utf8_lossy(&head[..n]).into_owned())
    }

    /// `f`, or a failed test after 10 s instead of a hang.
    async fn within<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), f)
            .await
            .expect("timed out")
    }

    const PROXY_AUTH: &str = "Proxy-Authorization: Basic c3NveHk6czNjcmV0\r\n"; // ssoxy:s3cret

    #[tokio::test]
    async fn a_tunnel_elsewhere_passes_through_and_one_without_the_token_is_refused() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        LOOPBACK.set(true);
        let (proxy, _dir) = serve_at("https://app.test", Fake::new(200)).await;
        let other = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let authority = format!("127.0.0.1:{}", other.local_addr().unwrap().port());

        let (_, head) = connect(&proxy, &authority, "").await;
        assert!(head.starts_with("HTTP/1.1 407"), "{head}");
        assert!(head.contains("Basic realm=\"ssoxy\""), "{head}");

        let (mut conn, head) = connect(&proxy, &authority, PROXY_AUTH).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        let (mut there, _) = within(other.accept()).await.unwrap();
        within(conn.write_all(b"ping")).await.unwrap();
        let mut got = [0; 4];
        within(there.read_exact(&mut got)).await.unwrap();
        assert_eq!(&got, b"ping");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_the_site_s_host_and_port_are_answered_by_ssoxy() {
        let (proxy, _dir) = serve_at("https://app.test", Fake::new(200)).await;
        // The site's host in any case is ssoxy's to answer, at once.
        let (_, head) = connect(&proxy, "APP.TEST:443", PROXY_AUTH).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        // Another port is another server: ssoxy connects first, and says why it can't.
        for (authority, why) in [("app.test:8443", "app.test:8443"), ("127.0.0.1", "no port")] {
            let (_, head) = connect(&proxy, authority, PROXY_AUTH).await;
            assert!(head.starts_with("HTTP/1.1 502"), "{authority}: {head}");
            assert!(
                head.contains("connect_failed") && head.contains(why),
                "{head}"
            );
        }
        // Nothing listens there: refused before the 200.
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let authority = closed.local_addr().unwrap().to_string();
        drop(closed);
        let (_, head) = connect(&proxy, &authority, PROXY_AUTH).await;
        assert!(head.starts_with("HTTP/1.1 502"), "{head}");
    }

    /// A client for https:// through `proxy`'s tunnel, trusting its CA, that follows no redirect.
    /// Its tests run on `multi_thread`: on Windows its verifier fetches the CRL from the proxy, which a
    /// single thread can't answer while the client blocks on it.
    fn tunneled(proxy: &Proxy) -> reqwest::Client {
        let ca = proxy.ca_pem.as_deref().expect("a CA for an https site");
        http_client()
            .redirect(reqwest::redirect::Policy::none())
            .proxy(
                reqwest::Proxy::https(format!("http://ssoxy:s3cret@127.0.0.1:{}", proxy.port))
                    .unwrap(),
            )
            .add_root_certificate(reqwest::Certificate::from_pem(ca.as_bytes()).unwrap())
            .build()
            .unwrap()
    }

    /// A site that answers TRACE or TRACK echoes the request, the session's `Cookie` header
    /// with it, so neither goes on, by any way into the proxy.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_method_that_echoes_the_request_never_reaches_the_site() {
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        for method in ["TRACE", "TRACK", "trace"] {
            let method = Method::from_bytes(method.as_bytes()).unwrap();
            let url = format!("http://127.0.0.1:{}/data", proxy.port);
            for request in [
                client().request(method.clone(), url).bearer_auth("s3cret"),
                through(&proxy, "s3cret").request(method.clone(), "http://ssoxy.invalid/data"),
                tunneled(&proxy).request(method.clone(), "https://app.test/data"),
            ] {
                let resp = within(request.send()).await.unwrap();
                assert_eq!(resp.status(), 405, "{method}");
            }
        }
        assert_eq!(seen.sent.load(SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_another_site_s_page_gets_no_session() {
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let client = tunneled(&proxy);
        let evil = "https://evil.example";
        // (method, Origin, Sec-Fetch-Site, -Mode, -Dest, whether the session goes)
        let cases = [
            (
                "POST",
                Some(evil),
                Some("cross-site"),
                "cors",
                "empty",
                false,
            ),
            (
                "GET",
                Some(evil),
                Some("cross-site"),
                "cors",
                "empty",
                false,
            ),
            ("GET", None, Some("cross-site"), "no-cors", "image", false),
            ("GET", None, Some("cross-site"), "no-cors", "script", false),
            (
                "POST",
                Some(evil),
                Some("cross-site"),
                "navigate",
                "document",
                false,
            ),
            (
                "GET",
                None,
                Some("cross-site"),
                "navigate",
                "document",
                false,
            ),
            (
                "POST",
                Some("https://www.app.test"),
                Some("same-site"),
                "cors",
                "empty",
                false,
            ),
            (
                "GET",
                Some("https://www.app.test"),
                Some("same-site"),
                "cors",
                "empty",
                true,
            ),
            (
                "POST",
                Some("https://app.test"),
                Some("same-origin"),
                "cors",
                "empty",
                true,
            ),
            ("GET", None, Some("none"), "navigate", "document", true),
            ("POST", Some(evil), None, "", "", false),
            ("POST", Some("https://app.test"), None, "", "", true),
            ("POST", None, None, "", "", true),
        ];
        for (method, origin, site, mode, dest, session) in cases {
            let before = seen.sent.load(SeqCst);
            let mut req = client.request(method.parse().unwrap(), "https://app.test/data");
            if let Some(origin) = origin {
                req = req.header(header::ORIGIN, origin);
            }
            if let Some(site) = site {
                req = req
                    .header("sec-fetch-site", site)
                    .header("sec-fetch-mode", mode)
                    .header("sec-fetch-dest", dest);
            }
            let resp = within(req.send()).await.unwrap();
            let case = format!("{method} {origin:?} {site:?} {mode} {dest}");
            assert_eq!(seen.sent.load(SeqCst) - before, session as usize, "{case}");
            // The one without the session went to app.test itself, which doesn't resolve.
            let status = if session { 200 } else { 502 };
            assert_eq!(resp.status(), status, "{case}");
        }
    }

    /// A server that answers one request with `there`, and hands back what it got.
    async fn elsewhere() -> (u16, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let got = tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut head = vec![0; 4096];
            let n = conn.read(&mut head).await.unwrap();
            let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 5\r\nconnection: close\r\n\r\nthere";
            conn.write_all(answer).await.unwrap();
            String::from_utf8_lossy(&head[..n]).to_ascii_lowercase()
        });
        (port, got)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_command_through_the_tunnel_gets_the_site_s_origin_as_at_url() {
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let resp = tunneled(&proxy)
            .post("https://app.test/data")
            .header(header::REFERER, "https://elsewhere.test/")
            .send();
        assert_eq!(within(resp).await.unwrap().status(), 200);
        let sent = seen.headers.lock().unwrap().clone();
        assert_eq!(sent[header::ORIGIN], "https://app.test");
        assert_eq!(sent[header::REFERER], "https://app.test/");
        assert_eq!(sent["x-requested-with"], "XMLHttpRequest");
    }

    /// The TeamCity CLI through the tunnel sends ssoxy's token as its own (`TEAMCITY_TOKEN={token}`)
    /// and, on an upload, the site as its `Origin`: the site gets the session and neither.
    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_ssoxy_s_token_in_authorization_stays_with_ssoxy() {
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let resp = tunneled(&proxy)
            .post("https://app.test/uploadDiffChanges.html")
            .bearer_auth("s3cret")
            .header(header::ORIGIN, "https://app.test")
            .send();
        assert_eq!(within(resp).await.unwrap().status(), 200);
        let sent = seen.headers.lock().unwrap().clone();
        assert!(!sent.contains_key(header::AUTHORIZATION));
        assert_eq!(sent[header::ORIGIN], "https://app.test");
        // With the session: through the upstream, not the client for anonymous requests.
        let got = seen.requests.lock().unwrap().clone();
        assert_eq!(got, ["POST /uploadDiffChanges.html"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_a_redirect_reaches_the_client() {
        let mut site = Fake::new(302);
        site.headers = vec![("location", "https://www.app.test/next")];
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let resp = within(tunneled(&proxy).get("https://app.test/x").send())
            .await
            .unwrap();
        assert_eq!(resp.status(), 302);
        assert_eq!(
            resp.headers()[header::LOCATION],
            "https://www.app.test/next"
        );
        assert_eq!(seen.sent.load(SeqCst), 1);
        assert_eq!(seen.logins.load(SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_a_redirect_to_the_site_s_login_page_reaches_the_client() {
        // The client follows it through the tunnel, where the login page it gets is judged.
        let mut site = Fake::new(302);
        site.headers = vec![("location", "/login")];
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let resp = within(
            tunneled(&proxy)
                .get("https://app.test/api/x")
                .header(header::ACCEPT, "application/json")
                .send(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), 302);
        assert_eq!(seen.sent.load(SeqCst), 1);
        assert_eq!(seen.refreshes.load(SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_a_browser_loads_the_login_page_without_a_note_and_a_command_gets_one()
    {
        let mut site = Fake::new(200);
        site.headers = vec![("content-type", "text/html")];
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        // The person signing in loads it in a browser, which names what it is loading.
        let resp = within(
            tunneled(&proxy)
                .get("https://app.test/login")
                .header(header::ACCEPT, "text/html,application/xhtml+xml,*/*;q=0.8")
                .header("sec-fetch-site", "none")
                .header("sec-fetch-mode", "navigate")
                .header("sec-fetch-dest", "document")
                .send(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), 200);
        assert!(proxy.said().is_empty(), "{:?}", proxy.said());
        // A command that uses ssoxy as its HTTPS proxy (the Go client of issue 309) is told.
        let resp = within(
            tunneled(&proxy)
                .get("https://app.test/login")
                .header(header::ACCEPT, "*/*")
                .send(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(proxy.said().len(), 1, "{:?}", proxy.said());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_a_redirect_to_the_login_host_is_an_expired_session() {
        let mut site = Fake::new(302);
        site.headers = vec![("location", "https://login.test/signin?back=app")];
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_with(
            "https://app.test",
            site,
            &["--login-url", "https://login.test/signin"],
        )
        .await;
        let resp = within(tunneled(&proxy).get("https://app.test/x").send())
            .await
            .unwrap();
        assert_eq!(resp.status(), 401);
        logins_reach(&seen, 1).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn through_a_tunnel_only_the_user_opening_the_site_opens_the_login_page() {
        let site = Fake::new(401);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let client = tunneled(&proxy);
        let get = |fetch_site: &'static str| {
            client
                .get("https://app.test/data")
                .header("sec-fetch-site", fetch_site)
                .header("sec-fetch-mode", "cors")
                .header("sec-fetch-dest", "empty")
                .send()
        };
        // The site's own page may sit in another site's frame: quiet, as a sibling's is.
        for fetch_site in ["same-origin", "same-site"] {
            let resp = within(get(fetch_site)).await.unwrap();
            assert_eq!(resp.status(), 401, "{fetch_site}");
            let body = within(resp.text()).await.unwrap();
            assert!(body.contains("use a method that reads silently"), "{body}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.logins.load(SeqCst), 0);
        // A read of this source may show something, so a page's request never starts one.
        assert_eq!(seen.refreshes.load(SeqCst), 0);
        let resp = within(get("none")).await.unwrap();
        assert_eq!(resp.status(), 401);
        logins_reach(&seen, 1).await;
    }

    /// A site that refuses the session until the source has a fresh one, which its first read
    /// finds: the user signed in again.
    #[derive(Clone, Default)]
    struct SignedInAgain {
        reads: Arc<AtomicUsize>,
    }

    impl Upstream for SignedInAgain {
        async fn send(&self, _: UpstreamRequest) -> Result<UpstreamResponse> {
            let status = if self.reads.load(SeqCst) > 0 {
                200
            } else {
                401
            };
            Ok(UpstreamResponse {
                status: StatusCode::from_u16(status).unwrap(),
                headers: HeaderMap::new(),
                body: BodyExt::boxed(Full::new(Bytes::new()).map_err(|e| -> BoxErr { match e {} })),
            })
        }

        async fn refresh(&self, _: Instant) -> Refresh {
            // Long enough for the requests sent with this one to find it under way.
            tokio::time::sleep(Duration::from_millis(100)).await;
            self.reads.fetch_add(1, SeqCst);
            Refresh::Renewed
        }

        fn open_login(&self, _: &Url) {
            panic!("a quiet request opened the login page");
        }

        fn reads_silently(&self) -> bool {
            true
        }

        fn reads(&self) -> u64 {
            self.reads.load(SeqCst) as u64
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_quiet_request_gets_the_session_the_user_signed_in_to_again() {
        let site = SignedInAgain::default();
        let (proxy, _dir) = serve_at("https://app.test", site.clone()).await;
        let resp = within(
            tunneled(&proxy)
                .get("https://app.test/data")
                .header("sec-fetch-site", "same-site")
                .send(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(site.reads.load(SeqCst), 1);
    }

    #[tokio::test]
    async fn a_browser_s_request_at_ssoxy_invalid_finds_an_expired_session_quietly() {
        const FIREFOX: &str =
            "Mozilla/5.0 (X11; Linux x86_64; rv:152.0) Gecko/20100101 Firefox/152.0";
        // Not ASCII, which `HeaderValue::from_str` refuses and a browser may still send.
        const FIREFOX_LOCALIZED: &[u8] =
            "Mozilla/5.0 (X11; Linux x86_64; rv:152.0; ü) Gecko/20100101 Firefox/152.0".as_bytes();
        let get = |proxy: &Proxy, agent: &'static [u8]| {
            let req = through(proxy, "s3cret")
                .get("http://ssoxy.invalid/data")
                .header(header::USER_AGENT, HeaderValue::from_bytes(agent).unwrap())
                .send();
            async move { within(req).await.unwrap() }
        };
        const FIREFOX_BYTES: &[u8] = FIREFOX.as_bytes();
        // The upstream gets it, and the expired session opens and reads nothing.
        let site = Fake::new(401);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        for agent in [FIREFOX_BYTES, FIREFOX_LOCALIZED] {
            assert_eq!(get(&proxy, agent).await.status(), 401);
        }
        let resp = get(&proxy, FIREFOX_BYTES).await;
        let body = resp.text().await.unwrap();
        assert!(body.contains("use a method that reads silently"), "{body}");
        assert!(body.contains("run the command again"), "{body}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.logins.load(SeqCst), 0);
        assert_eq!(seen.refreshes.load(SeqCst), 0);
        // A command's request, with its own User-Agent, opens the login page as before.
        let resp = get(&proxy, b"curl/8.5.0").await;
        assert_eq!(resp.status(), 401);
        logins_reach(&seen, 1).await;
        // At {url}, a browser's User-Agent changes nothing.
        let site = Fake::new(401);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve(site).await;
        let req = client()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret")
            .header(header::USER_AGENT, FIREFOX)
            .send();
        assert_eq!(within(req).await.unwrap().status(), 401);
        logins_reach(&seen, 1).await;
    }

    #[test]
    fn a_user_agent_is_a_browser_s_when_it_names_a_browser_or_its_engine() {
        let browsers = [
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.0.0 Safari/537.36",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/159.0.8154.6 Safari/537.36",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:152.0) Gecko/20100101 Firefox/152.0",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
            "Mozilla/5.0 (Windows NT 10.0; WOW64; Trident/7.0; rv:11.0) like Gecko",
            "Mozilla/5.0 (X11; Linux x86_64; rv:153.0) Servo/0.0.1 Firefox/153.0",
            "Mozilla/5.0 (X11; Linux x86_64) Ladybird/1.0 Chrome/140.0.0.0 Safari/537.36",
            "Mozilla/5.0 (X11; Linux) KHTML/4.14.38 (like Gecko) Konqueror/4.14",
            "NetSurf/3.11 (Linux)",
            "Lightpanda/1.0",
        ];
        // Each token alone, so a list that drops one fails here.
        let alone = [
            "x AppleWebKit/1",
            "x like Gecko",
            "x Firefox/1",
            "x Chrome/1",
            "x Safari/1",
            "x Trident/1",
            "x Servo/1",
            "x Ladybird/1",
            "x NetSurf/1",
            "x Lightpanda/1",
        ];
        for ua in browsers.into_iter().chain(alone) {
            assert!(names_a_browser(ua.as_bytes()), "{ua}");
        }
        let commands = [
            "Mozilla/5.0 (Windows NT 10.0; Microsoft Windows 10.0.26300; pt-BR) PowerShell/7.7.0",
            "Mozilla/5.0 (Windows NT; Windows NT 10.0; pt-BR) WindowsPowerShell/5.1.26100.10068",
            "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)",
            "curl/8.5.0",
        ];
        for ua in commands {
            assert!(!names_a_browser(ua.as_bytes()), "{ua}");
        }
    }

    /// A silent source whose read takes a while and finds no session.
    #[derive(Clone, Default)]
    struct SlowRead {
        started: Arc<AtomicUsize>,
    }

    impl Upstream for SlowRead {
        async fn send(&self, _: UpstreamRequest) -> Result<UpstreamResponse> {
            Ok(UpstreamResponse {
                status: StatusCode::UNAUTHORIZED,
                headers: HeaderMap::new(),
                body: BodyExt::boxed(Full::new(Bytes::new()).map_err(|e| -> BoxErr { match e {} })),
            })
        }

        async fn refresh(&self, _: Instant) -> Refresh {
            self.started.fetch_add(1, SeqCst);
            tokio::time::sleep(Duration::from_secs(2)).await;
            Refresh::LoggedOut
        }

        fn reads_silently(&self) -> bool {
            true
        }

        fn reads(&self) -> u64 {
            self.started.load(SeqCst) as u64
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_quiet_read_whose_request_hung_up_still_counts() {
        let site = SlowRead::default();
        let (proxy, _dir) = serve_at("https://app.test", site.clone()).await;
        let get = |client: reqwest::Client| async move {
            client
                .get("https://app.test/data")
                .header("sec-fetch-site", "same-origin")
                .send()
                .await
        };
        // Hangs up while the read runs.
        let hung_up = tokio::time::timeout(Duration::from_millis(300), get(tunneled(&proxy))).await;
        assert!(hung_up.is_err());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(site.started.load(SeqCst), 1);
        let resp = within(get(tunneled(&proxy))).await.unwrap();
        assert_eq!(resp.status(), 401);
        assert!(resp.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(site.started.load(SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_quiet_request_in_the_wait_gets_the_last_read_s_failure() {
        let mut site = Fake::new(401);
        site.silent = true;
        site.refresh = Refresh::Failed("the profile is locked".into());
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        for _ in 0..2 {
            let resp = within(
                tunneled(&proxy)
                    .get("https://app.test/data")
                    .header("sec-fetch-site", "same-origin")
                    .send(),
            )
            .await
            .unwrap();
            assert_eq!(resp.status(), 401);
            let body = within(resp.text()).await.unwrap();
            assert!(body.contains("the profile is locked"), "{body}");
        }
        assert_eq!(seen.refreshes.load(SeqCst), 1);
    }

    /// A silent cookie source that counts its reads.
    struct CountedLoads(Arc<AtomicUsize>);

    impl crate::cookie::CookieSource for CountedLoads {
        fn load(&self, target: &Url) -> Result<crate::cookie::Found> {
            self.0.fetch_add(1, SeqCst);
            Ok(crate::cookie::Found {
                warnings: Vec::new(),
                profile: "test".into(),
                cookies: vec![crate::cookie::Cookie {
                    name: "sid".into(),
                    value: "s1".into(),
                    domain: target.host_str().unwrap().into(),
                    path: "/".into(),
                    secure: true,
                    http_only: true,
                    expires: None,
                    partition_key: None,
                }],
            })
        }

        fn reads_silently(&self) -> bool {
            true
        }
    }

    /// The site refuses every session; reading it goes through the real cookie-replay upstream.
    struct Refusing(crate::upstream::CookieReplayUpstream);

    impl Upstream for Refusing {
        async fn send(&self, _: UpstreamRequest) -> Result<UpstreamResponse> {
            Ok(UpstreamResponse {
                status: StatusCode::UNAUTHORIZED,
                headers: HeaderMap::new(),
                body: BodyExt::boxed(Full::new(Bytes::new()).map_err(|e| -> BoxErr { match e {} })),
            })
        }

        async fn refresh(&self, sent: Instant) -> Refresh {
            self.0.refresh(sent).await
        }

        fn reads_silently(&self) -> bool {
            self.0.reads_silently()
        }

        fn reads(&self) -> u64 {
            self.0.reads()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn quiet_requests_read_the_cookie_source_once_in_ten_seconds() {
        let loads = Arc::new(AtomicUsize::new(0));
        let target = Url::parse("https://app.test").unwrap();
        let upstream = crate::upstream::CookieReplayUpstream::new(
            target,
            vec![],
            Arc::new(CountedLoads(loads.clone())),
        )
        .unwrap();
        let (proxy, _dir) = serve_at("https://app.test", Refusing(upstream)).await;
        let get = || {
            tunneled(&proxy)
                .get("https://app.test/data")
                .header("sec-fetch-site", "same-site")
                .send()
        };
        // Right after the start, the upstream reuses its startup read: nothing is spent here.
        let resp = within(get()).await.unwrap();
        assert_eq!(resp.status(), 401);
        assert_eq!(loads.load(SeqCst), 0);
        tokio::time::sleep(crate::cookie::REREAD_AFTER).await;
        let resp = within(get()).await.unwrap();
        assert_eq!(resp.status(), 401);
        assert_eq!(loads.load(SeqCst), 1);
        let resp = within(get()).await.unwrap();
        assert_eq!(resp.status(), 401);
        let after: u64 = resp.headers()[header::RETRY_AFTER]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=10).contains(&after), "{after}");
        assert_eq!(loads.load(SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn quiet_requests_at_once_share_one_read() {
        let site = SignedInAgain::default();
        let (proxy, _dir) = serve_at("https://app.test", site.clone()).await;
        let client = tunneled(&proxy);
        let get = || {
            client
                .get("https://app.test/data")
                .header("sec-fetch-site", "same-origin")
                .send()
        };
        let (a, b, c) = within(async { tokio::join!(get(), get(), get()) }).await;
        let got = [a, b, c].map(|r| r.unwrap().status().as_u16());
        assert_eq!(got, [200; 3]);
        assert_eq!(site.reads.load(SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn quiet_requests_read_a_silent_source_and_then_wait() {
        let mut site = Fake::new(401);
        site.silent = true;
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let get = || {
            tunneled(&proxy)
                .get("https://app.test/data")
                .header("sec-fetch-site", "same-site")
                .send()
        };
        let resp = within(get()).await.unwrap();
        assert_eq!(resp.status(), 401);
        let body = within(resp.text()).await.unwrap();
        assert!(body.contains("then retry"), "{body}");
        assert_eq!(seen.refreshes.load(SeqCst), 1);
        // The next one within the wait reads nothing, and says when to come back.
        let resp = within(get()).await.unwrap();
        assert_eq!(resp.status(), 401);
        let after: u64 = resp.headers()[header::RETRY_AFTER]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=10).contains(&after), "{after}");
        assert_eq!(seen.refreshes.load(SeqCst), 1);
        assert_eq!(seen.logins.load(SeqCst), 0);
    }

    #[tokio::test]
    async fn a_name_without_address_names_the_failure_it_met() {
        let url = "http://nothing.invalid/x";
        let pinned = || http_client().resolve_to_addrs("nothing.invalid", &[]);
        let direct = pinned().no_proxy().build().unwrap();
        let e = within(direct.get(url).send()).await.unwrap_err();
        assert_eq!(unresolved(e), "its name doesn't resolve");
        // Through a proxy that isn't there: the proxy's failure, not the name's.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let via = pinned()
            .no_proxy()
            .proxy(reqwest::Proxy::http(proxy).unwrap())
            .build()
            .unwrap();
        let e = within(via.get(url).send()).await.unwrap_err();
        let why = unresolved(e);
        assert!(why.contains("the proxy ssoxy goes through failed"), "{why}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_site_never_loads_in_another_site_s_frame() {
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let client = tunneled(&proxy);
        let load = |fetch_site: &'static str, dest: &'static str| {
            client
                .get("https://app.test/page")
                .header("sec-fetch-site", fetch_site)
                .header("sec-fetch-mode", "navigate")
                .header("sec-fetch-dest", dest)
                .send()
        };
        for dest in ["iframe", "frame", "embed", "object"] {
            let resp = within(load("cross-site", dest)).await.unwrap();
            assert_eq!(resp.status(), 403, "{dest}");
            assert!(within(resp.text()).await.unwrap().contains("frame"));
        }
        assert_eq!(seen.sent.load(SeqCst), 0);
        // A sibling subdomain's frame is held to the same-site rule: a read gets the session.
        let resp = within(load("same-site", "iframe")).await.unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(seen.sent.load(SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_for_storage_access_counts_as_cross_site() {
        let site = Fake::new(401);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let resp = within(
            tunneled(&proxy)
                .get("https://app.test/data")
                .header("sec-fetch-site", "same-origin")
                .header("sec-fetch-storage-access", "active")
                .send(),
        )
        .await
        .unwrap();
        // Without the session, to app.test, which doesn't resolve.
        assert_eq!(resp.status(), 502);
        assert_eq!(seen.sent.load(SeqCst), 0);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.logins.load(SeqCst), 0);
    }

    #[tokio::test]
    async fn nothing_is_passed_on_to_a_local_address() {
        let (proxy, _dir) = serve_at("https://app.test", Fake::new(200)).await;
        let (port, _) = elsewhere().await;
        let resp = through(&proxy, "s3cret")
            .get(format!("http://127.0.0.1:{port}/x"))
            .send();
        let resp = within(resp).await.unwrap();
        assert_eq!(resp.status(), 403);
        assert!(
            within(resp.text())
                .await
                .unwrap()
                .contains("private_address")
        );
        let (_, head) = connect(&proxy, &format!("127.0.0.1:{port}"), PROXY_AUTH).await;
        assert!(
            head.starts_with("HTTP/1.1 502") && head.contains("public address"),
            "{head}"
        );
    }

    #[tokio::test]
    async fn a_proxy_client_that_waits_for_the_challenge_gets_it() {
        let (proxy, _dir) = serve_at("https://app.test", Fake::new(200)).await;
        let bare = http_client()
            .proxy(reqwest::Proxy::http(format!("http://127.0.0.1:{}", proxy.port)).unwrap())
            .build()
            .unwrap();
        for url in [
            "http://other.test/x",
            "http://app.test/x",
            "http://ssoxy.invalid/x",
        ] {
            let resp = within(bare.get(url).send()).await.unwrap();
            assert_eq!(resp.status(), 407, "{url}");
            assert_eq!(
                resp.headers()[header::PROXY_AUTHENTICATE],
                "Basic realm=\"ssoxy\""
            );
        }
    }

    #[tokio::test]
    async fn http_to_another_host_goes_through_without_the_session() {
        LOOPBACK.set(true);
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let (port, got) = elsewhere().await;
        let resp = within(
            through(&proxy, "s3cret")
                .get(format!("http://127.0.0.1:{port}/x"))
                .bearer_auth("own")
                .send(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(within(resp.text()).await.unwrap(), "there");
        let head = within(got).await.unwrap();
        assert!(head.starts_with("get /x http/1.1"), "{head}");
        assert!(head.contains("authorization: bearer own"), "{head}");
        assert!(
            !head.contains("s3cret") && !head.contains("proxy-authorization"),
            "{head}"
        );
        assert!(!head.contains("cookie"), "{head}");
        // The site's own http:// URL goes there too, without the session: app.test doesn't
        // resolve.
        let resp = within(through(&proxy, "s3cret").get("http://app.test/x").send())
            .await
            .unwrap();
        assert_eq!(resp.status(), 502);
        assert_eq!(seen.sent.load(SeqCst), 0);
    }

    /// `request` may send an `Origin` its caller gave, with its token: a page has none, and any
    /// other front's command may not.
    #[tokio::test]
    async fn only_request_s_own_call_may_name_an_origin() {
        for (front, with_token) in [(Front::Request, 200), (Front::Run, 403)] {
            let site = Fake::new(200);
            let (proxy, _dir) = serve_for(front, "https://app.test", site, &[]).await;
            let get = || {
                client()
                    .get(format!("http://127.0.0.1:{}/data", proxy.port))
                    .header(header::ORIGIN, "https://elsewhere.test")
            };
            let resp = within(get().send()).await.unwrap();
            assert_eq!(resp.status(), 403, "{front:?}");
            let body = within(resp.text()).await.unwrap();
            assert!(body.contains("browser_request"), "{body}");
            let resp = within(get().bearer_auth("s3cret").send()).await.unwrap();
            assert_eq!(resp.status(), with_token, "{front:?}");
        }
    }

    #[tokio::test]
    async fn a_page_elsewhere_can_t_use_ssoxy_s_http_name() {
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let get = |referer: &'static str| {
            through(&proxy, "s3cret")
                .get("http://ssoxy.invalid/data")
                .header(header::REFERER, referer)
                .send()
        };
        let resp = within(get("http://evil.example/page")).await.unwrap();
        assert_eq!(resp.status(), 403);
        assert!(
            within(resp.text())
                .await
                .unwrap()
                .contains("browser_request")
        );
        assert_eq!(seen.sent.load(SeqCst), 0);
        for referer in ["http://ssoxy.invalid/page", "https://app.test/", ""] {
            let resp = within(get(referer)).await.unwrap();
            assert_eq!(resp.status(), 200, "{referer:?}");
        }
    }

    /// `{ca}`'s file holds the CA and goes with the run; a site on http:// has none.
    #[test]
    fn the_ca_file_is_gone_with_the_run() {
        let file = CaFile::write(Some("PEM")).unwrap();
        let path = file.path().to_path_buf();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "PEM");
        drop(file);
        assert!(!path.exists());
        let err = CaFile::write(None).err().unwrap().to_string();
        assert!(err.contains("https://"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_ca_file() {
        use std::os::unix::fs::PermissionsExt;
        let file = CaFile::write(Some("PEM")).unwrap();
        let mode = std::fs::metadata(file.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[tokio::test]
    async fn http_to_a_name_that_doesn_t_resolve_goes_nowhere() {
        let site = Fake::new(200);
        let seen = site.seen.clone();
        let (proxy, _dir) = serve_at("https://app.test", site).await;
        let resp = within(
            through(&proxy, "s3cret")
                .get("http://nothing.invalid/x")
                .send(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), 502);
        let body = within(resp.text()).await.unwrap();
        assert!(body.contains("doesn't resolve"), "{body}");
        assert_eq!(seen.sent.load(SeqCst), 0);
        // A name whose check found no address, though a second lookup would: localhost, here.
        UNRESOLVED.set(true);
        let (port, got) = elsewhere().await;
        let resp = within(
            through(&proxy, "s3cret")
                .get(format!("http://localhost:{port}/x"))
                .send(),
        )
        .await
        .unwrap();
        assert_eq!(resp.status(), 502);
        let body = within(resp.text()).await.unwrap();
        assert!(body.contains("doesn't resolve"), "{body}");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!got.is_finished(), "the request reached localhost");
        got.abort();
    }

    #[test]
    fn the_ca_vouches_only_for_the_site() {
        let mitm = tunnel::Mitm::new(
            &Url::parse("https://App.Test:8443/x").unwrap(),
            "http://127.0.0.1:1",
        )
        .unwrap()
        .unwrap();
        // Name constraints (OID 2.5.29.30) bind the CA to the site's host, lowercased.
        let der = rustls::pki_types::pem::PemObject::from_pem_slice(mitm.ca_pem.as_bytes())
            .map(|c: rustls::pki_types::CertificateDer| c.to_vec())
            .unwrap();
        let has = |needle: &[u8]| der.windows(needle.len()).any(|w| w == needle);
        assert!(has(&[0x06, 0x03, 0x55, 0x1d, 0x1e]));
        assert!(has(b"app.test"));
        assert!(
            tunnel::Mitm::new(
                &Url::parse("http://app.test").unwrap(),
                "http://127.0.0.1:1"
            )
            .unwrap()
            .is_none()
        );
    }

    #[tokio::test]
    async fn allowed_calls_without_the_token_go_without_the_session() {
        let (proxy, dir, site) = behind(session(), &["--allow-anonymous"]).await;
        let url = |path: &str| format!("http://127.0.0.1:{}{path}", proxy.port);
        let anonymous = |method, path: &str| client().request(method, url(path));

        // No cookie reaches the site, and none it sets reaches the jar.
        let resp = anonymous(Method::GET, "/echo").send().await.unwrap();
        let echo: serde_json::Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
        assert_eq!(echo["cookie"], "");
        assert_eq!(echo["authorization"], "");
        let resp = anonymous(Method::GET, "/setcookie").send().await.unwrap();
        assert!(!resp.headers().contains_key(header::SET_COOKIE));
        let (_, mine) = call(&proxy, Method::GET, "/echo").await;
        assert!(
            mine.contains("JSESSIONID=s1") && !mine.contains("up=1"),
            "{mine}"
        );

        // Nor a CSRF token, even one ssoxy holds for the session.
        assert_eq!(
            call(&proxy, Method::POST, "/jenkins/job/x/build").await.0,
            200
        );
        let resp = anonymous(Method::POST, "/echo").send().await.unwrap();
        let echo: serde_json::Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
        assert_eq!(echo["csrf"], serde_json::json!({}));
        // And a refused write does not ask the site for one.
        let resp = anonymous(Method::POST, "/jenkins/job/x/build")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403);
        assert_eq!(site.tokens.load(SeqCst), 1);

        // The site's 401 comes back as sent: no re-read, no login page.
        let resp = anonymous(Method::GET, "/always401").send().await.unwrap();
        assert_eq!(resp.status(), 401);
        assert_eq!(resp.text().await.unwrap(), "nope");
        tokio::time::sleep(Duration::from_millis(100)).await;
        let noticed = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(noticed, 0, "took the site's 401 for an expired session");

        // The token in Proxy-Authorization alone is no anonymous request: it gets the session.
        let resp = anonymous(Method::GET, "/echo")
            .header(header::PROXY_AUTHORIZATION, "Bearer s3cret")
            .send()
            .await
            .unwrap();
        let echo = resp.text().await.unwrap();
        assert!(echo.contains("JSESSIONID=s1"), "{echo}");

        // Nor is a request to ssoxy as a proxy, which {proxy} gives the token: one without it is
        // challenged, as .NET needs before it sends the token, and then gets the session.
        let resp = anonymous(Method::GET, "/echo")
            .header(header::HOST, "ssoxy.invalid")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 407);
        let resp = through(&proxy, "s3cret")
            .get("http://ssoxy.invalid/echo")
            .send()
            .await
            .unwrap();
        let echo = resp.text().await.unwrap();
        assert!(echo.contains("JSESSIONID=s1"), "{echo}");

        // A wrong token is still refused, and the checks against web pages come first.
        let rebinding = format!("evil.test:{}", proxy.port);
        for (why, name, value, error) in [
            (
                "a wrong token",
                header::AUTHORIZATION,
                "Bearer nope",
                "bad_token",
            ),
            (
                "a wrong token in Proxy-Authorization",
                header::PROXY_AUTHORIZATION,
                "Bearer nope",
                "bad_token",
            ),
            (
                "a page's Origin",
                header::ORIGIN,
                "https://evil.test",
                "browser_request",
            ),
            (
                "Fetch Metadata",
                HeaderName::from_static("sec-fetch-site"),
                "cross-site",
                "browser_request",
            ),
            (
                "DNS rebinding",
                header::HOST,
                rebinding.as_str(),
                "bad_host",
            ),
        ] {
            let resp = anonymous(Method::GET, "/echo")
                .header(name, value)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 403, "{why}");
            let body = resp.text().await.unwrap();
            assert!(body.contains(error), "{why}: {body}");
        }
    }

    #[tokio::test]
    async fn grafana_s_session_token_is_rotated_and_the_call_retried() {
        let (proxy, _dir, site) = grafana("stale").await;
        // Under the sub path the call was made at, whose cookie the rotation scopes to it.
        let (status, body) = get(&proxy, "/grafana/api/search?query=x").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body, r#"{"cookie":"grafana_session=fresh"}"#);
        assert_eq!(site.rotations.load(SeqCst), 1);
        // The new token stays in the jar, and the command never sees it.
        assert_eq!(get(&proxy, "/grafana/api/user").await.0, 200);
        assert_eq!(site.rotations.load(SeqCst), 1);
    }

    #[tokio::test]
    async fn grafana_s_token_is_rotated_again_when_it_falls_due_again() {
        let (proxy, _dir, site) = grafana("stale").await;
        assert_eq!(get(&proxy, "/grafana/api/search").await.0, 200);
        // A later call, made after the first rotation finished, must rotate again, not take that
        // rotation's outcome.
        let (status, body) = get(&proxy, "/grafana/api/later").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body, r#"{"cookie":"grafana_session=fresher"}"#);
        assert_eq!(site.rotations.load(SeqCst), 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_calls_rotate_grafana_s_token_once() {
        let (proxy, _dir, site) = grafana("stale").await;
        let paths = [
            "/grafana/api/search",
            "/grafana/apis/dashboard.grafana.app/v1/x",
        ];
        let calls = (0..8).map(|i| get(&proxy, paths[i % 2]));
        let got = futures_util::future::join_all(calls).await;
        assert!(got.iter().all(|(status, _)| *status == 200), "{got:?}");
        assert_eq!(site.rotations.load(SeqCst), 1);
    }

    #[tokio::test]
    async fn a_token_grafana_will_not_rotate_is_an_expired_session() {
        let (proxy, _dir, site) = grafana("gone").await;
        let (status, body) = get(&proxy, "/grafana/api/search").await;
        assert_eq!(status, 401);
        assert!(body.contains("session_expired"), "{body}");
        assert_eq!(site.rotations.load(SeqCst), 1, "rotated more than once");
    }

    #[tokio::test]
    async fn a_rotation_that_changes_no_token_is_tried_once() {
        let (proxy, _dir, site) = grafana("stuck").await;
        // Grafana answers 2xx but sets no cookie, so the retry still gets `session.token.rotate`.
        let call = get(&proxy, "/grafana/api/search");
        let (status, body) = tokio::time::timeout(Duration::from_secs(10), call)
            .await
            .expect("the call kept rotating");
        assert_eq!(status, 401);
        assert!(body.contains("session_expired"), "{body}");
        assert_eq!(site.rotations.load(SeqCst), 1);
    }

    #[tokio::test]
    async fn another_401_rotates_nothing() {
        let (proxy, _dir, site) = grafana("stale").await;
        let (status, body) = get(&proxy, "/always401").await;
        assert_eq!(status, 401);
        assert!(body.contains("session_expired"), "{body}");
        assert_eq!(site.rotations.load(SeqCst), 0);
    }

    #[tokio::test]
    async fn websocket_upgrades_are_refused_clearly() {
        let mut switching = Fake::new(101);
        switching.headers = vec![("upgrade", "websocket"), ("connection", "upgrade")];
        let (proxy, _dir) = serve(switching).await;
        let resp = client()
            .get(format!("http://127.0.0.1:{}/socket", proxy.port))
            .bearer_auth("s3cret")
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 501);
        assert!(resp.text().await.unwrap().contains("WebSocket"));
    }

    #[tokio::test]
    async fn http2_requests_pass_the_host_check() {
        let (proxy, _dir) = serve(Fake::new(200)).await;
        let resp = http_client()
            .http2_prior_knowledge()
            .build()
            .unwrap()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.version(), reqwest::Version::HTTP_2);
        assert_eq!(resp.status(), 200);
    }

    #[tokio::test]
    async fn head_and_304_answers_keep_their_length() {
        let mut sized = Fake::new(200);
        sized.headers = vec![("content-length", "1234")];
        let (proxy, _dir) = serve(sized).await;
        let resp = client()
            .head(format!("http://127.0.0.1:{}/file", proxy.port))
            .bearer_auth("s3cret")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.headers()[header::CONTENT_LENGTH], "1234");

        let mut unchanged = Fake::new(304);
        unchanged.headers = vec![("content-length", "1234")];
        let (proxy, _dir) = serve(unchanged).await;
        let resp = client()
            .get(format!("http://127.0.0.1:{}/file", proxy.port))
            .bearer_auth("s3cret")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 304);
        assert_eq!(resp.headers()[header::CONTENT_LENGTH], "1234");
    }

    #[tokio::test]
    async fn a_request_body_that_breaks_off_is_a_bad_request() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (proxy, _dir) = serve(Fake::new(200)).await;
        let mut conn = tokio::net::TcpStream::connect(("127.0.0.1", proxy.port))
            .await
            .unwrap();
        let head = format!(
            "POST /data HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer s3cret\r\n\
             Content-Length: 100\r\n\r\nonly ten b",
            proxy.port
        );
        conn.write_all(head.as_bytes()).await.unwrap();
        conn.shutdown().await.unwrap(); // the client stops sending 90 bytes short
        let mut answer = String::new();
        let read = conn.read_to_string(&mut answer);
        tokio::time::timeout(Duration::from_secs(10), read)
            .await
            .expect("no answer")
            .unwrap();
        assert!(answer.starts_with("HTTP/1.1 400"), "{answer}");
    }

    #[tokio::test]
    async fn the_proxy_forwards_no_hop_by_hop_header_either_way() {
        let mut site = Fake::new(200);
        site.headers = vec![
            ("connection", "x-hop"),
            ("x-hop", "1"),
            ("proxy-authenticate", "Basic"),
            ("x-end-to-end", "1"),
        ];
        let seen = site.seen.clone();
        let (proxy, _dir) = serve(site).await;
        let resp = client()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret")
            .header(header::CONNECTION, "x-hop")
            .header("x-hop", "1")
            .header(header::PROXY_AUTHORIZATION, "Basic eDp5")
            .header("x-end-to-end", "1")
            .send()
            .await
            .unwrap();
        let sent = seen.headers.lock().unwrap().clone();
        for (to, h) in [("the site", &sent), ("the command", resp.headers())] {
            assert!(h.contains_key("x-end-to-end"), "{to} got {h:?}");
            for hop in ["x-hop", "proxy-authorization", "proxy-authenticate"] {
                assert!(!h.contains_key(hop), "{to} got {hop}: {h:?}");
            }
        }
    }

    #[test]
    fn hop_by_hop_headers_stay_on_their_hop() {
        let mut h = HeaderMap::new();
        for (k, v) in [
            ("connection", "keep-alive, x-hop"),
            ("x-hop", "1"),
            ("keep-alive", "timeout=5"),
            ("te", "trailers"),
            ("upgrade", "h2c"),
            ("proxy-authorization", "Basic eDp5"),
            ("proxy-connection", "keep-alive"),
            ("accept", "application/json"),
        ] {
            h.insert(k, HeaderValue::from_static(v));
        }
        strip_hop_by_hop(&mut h);
        let left: Vec<_> = h.keys().map(|k| k.as_str()).collect();
        assert_eq!(left, ["accept"]);
    }

    #[test]
    fn location_is_rewritten_only_for_the_target_origin() {
        let target = Url::parse("http://app.test:808/").unwrap();
        let local = "http://127.0.0.1:5000";
        let rewrite = |loc| rewrite_location(loc, &target, local);
        assert_eq!(
            rewrite("http://app.test:808/x?y=1#z").as_deref(),
            Some("http://127.0.0.1:5000/x?y=1#z")
        );
        assert_eq!(
            rewrite("//app.test:808/x").as_deref(),
            Some("http://127.0.0.1:5000/x")
        );
        assert_eq!(rewrite("http://app.test:8080/x"), None, "another port");
        assert_eq!(rewrite("https://app.test:808/x"), None, "another scheme");
        assert_eq!(rewrite("http://sso.test/login"), None);
        assert_eq!(rewrite("/relative"), None);
        let default = Url::parse("https://app.test/").unwrap();
        assert_eq!(
            rewrite_location("https://app.test:443/x", &default, local).as_deref(),
            Some("http://127.0.0.1:5000/x"),
            "the default port, spelled out"
        );
    }

    #[test]
    fn only_a_failed_accept_that_repeats_backs_off() {
        use std::io::{Error, ErrorKind};
        assert_eq!(accept_backoff(&ErrorKind::ConnectionReset.into()), None);
        assert_eq!(accept_backoff(&ErrorKind::ConnectionAborted.into()), None);
        assert_eq!(
            accept_backoff(&Error::other("Too many open files (os error 24)")),
            Some(Duration::from_secs(1))
        );
    }

    #[test]
    fn host_of_drops_the_default_port() {
        // A default-port target compares equal to a same-host redirect (which carries no port), so
        // the bounce is not mistaken for a cross-host SSO redirect and the session is not falsely
        // expired.
        assert_eq!(
            detect::host_of(&Url::parse("https://app.example.com/").unwrap()),
            "app.example.com"
        );
        assert_eq!(
            detect::host_of(&Url::parse("http://app.example.com/").unwrap()),
            "app.example.com"
        );
        // A non-default port is kept, so a redirect to a different port still counts as cross-host.
        assert_eq!(
            detect::host_of(&Url::parse("https://app.example.com:8443/").unwrap()),
            "app.example.com:8443"
        );
    }

    #[test]
    fn accepts_the_secret_in_each_authorization_form() {
        let s = "s3cret";
        assert!(token_ok(Some("Bearer s3cret"), s));
        assert!(token_ok(Some("bearer  s3cret "), s));
        assert!(token_ok(Some("Token s3cret"), s));
        assert!(token_ok(Some("Basic c3NveHk6czNjcmV0"), s), "ssoxy:s3cret");
        assert!(token_ok(Some("Basic OnMzY3JldA=="), s), "empty user name");
        assert!(!token_ok(None, s));
        assert!(!token_ok(Some("s3cret"), s), "no scheme");
        assert!(!token_ok(Some("Bearer s3cre"), s));
        assert!(!token_ok(Some("Bearer s3cretX"), s));
        assert!(!token_ok(Some("Basic c3NveHk6d3Jvbmc="), s), "ssoxy:wrong");
        assert!(
            !token_ok(Some("Basic czNjcmV0"), s),
            "secret as the user, no colon"
        );
        assert!(!token_ok(Some("Basic !!!"), s));
    }
}
