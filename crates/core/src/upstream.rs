//! The method seam: how a proxied request is fulfilled.
//!
//! Core's proxy loop is generic over [`Upstream`]. Cookie-replay methods (read cookies, send them
//! with a normal HTTP client) reuse the built-in [`CookieReplayUpstream`], fed by a
//! [`CookieSource`]. Methods that proxy through the browser itself implement [`Upstream`] directly.
use crate::{
    cookie::{Cookie, CookieSource, NoCookies},
    jar::Jar,
    notify,
};
use anyhow::{Context, Result};
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::{BodyExt, StreamBody, combinators::BoxBody};
use hyper::{
    Method, StatusCode,
    body::Frame,
    header::{self, HeaderMap},
};
use std::{
    future::Future,
    sync::{Arc, Mutex},
};
use url::Url;

pub type BoxErr = Box<dyn std::error::Error + Send + Sync>;
pub type RespBody = BoxBody<Bytes, BoxErr>;

/// One request to fulfill upstream. Headers are already sanitized by core (hop-by-hop, `Host`, the
/// client's `Origin`/`Cookie`/`Authorization` removed; the target `Origin`/`Referer` and the XHR
/// header set). `path_and_query` is appended to the target origin.
#[derive(Clone)]
pub struct UpstreamRequest {
    pub method: Method,
    pub path_and_query: String,
    pub headers: HeaderMap,
    pub body: Bytes,
}

/// One upstream response. `body` streams; core buffers it only when the response looks like an
/// expired session (to inspect and maybe retry). `headers` may still carry `Set-Cookie`; core
/// strips it from the child's view.
pub struct UpstreamResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: RespBody,
}

/// How a proxied request is fulfilled. Core's proxy loop is generic over this.
pub trait Upstream: Send + Sync + 'static {
    /// Fulfill one proxied request.
    fn send(&self, req: UpstreamRequest) -> impl Future<Output = Result<UpstreamResponse>> + Send;

    /// Try to recover a possibly-expired session before the proxy retries once. Cookie-replay
    /// re-reads the browser (Chromium writes cookies to disk lazily, so a session just refreshed
    /// can take a moment to appear); the default does nothing and calls the session logged out,
    /// which suits a backend that always proxies through a live browser.
    fn refresh(&self) -> impl Future<Output = Refresh> + Send {
        async { Refresh::LoggedOut }
    }

    /// Open `login_url` so the user can re-authenticate (core dedupes the call). The default opens
    /// the system's default browser; a backend with its own browser profile opens that instead.
    fn open_login(&self, login_url: &url::Url) {
        let _ = open::that(login_url.as_str());
    }
}

/// What [`Upstream::refresh`] found, which decides what the proxy does about an expired session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// The session was read again: retry the request.
    Renewed,
    /// The session is logged out: the user must log in, so the proxy opens the login page.
    LoggedOut,
    /// Reading it failed for another reason (a locked keychain, a dialog to allow, a browser to
    /// quit), which the login page would not fix. Holds the error's first line, which names the fix.
    Failed(String),
}

/// How long a successful or failed [`CookieReplayUpstream::refresh`] is reused before another is
/// allowed, so a burst of auth failures shares one browser read instead of each starting its own.
const REFRESH_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(3);

/// Core's built-in [`Upstream`]: replay cookies from a [`CookieSource`] through a normal HTTP
/// client. Shared by every cookie-extracting method; the method differs only in the source.
pub struct CookieReplayUpstream {
    target: Url,
    /// `scheme://host[:port]` of the target, with no trailing slash.
    target_origin: String,
    jar: Mutex<Jar>,
    client: reqwest::Client,
    source: Arc<dyn CookieSource>,
    /// Single-flight gate for [`refresh`](Self::refresh): the time and outcome of the last one.
    last_refresh: tokio::sync::Mutex<Option<(std::time::Instant, Refresh)>>,
}

impl CookieReplayUpstream {
    /// `seed` is the cookies read at startup; `source` re-reads them after an auth failure.
    pub fn new(target: Url, seed: Vec<Cookie>, source: Arc<dyn CookieSource>) -> Result<Self> {
        let target_origin = target.origin().ascii_serialization();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building upstream HTTP client")?;
        Ok(Self {
            target,
            target_origin,
            jar: Mutex::new(Jar::new(seed)),
            client,
            source,
            last_refresh: tokio::sync::Mutex::new(None),
        })
    }

    fn target_url_for(&self, path_q: &str) -> Url {
        // target_origin + path for cookie selection; falls back to the bare target.
        Url::parse(&format!("{}{}", self.target_origin, path_q))
            .unwrap_or_else(|_| self.target.clone())
    }
}

impl Upstream for CookieReplayUpstream {
    async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
        let upstream_url = format!("{}{}", self.target_origin, req.path_and_query);
        let cookie_header = {
            let jar = self.jar.lock().unwrap();
            if jar.names().is_empty() {
                // No session yet (ssoxy started logged out) or every cookie expired. Never go out
                // without one: some sites answer anonymous calls with 200. The 401 sends the proxy
                // down its expiry path: read the session again and retry, or ask for a login.
                return Ok(UpstreamResponse {
                    status: StatusCode::UNAUTHORIZED,
                    headers: HeaderMap::new(),
                    body: BodyExt::boxed(
                        http_body_util::Empty::new().map_err(|e| -> BoxErr { match e {} }),
                    ),
                });
            }
            jar.header_for(&self.target_url_for(&req.path_and_query))
        };

        let mut rb = self
            .client
            .request(req.method, &upstream_url)
            .headers(req.headers)
            .body(req.body);
        if let Some(c) = cookie_header {
            rb = rb.header(header::COOKIE, c);
        }
        let resp = rb.send().await.context("upstream request failed")?;

        // Capture every Set-Cookie into the jar so session changes persist; core strips them from
        // the child's view.
        {
            let mut jar = self.jar.lock().unwrap();
            for v in resp.headers().get_all(header::SET_COOKIE) {
                if let Ok(sc) = v.to_str() {
                    jar.store_set_cookie(&self.target, sc);
                }
            }
        }

        let status = resp.status();
        let headers = resp.headers().clone();
        let stream = resp
            .bytes_stream()
            .map(|r| r.map(Frame::data).map_err(|e| -> BoxErr { Box::new(e) }));
        Ok(UpstreamResponse {
            status,
            headers,
            body: BodyExt::boxed(StreamBody::new(stream)),
        })
    }

    async fn refresh(&self) -> Refresh {
        // Single-flight + a short cooldown. The proxy calls this on every auth failure; with a
        // browser-driven source each call launches a browser and may pop an Allow dialog, so a
        // burst of concurrent or rapid failures must not each start one. The mutex serializes the
        // reads, and within the cooldown later callers reuse the last outcome instead of re-reading.
        let mut last = self.last_refresh.lock().await;
        if let Some((when, outcome)) = &*last
            && when.elapsed() < REFRESH_COOLDOWN
        {
            return outcome.clone();
        }
        // Record the attempt before the read, while still holding the guard. If the request that
        // triggered this refresh is cancelled mid-read (hyper drops the handler ~13 ms after the
        // client hangs up), the guard is released but this entry stays, so the next failure within
        // the cooldown reuses it instead of starting a second browser read and a second Allow
        // dialog. The cancelled read keeps running to completion detached; its result is discarded.
        *last = Some((std::time::Instant::now(), Refresh::LoggedOut));
        let source = self.source.clone();
        let target = self.target.clone();
        let outcome = match tokio::task::spawn_blocking(move || source.load(&target)).await {
            Ok(Ok(found)) => {
                let names = {
                    let mut jar = self.jar.lock().unwrap();
                    jar.reseed(found.cookies);
                    jar.names()
                };
                log::info!(
                    "re-read browser cookies ({} present), retrying",
                    names.len()
                );
                Refresh::Renewed
            }
            Ok(Err(e)) => {
                eprintln!(
                    "ssoxy: could not re-read the session for {}: {e:#}",
                    self.target_origin
                );
                if e.is::<NoCookies>() {
                    Refresh::LoggedOut
                } else {
                    Refresh::Failed(notify::first_line(&e))
                }
            }
            Err(e) => Refresh::Failed(format!("re-reading the session stopped unexpectedly: {e}")),
        };
        *last = Some((std::time::Instant::now(), outcome.clone()));
        outcome
    }

    fn open_login(&self, login_url: &Url) {
        self.source.open_login(login_url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Failing(fn() -> anyhow::Error);

    impl CookieSource for Failing {
        fn load(&self, _: &Url) -> Result<crate::cookie::Found> {
            Err((self.0)())
        }
    }

    #[tokio::test]
    async fn a_refresh_tells_a_logged_out_session_from_another_failure() {
        let target = Url::parse("https://app.test/").unwrap();
        let upstream = |e| CookieReplayUpstream::new(target.clone(), vec![], Arc::new(Failing(e)));
        let locked = upstream(|| anyhow::anyhow!("unlock the keychain\nthe details")).unwrap();
        assert_eq!(
            locked.refresh().await,
            Refresh::Failed("unlock the keychain".into())
        );
        let logged_out = upstream(|| NoCookies("log in".into()).into()).unwrap();
        assert_eq!(logged_out.refresh().await, Refresh::LoggedOut);
    }
}
