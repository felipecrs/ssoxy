//! Loopback reverse proxy. OWNER: proxy worker (lead).
//!
//! Server side is hyper. How each request is fulfilled is the [`Upstream`] seam: core buffers the
//! request body so it can retry once, runs the security and expiry checks, rewrites headers and
//! `Location`, strips `Set-Cookie` from the child's view, and streams response bodies through so
//! SSE / streamable-HTTP work. The cookie-replay backend lives behind the seam, so a method that
//! proxies through the browser plugs in without touching this loop.
use crate::{
    config::RunArgs,
    expiry::{
        detect::{self, Observed},
        login,
    },
    notify,
    upstream::{BoxErr, Refresh, RespBody, Upstream, UpstreamRequest},
};
use anyhow::{Context, Result};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response, StatusCode,
    body::Incoming,
    header::{self, HeaderValue},
    service::service_fn,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::{net::SocketAddr, sync::Arc};
use tokio::net::TcpListener;
use url::Url;

/// Cap on a buffered request body; larger ones are rejected rather than held in memory.
/// shortcut: 16 MiB request-body cap to keep retry-once simple; raise if a target needs big uploads.
const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

/// Shared state cloned into every request handler.
struct State<U> {
    args: RunArgs,
    target: Url,
    /// Origin of the target, e.g. "https://app.example.org".
    target_origin: String,
    /// Host[:port] of the target, for cross-host redirect detection.
    target_host: String,
    local_url: String,
    secret: String,
    upstream: U,
}

pub struct Proxy {
    pub port: u16,
    pub secret: String,
    _task: tokio::task::JoinHandle<()>,
}

/// Bind 127.0.0.1:args.port, spawn the accept loop, return once listening.
pub async fn start<U: Upstream>(args: &RunArgs, upstream: U, secret: String) -> Result<Proxy> {
    let target = args.target.clone();
    let target_origin = origin_of(&target);
    let target_host = host_of(&target);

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
        upstream,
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

/// Host[:port] of the target for cross-host redirect detection. Keeps an explicit non-default port
/// and drops a default one, the same shape `expiry::detect::redirect_host` derives from a Location,
/// so a same-host redirect to the default port (e.g. an `http://` upstream on :80) is not mistaken
/// for a cross-host SSO bounce.
fn host_of(u: &Url) -> String {
    match (u.host_str(), u.port()) {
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
fn security_reject<U>(state: &State<U>, req: &Request<Incoming>) -> Option<Response<RespBody>> {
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

async fn handle<U: Upstream>(
    state: Arc<State<U>>,
    req: Request<Incoming>,
) -> Result<Response<RespBody>, BoxErr> {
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

    // One request template, built once and cloned per attempt. Headers are sanitized here; the
    // upstream backend adds whatever it needs (the cookie-replay backend adds the Cookie header).
    let request = UpstreamRequest {
        method,
        path_and_query: path_q,
        headers: build_upstream_headers(&state, &parts.headers),
        body: collected,
    };

    let mut attempt = 0u8;
    loop {
        let resp = match state.upstream.send(request.clone()).await {
            Ok(r) => r,
            Err(e) => {
                return Ok(full(
                    StatusCode::BAD_GATEWAY,
                    &format!("ssoxy: upstream request failed: {e:#}\n"),
                ));
            }
        };

        let status = resp.status;
        let location = resp
            .headers
            .get(header::LOCATION)
            .and_then(|h| h.to_str().ok())
            .map(|s| s.to_string());
        let content_type = resp
            .headers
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
            return Ok(build_response(&state, status, &resp.headers, resp.body));
        }

        // Buffer this (error or redirect) response so we can inspect it and maybe retry.
        let resp_headers = resp.headers.clone();
        let body = resp
            .body
            .collect()
            .await
            .map(|c| c.to_bytes())
            .unwrap_or_default();

        let observed = Observed {
            status: status.as_u16(),
            location: location.as_deref(),
            content_type: content_type.as_deref(),
            client_accepts_json,
            target_host: &state.target_host,
        };

        if detect::is_expired(&observed) {
            // The upstream backend re-reads its session once before we give up.
            let refreshed = if attempt == 0 {
                state.upstream.refresh().await
            } else {
                Refresh::LoggedOut
            };
            match refreshed {
                Refresh::Renewed => {
                    attempt += 1;
                    continue;
                }
                // Something other than the login stands in the way (the source printed it in
                // full): say so, and leave the login page shut. Once a minute across wrappers,
                // like the expiry notice below.
                Refresh::Failed(why) => {
                    let msg = format!(
                        "could not re-read the session for {}: {why}",
                        state.target_origin
                    );
                    if login::claim(&state.target, state.args.state_dir.as_deref(), "failed") {
                        notify::desktop("failed", &msg);
                    }
                    return Ok(full(
                        StatusCode::UNAUTHORIZED,
                        &format!("ssoxy: the upstream session expired, and ssoxy {msg}\n"),
                    ));
                }
                Refresh::LoggedOut => {}
            }
            // Confirmed expired: answer 401 and keep running, so the next call re-reads cookies.
            let login_url = state
                .args
                .login_url
                .clone()
                .unwrap_or_else(|| state.target.clone());
            let opened = login::open_once(
                &state.target,
                state.args.state_dir.as_deref(),
                state.args.no_open,
                || state.upstream.open_login(&login_url),
            );
            let msg = format!(
                "session for {} expired: log in in your browser{}, then retry",
                state.target_origin,
                if opened { " (opened for you)" } else { "" }
            );
            // Only the wrapper that won the login dedupe notifies, so one expiry is one
            // notification however many requests and wrappers hit it.
            if opened {
                notify::tell("needs you to log in", &msg);
            } else {
                eprintln!("ssoxy: {msg}");
            }
            return Ok(full(
                StatusCode::UNAUTHORIZED,
                "ssoxy: upstream session expired; log in in your browser and retry\n",
            ));
        }

        // Not expired: an ordinary 401/403/redirect/html. Return it, with rewrites applied.
        return Ok(build_buffered_response(&state, status, &resp_headers, body));
    }
}

/// Headers forwarded upstream: inbound minus hop-by-hop/host/auth, plus Origin/Referer/XHR rewrites.
fn build_upstream_headers<U>(state: &State<U>, inbound: &header::HeaderMap) -> header::HeaderMap {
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

/// Copy response headers to the child, dropping `Set-Cookie` (the child never sees the site's
/// cookies; the upstream backend already captured them) and rewriting any `Location` that points at
/// the target back to the local proxy URL.
fn response_headers<U>(state: &State<U>, src: &header::HeaderMap, dst: &mut header::HeaderMap) {
    for (name, value) in src.iter() {
        if name == header::SET_COOKIE {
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

/// Stream an upstream body straight through to the child (the fast path).
fn build_response<U>(
    state: &State<U>,
    status: StatusCode,
    headers: &header::HeaderMap,
    body: RespBody,
) -> Response<RespBody> {
    let mut builder = Response::builder().status(status);
    if let Some(h) = builder.headers_mut() {
        response_headers(state, headers, h);
    }
    builder.body(body).unwrap()
}

/// Return a body that was buffered for inspection (error / redirect responses).
fn build_buffered_response<U>(
    state: &State<U>,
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

#[cfg(test)]
mod tests {
    use super::{host_of, token_ok};

    /// Answers every request 401 (expired), so the proxy asks it to refresh.
    struct Expired {
        refresh: crate::upstream::Refresh,
        logins: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl crate::upstream::Upstream for Expired {
        async fn send(
            &self,
            _: crate::upstream::UpstreamRequest,
        ) -> anyhow::Result<crate::upstream::UpstreamResponse> {
            use http_body_util::BodyExt;
            Ok(crate::upstream::UpstreamResponse {
                status: hyper::StatusCode::UNAUTHORIZED,
                headers: hyper::HeaderMap::new(),
                body: http_body_util::Full::new(bytes::Bytes::new())
                    .map_err(|e| -> crate::upstream::BoxErr { Box::new(e) })
                    .boxed(),
            })
        }

        async fn refresh(&self) -> crate::upstream::Refresh {
            self.refresh.clone()
        }

        fn open_login(&self, _: &url::Url) {
            self.logins
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// One request through a real proxy whose upstream is expired and refreshes to `refresh`:
    /// the status and body the command gets, and how many login pages were opened.
    async fn expired_request(refresh: crate::upstream::Refresh) -> (u16, String, usize) {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().to_str().unwrap();
        let cli = Cli::try_parse_from([
            "t",
            "http://app.test",
            "--token-env",
            "T",
            "--state-dir",
            state,
            "--",
            "x",
        ])
        .unwrap();
        let logins = std::sync::Arc::default();
        let upstream = Expired {
            refresh,
            logins: std::sync::Arc::clone(&logins),
        };
        let proxy = super::start(&cli.run, upstream, "s3cret".into())
            .await
            .unwrap();
        let resp = reqwest::Client::new()
            .get(format!("http://127.0.0.1:{}/data", proxy.port))
            .bearer_auth("s3cret")
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let body = resp.text().await.unwrap();
        (
            status,
            body,
            logins.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    #[tokio::test]
    async fn only_a_logged_out_session_opens_the_login_page() {
        use crate::upstream::Refresh;
        let (status, body, logins) =
            expired_request(Refresh::Failed("unlock the keychain".into())).await;
        assert_eq!(status, 401);
        assert!(body.contains("unlock the keychain"), "{body}");
        assert_eq!(logins, 0, "logging in would not fix a locked keychain");
        let (status, body, logins) = expired_request(Refresh::LoggedOut).await;
        assert_eq!(status, 401);
        assert!(body.contains("log in"), "{body}");
        assert_eq!(logins, 1);
    }

    #[test]
    fn host_of_drops_the_default_port() {
        use url::Url;
        // A default-port target compares equal to a same-host redirect (which carries no port), so
        // the bounce is not mistaken for a cross-host SSO redirect and the session is not falsely
        // expired.
        assert_eq!(
            host_of(&Url::parse("https://app.example.com/").unwrap()),
            "app.example.com"
        );
        assert_eq!(
            host_of(&Url::parse("http://app.example.com/").unwrap()),
            "app.example.com"
        );
        // A non-default port is kept, so a redirect to a different port still counts as cross-host.
        assert_eq!(
            host_of(&Url::parse("https://app.example.com:8443/").unwrap()),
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
