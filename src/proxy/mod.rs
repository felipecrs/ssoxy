//! Loopback reverse proxy. OWNER: proxy worker (lead).
//!
//! Server side is hyper; the upstream client is reqwest (rustls + OS trust roots, env proxy,
//! streaming). Request bodies are buffered so a request can be retried once after a cookie
//! re-read (MCP request bodies are small JSON-RPC messages); response bodies stream through so
//! SSE / streamable-HTTP work.
use crate::{
    config::RunArgs,
    cookies::{self, Cookie},
    devtools::relay::Relay,
    expiry::{
        detect::{self, Observed},
        login,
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
    sync::{Arc, Mutex},
};
use tokio::net::TcpListener;
use url::Url;

type BoxErr = Box<dyn std::error::Error + Send + Sync>;
type RespBody = BoxBody<Bytes, BoxErr>;

/// Cap on a buffered request body; larger ones are rejected rather than held in memory.
/// shortcut: 16 MiB request-body cap to keep retry-once simple; raise if a target needs big uploads.
const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

/// Shared state cloned into every request handler.
struct State {
    args: RunArgs,
    target: Url,
    /// Origin of the target, e.g. "https://app.example.org".
    target_origin: String,
    /// Host[:port] of the target, for cross-host redirect detection.
    target_host: String,
    local_url: String,
    secret: String,
    jar: Arc<Mutex<Jar>>,
    client: reqwest::Client,
    /// `--fetch-in-browser`: the browser makes the requests, and the jar stays empty.
    relay: Option<Arc<Relay>>,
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
    relay: Option<Arc<Relay>>,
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

        secret: secret.clone(),
        jar: Arc::new(Mutex::new(Jar::new(seed))),
        client,
        relay,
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
    // The per-run secret from --token-env, on every request.
    let auth = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());
    if !token_ok(auth, &state.secret) {
        return Some(full(
            StatusCode::FORBIDDEN,
            "ssoxy: missing or wrong token: send the value of the --token-env variable in \
             Authorization, as `Bearer <token>`, `<scheme> <token>` or the Basic auth password\n",
        ));
    }
    None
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
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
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
    if let Some(relay) = &state.relay {
        let url = format!("{}{}", state.target_origin, path_q);
        return Ok(relay_request(
            &state,
            relay,
            method.as_str(),
            &url,
            upstream_headers,
            &collected,
            client_accepts_json,
        )
        .await);
    }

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
            // Fast path: a normal response streams straight through.
            return Ok(build_streaming_response(&state, resp));
        }

        // Buffer this (error or redirect) response so we can inspect it and maybe retry.
        let resp_headers = resp.headers().clone();
        let body = resp.bytes().await.unwrap_or_default();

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
            // Confirmed expired: answer 401 and keep running, so the next call re-reads cookies.
            return Ok(expired(&state));
        }

        // Not expired: an ordinary 401/403/redirect/html. Return it, with rewrites applied.
        return Ok(build_buffered_response(&state, status, &resp_headers, body));
    }
}

/// Answers 401 for an expired session, opens the login page once, and keeps running.
fn expired(state: &State) -> Response<RespBody> {
    let login_url = state
        .args
        .login_url
        .clone()
        .unwrap_or_else(|| state.target.clone());
    let opened = login::open_once(
        &state.target,
        &login_url,
        state.args.state_dir.as_deref(),
        login::Opener::for_run(&state.args),
    );
    eprintln!(
        "ssoxy: session for {} expired: log in in your browser{}, then retry",
        state.target_origin,
        if opened { " (opened for you)" } else { "" }
    );
    full(
        StatusCode::UNAUTHORIZED,
        "ssoxy: upstream session expired; log in in your browser and retry\n",
    )
}

/// `--fetch-in-browser`: the browser's tab makes the request. It sets `Origin`, `Referer` and
/// the cookies itself and ignores those headers from a script, and it has already decoded the
/// body and followed any redirect.
async fn relay_request(
    state: &State,
    relay: &Relay,
    method: &str,
    url: &str,
    mut headers: header::HeaderMap,
    body: &[u8],
    client_accepts_json: bool,
) -> Response<RespBody> {
    headers.remove(header::ORIGIN);
    headers.remove(header::REFERER);
    let pairs = headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect();
    let fetched = match relay.fetch(method, url, pairs, body).await {
        Ok(f) => f,
        Err(e) if e.is::<cookies::NoCookies>() => {
            eprintln!("ssoxy: {e}");
            return expired(state);
        }
        Err(e) => {
            return full(
                StatusCode::BAD_GATEWAY,
                &format!("ssoxy: the browser could not make the request: {e:#}\n"),
            );
        }
    };
    let mut map = header::HeaderMap::new();
    for (k, v) in &fetched.headers {
        if let (Ok(k), Ok(v)) = (
            header::HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) && k != header::CONTENT_ENCODING
        {
            map.append(k, v);
        }
    }
    let content_type = map.get(header::CONTENT_TYPE).and_then(|h| h.to_str().ok());
    // A redirect the browser followed to another host is a login bounce, as with a 3xx.
    let observed = Observed {
        status: if fetched.redirected {
            302
        } else {
            fetched.status
        },
        location: fetched.redirected.then_some(fetched.url.as_str()),
        content_type,
        client_accepts_json,
        target_host: &state.target_host,
    };
    if detect::is_expired(&observed) {
        return expired(state);
    }
    let Ok(status) = StatusCode::from_u16(fetched.status) else {
        return full(
            StatusCode::BAD_GATEWAY,
            "ssoxy: the browser returned no HTTP status\n",
        );
    };
    build_buffered_response(state, status, &map, fetched.body)
}

impl State {
    fn target_url_for(&self, path_q: &str) -> Url {
        // target_origin + path for cookie selection; falls back to the bare target.
        Url::parse(&format!("{}{}", self.target_origin, path_q))
            .unwrap_or_else(|_| self.target.clone())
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
    h.remove(header::AUTHORIZATION); // the per-run secret; the site only gets the cookies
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
        if name == header::LOCATION
            && let Ok(loc) = value.to_str()
        {
            let rewritten = loc.replace(&state.target_origin, &state.local_url);
            if let Ok(v) = HeaderValue::from_str(&rewritten) {
                dst.insert(header::LOCATION, v);
            }
            continue;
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
    tokio::task::spawn_blocking(move || cookies::load_for(&target, &args).map(|f| f.cookies))
        .await
        .context("cookie re-read task panicked")?
}

#[cfg(test)]
mod tests {
    use super::token_ok;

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
