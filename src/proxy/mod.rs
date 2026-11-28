//! Loopback reverse proxy. OWNER: proxy worker (lead).
//!
//! Server side is hyper; the upstream client is reqwest (rustls + OS trust roots, env proxy,
//! streaming). Request bodies are buffered so a request can be retried once after a cookie
//! re-read (MCP request bodies are small JSON-RPC messages); response bodies stream through so
//! SSE / streamable-HTTP work.
use crate::{
    config::RunArgs,
    cookies::{self, Cookie},
    expiry::{
        adapters::{Adapter, Upstream},
        detect::{self, Observed},
        login, status,
    },
    jar::Jar,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use hyper::{
    Request, Response, StatusCode,
    body::{Frame, Incoming},
    header::{self, HeaderValue},
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
};
use tokio::{net::TcpListener, sync::Notify};
use url::Url;

type BoxErr = Box<dyn std::error::Error + Send + Sync>;
type RespBody = BoxBody<Bytes, BoxErr>;

const STATE_UNKNOWN: u8 = 0;
const STATE_OK: u8 = 1;
const STATE_EXPIRED: u8 = 2;
/// Cap on a buffered request body; larger ones are rejected rather than held in memory.
/// shortcut: 16 MiB request-body cap to keep retry-once simple; raise if a target needs big uploads.
const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

/// Shared state cloned into every request handler.
struct State {
    args: RunArgs,
    target: Url,
    /// Origin of the target, e.g. "https://ci.example.com".
    target_origin: String,
    /// Host[:port] of the target, for cross-host redirect detection.
    target_host: String,
    local_url: String,
    secret: String,
    token_check: bool,
    jar: Arc<Mutex<Jar>>,
    client: reqwest::Client,
    exit_notify: Arc<Notify>,
    last_state: AtomicU8,
}

pub struct Proxy {
    pub port: u16,
    pub secret: String,
    _task: tokio::task::JoinHandle<()>,
}

/// Bind 127.0.0.1:args.port, seed the jar, spawn the accept loop, return once listening.
pub async fn start(
    args: &RunArgs,
    seed: Vec<Cookie>,
    secret: String,
    exit_notify: Arc<Notify>,
) -> Result<Proxy> {
    let target = args.source.target.clone();
    let target_origin = origin_of(&target);
    let target_host = host_of(&target);

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("building upstream HTTP client")?;

    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], args.port)))
        .await
        .with_context(|| format!("binding 127.0.0.1:{}", args.port))?;
    let port = listener.local_addr()?.port();
    let local_url = format!("http://127.0.0.1:{port}");

    let state = Arc::new(State {
        args: args.clone(),
        target,
        target_origin,
        target_host,
        local_url,
        token_check: args.token_env.is_some(),
        secret: secret.clone(),
        jar: Arc::new(Mutex::new(Jar::new(seed))),
        client,
        exit_notify,
        last_state: AtomicU8::new(STATE_UNKNOWN),
    });

    let task = tokio::spawn(async move {
        loop {
            let (stream, _peer) = match listener.accept().await {
                Ok(v) => v,
                Err(e) => {
                    log::warn!("accept failed: {e}");
                    continue;
                }
            };
            let state = state.clone();
            tokio::spawn(async move {
                let svc = service_fn(move |req| handle(state.clone(), req));
                if let Err(e) = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), svc)
                    .await
                {
                    log::debug!("connection error: {e}");
                }
            });
        }
    });

    Ok(Proxy {
        port,
        secret,
        _task: task,
    })
}

fn origin_of(u: &Url) -> String {
    // url::Origin::ascii_serialization gives scheme://host[:port] with no trailing slash.
    u.origin().ascii_serialization()
}

fn host_of(u: &Url) -> String {
    match (u.host_str(), u.port_or_known_default()) {
        (Some(h), Some(p)) => format!("{h}:{p}"),
        (Some(h), None) => h.to_string(),
        _ => String::new(),
    }
}

fn full(status: StatusCode, body: &str) -> Response<RespBody> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(
            Full::new(Bytes::from(body.to_owned()))
                .map_err(|e| -> BoxErr { Box::new(e) })
                .boxed(),
        )
        .unwrap()
}

/// Reject requests that are not clearly from the local non-browser client.
fn security_reject(state: &State, req: &Request<Incoming>) -> Option<Response<RespBody>> {
    // Host must be the loopback address we advertised.
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(|h| {
            let port = state.local_url.rsplit(':').next().unwrap_or("");
            h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}")
        })
        .unwrap_or(false);
    if !host_ok {
        return Some(full(StatusCode::FORBIDDEN, "ssoxy: bad Host header\n"));
    }
    // Browsers always attach Origin / Sec-Fetch-Site; the legitimate client does not.
    if req.headers().contains_key(header::ORIGIN) || req.headers().contains_key("sec-fetch-site") {
        return Some(full(
            StatusCode::FORBIDDEN,
            "ssoxy: browser-originated requests are not allowed\n",
        ));
    }
    // Per-run secret, when exported via --token-env.
    if state.token_check {
        let ok = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|t| t == state.secret)
            .unwrap_or(false);
        if !ok {
            return Some(full(StatusCode::FORBIDDEN, "ssoxy: missing or bad token\n"));
        }
    }
    None
}

async fn handle(state: Arc<State>, req: Request<Incoming>) -> Result<Response<RespBody>, BoxErr> {
    if let Some(rej) = security_reject(&state, &req) {
        return Ok(rej);
    }

    let (parts, body) = req.into_parts();
    let path_q = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str())
        .unwrap_or("/")
        .to_string();
    let method = parts.method.clone();
    let client_accepts_json = parts
        .headers
        .get(header::ACCEPT)
        .and_then(|h| h.to_str().ok())
        .map(|a| a.contains("application/json"))
        .unwrap_or(false);

    // Buffer the request body (small for MCP) so we can retry once.
    let collected = match body.collect().await {
        Ok(c) => c.to_bytes(),
        Err(e) => {
            return Ok(full(
                StatusCode::BAD_GATEWAY,
                &format!("ssoxy: bad request body: {e}\n"),
            ));
        }
    };
    if collected.len() > MAX_REQUEST_BODY {
        return Ok(full(
            StatusCode::PAYLOAD_TOO_LARGE,
            "ssoxy: request body too large\n",
        ));
    }

    // Build the upstream header set from the inbound headers, rewriting what the app needs.
    let upstream_headers = build_upstream_headers(&state, &parts.headers);

    let mut attempt = 0u8;
    loop {
        let upstream_url = format!("{}{}", state.target_origin, path_q);
        let cookie_header = {
            let jar = state.jar.lock().unwrap();
            jar.header_for(&state.target_url_for(&path_q))
        };

        let mut rb = state
            .client
            .request(method.clone(), &upstream_url)
            .headers(upstream_headers.clone())
            .body(collected.clone());
        if let Some(c) = &cookie_header {
            rb = rb.header(header::COOKIE, c);
        }

        let resp = match rb.send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(full(
                    StatusCode::BAD_GATEWAY,
                    &format!("ssoxy: upstream request failed: {e}\n"),
                ));
            }
        };

        let status = resp.status();
        let location = resp
            .headers()
            .get(header::LOCATION)
            .and_then(|h| h.to_str().ok())
            .map(|s| s.to_string());
        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .map(|s| s.to_string());

        let suspicious = status == StatusCode::UNAUTHORIZED
            || status == StatusCode::FORBIDDEN
            || status.is_redirection()
            || (client_accepts_json
                && content_type
                    .as_deref()
                    .is_some_and(|c| c.contains("text/html")));

        if !suspicious {
            // Fast path: success / normal response — stream the body straight through.
            set_state(&state, STATE_OK);
            return Ok(build_streaming_response(&state, resp));
        }

        // Buffer this (error/redirect) response so we can inspect and maybe retry.
        let resp_headers = resp.headers().clone();
        let body = resp.bytes().await.unwrap_or_default();

        // App adapters: let an app drive its own session refresh, then retry once.
        if attempt == 0 {
            for adapter in Adapter::all() {
                if adapter.detect(status.as_u16(), &body[..body.len().min(4096)]) {
                    let up = JarUpstream {
                        state: state.clone(),
                    };
                    if adapter.refresh(&state.target, &up).await.unwrap_or(false) {
                        log::info!("adapter {} refreshed the session", adapter.name());
                        attempt += 1;
                        continue;
                    }
                }
            }
        }

        let observed = Observed {
            status: status.as_u16(),
            location: location.as_deref(),
            content_type: content_type.as_deref(),
            client_accepts_json,
            target_host: &state.target_host,
        };

        if detect::is_expired(&observed) {
            if attempt == 0 {
                // Chromium writes cookies to disk lazily; re-read once before giving up.
                if let Ok(fresh) = reload_cookies(&state).await {
                    let names = {
                        let mut jar = state.jar.lock().unwrap();
                        jar.reseed(fresh);
                        jar.names()
                    };
                    log::info!(
                        "re-read browser cookies ({} present), retrying",
                        names.len()
                    );
                    attempt += 1;
                    continue;
                }
            }
            // Confirmed expired.
            set_state(&state, STATE_EXPIRED);
            let login_url = state
                .args
                .login_url
                .clone()
                .unwrap_or_else(|| state.target.clone());
            let opened = login::open_once(
                &state.target,
                &login_url,
                state.args.state_dir.as_deref(),
                state.args.no_open,
            );
            if let Err(e) = status::write(
                &state.target,
                status::State::Expired,
                state.args.state_dir.as_deref(),
            ) {
                log::warn!("could not write status file: {e}");
            }
            eprintln!(
                "ssoxy: session for {} expired: log in in your browser{}, then retry",
                state.target_origin,
                if opened { " (opened for you)" } else { "" }
            );
            match state.args.on_expiry {
                crate::config::OnExpiry::Exit => {
                    state.exit_notify.notify_one();
                }
                crate::config::OnExpiry::Fail => {}
            }
            return Ok(full(
                StatusCode::UNAUTHORIZED,
                "ssoxy: upstream session expired; log in in your browser and retry\n",
            ));
        }

        // Not expired: an ordinary 401/403/redirect/html. Return it, with rewrites applied.
        set_state(&state, STATE_OK);
        return Ok(build_buffered_response(&state, status, &resp_headers, body));
    }
}

impl State {
    fn target_url_for(&self, path_q: &str) -> Url {
        // target_origin + path for cookie selection; falls back to the bare target.
        Url::parse(&format!("{}{}", self.target_origin, path_q))
            .unwrap_or_else(|_| self.target.clone())
    }
}

fn set_state(state: &State, new: u8) {
    if state.last_state.swap(new, Ordering::Relaxed) != new && new == STATE_OK {
        let _ = status::write(
            &state.target,
            status::State::Ok,
            state.args.state_dir.as_deref(),
        );
    }
}

/// Headers forwarded upstream: inbound minus hop-by-hop/host/auth, plus Origin/Referer/XHR rewrites.
fn build_upstream_headers(state: &State, inbound: &header::HeaderMap) -> header::HeaderMap {
    let mut h = inbound.clone();
    for k in [
        header::HOST,
        header::ORIGIN,
        header::REFERER,
        header::COOKIE,
        header::CONTENT_LENGTH,
        header::TRANSFER_ENCODING,
    ] {
        h.remove(k);
    }
    h.remove("sec-fetch-site");
    h.remove("sec-fetch-mode");
    h.remove("sec-fetch-dest");
    h.remove("sec-fetch-user");
    if state.token_check {
        h.remove(header::AUTHORIZATION); // strip the per-run secret; never forward it
    }
    if let Ok(v) = HeaderValue::from_str(&state.target_origin) {
        h.insert(header::ORIGIN, v);
    }
    if let Ok(v) = HeaderValue::from_str(&format!("{}/", state.target_origin)) {
        h.insert(header::REFERER, v);
    }
    if !state.args.no_xhr_header {
        h.insert(
            "x-requested-with",
            HeaderValue::from_static("XMLHttpRequest"),
        );
    }
    h
}

/// Copy response headers to the child, capturing Set-Cookie into the jar (and stripping it) and
/// rewriting any Location that points at the target back to the local proxy URL.
fn response_headers(state: &State, src: &header::HeaderMap, dst: &mut header::HeaderMap) {
    for (name, value) in src.iter() {
        if name == header::SET_COOKIE {
            if let Ok(sc) = value.to_str() {
                state
                    .jar
                    .lock()
                    .unwrap()
                    .store_set_cookie(&state.target, sc);
            }
            continue; // stripped from the child's view
        }
        if name == header::LOCATION {
            if let Ok(loc) = value.to_str() {
                let rewritten = loc.replace(&state.target_origin, &state.local_url);
                if let Ok(v) = HeaderValue::from_str(&rewritten) {
                    dst.insert(header::LOCATION, v);
                }
                continue;
            }
        }
        if name == header::CONTENT_LENGTH || name == header::TRANSFER_ENCODING {
            continue; // let the outgoing body framing set these
        }
        dst.append(name.clone(), value.clone());
    }
}

fn build_streaming_response(state: &State, resp: reqwest::Response) -> Response<RespBody> {
    let status = resp.status();
    let mut builder = Response::builder().status(status);
    if let Some(h) = builder.headers_mut() {
        response_headers(state, resp.headers(), h);
    }
    use futures_util::StreamExt;
    let stream = resp
        .bytes_stream()
        .map(|r| r.map(Frame::data).map_err(|e| -> BoxErr { Box::new(e) }));
    builder
        .body(BodyExt::boxed(StreamBody::new(stream)))
        .unwrap()
}

fn build_buffered_response(
    state: &State,
    status: StatusCode,
    headers: &header::HeaderMap,
    body: Bytes,
) -> Response<RespBody> {
    let mut builder = Response::builder().status(status);
    if let Some(h) = builder.headers_mut() {
        response_headers(state, headers, h);
    }
    builder
        .body(
            Full::new(body)
                .map_err(|e| -> BoxErr { Box::new(e) })
                .boxed(),
        )
        .unwrap()
}

async fn reload_cookies(state: &State) -> Result<Vec<Cookie>> {
    if !state.args.seed_cookie.is_empty() {
        return Ok(crate::run::parse_seed_cookies(
            &state.args.seed_cookie,
            &state.target,
        ));
    }
    let args = state.args.source.clone();
    let target = state.target.clone();
    tokio::task::spawn_blocking(move || cookies::load_for(&target, &args))
        .await
        .context("cookie re-read task panicked")?
}

/// `Upstream` the app adapters use to issue their own refresh request and update the shared jar.
struct JarUpstream {
    state: Arc<State>,
}

impl Upstream for JarUpstream {
    async fn request(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Bytes,
    ) -> Result<(u16, Bytes)> {
        let url = format!("{}{}", self.state.target_origin, path);
        let m = reqwest::Method::from_bytes(method.as_bytes()).context("bad method")?;
        let cookie = self
            .state
            .jar
            .lock()
            .unwrap()
            .header_for(&self.state.target_url_for(path));
        let mut rb = self.state.client.request(m, &url).body(body);
        if let Some(c) = cookie {
            rb = rb.header(header::COOKIE, c);
        }
        for (k, v) in headers {
            rb = rb.header(*k, *v);
        }
        rb = rb.header(header::ORIGIN, &self.state.target_origin);
        let resp = rb.send().await.context("adapter upstream request failed")?;
        let status = resp.status().as_u16();
        for sc in resp.headers().get_all(header::SET_COOKIE) {
            if let Ok(sc) = sc.to_str() {
                self.state
                    .jar
                    .lock()
                    .unwrap()
                    .store_set_cookie(&self.state.target, sc);
            }
        }
        let bytes = resp.bytes().await.unwrap_or_default();
        Ok((status, bytes))
    }
}
