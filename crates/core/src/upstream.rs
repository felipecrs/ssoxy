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

    /// Try to recover a possibly-expired session before the proxy retries once, returning whether a
    /// retry is worth attempting. Cookie-replay re-reads the browser (Chromium writes cookies to
    /// disk lazily, so a session just refreshed can take a moment to appear); the default does
    /// nothing, which suits a backend that always proxies through a live browser.
    fn refresh(&self) -> impl Future<Output = bool> + Send {
        async { false }
    }

    /// Open `login_url` so the user can re-authenticate (core dedupes the call). The default opens
    /// the system's default browser; a backend with its own browser profile opens that instead.
    fn open_login(&self, login_url: &url::Url) {
        let _ = open::that(login_url.as_str());
    }
}

/// How long a successful or failed [`CookieReplayUpstream::refresh`] is reused before another is
/// allowed, so a burst of auth failures shares one browser read instead of each starting its own.
const REFRESH_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(3);

/// The least time between two desktop notices of a failed refresh. While a failure lasts the proxy
/// retries past every [`REFRESH_COOLDOWN`], and each attempt still prints its line to stderr.
const FAILURE_NOTICE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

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
    last_refresh: tokio::sync::Mutex<Option<(std::time::Instant, bool)>>,
    /// When a failed refresh last went to the desktop (see [`FAILURE_NOTICE_EVERY`]).
    failure_noticed: Mutex<Option<std::time::Instant>>,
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
            failure_noticed: Mutex::new(None),
        })
    }

    /// Say why a refresh failed. A logged-out session is left to the proxy's expiry notice, which
    /// opens the login page. Anything else (a locked keychain, a dialog to allow, a browser to quit)
    /// also needs the user, so it goes to the desktop too, at most once a minute.
    fn refresh_failed(&self, e: &anyhow::Error) {
        let site = &self.target_origin;
        eprintln!("ssoxy: could not re-read the session for {site}: {e:#}");
        if !e.is::<NoCookies>()
            && due(
                &mut self.failure_noticed.lock().unwrap(),
                FAILURE_NOTICE_EVERY,
            )
        {
            notify::desktop(
                "failed",
                &format!(
                    "could not re-read the session for {site}: {}",
                    notify::first_line(e)
                ),
            );
        }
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

    async fn refresh(&self) -> bool {
        // Single-flight + a short cooldown. The proxy calls this on every auth failure; with a
        // browser-driven source each call launches a browser and may pop an Allow dialog, so a
        // burst of concurrent or rapid failures must not each start one. The mutex serializes the
        // reads, and within the cooldown later callers reuse the last outcome instead of re-reading.
        let mut last = self.last_refresh.lock().await;
        if let Some((when, outcome)) = *last
            && when.elapsed() < REFRESH_COOLDOWN
        {
            return outcome;
        }
        // Record the attempt before the read, while still holding the guard. If the request that
        // triggered this refresh is cancelled mid-read (hyper drops the handler ~13 ms after the
        // client hangs up), the guard is released but this entry stays, so the next failure within
        // the cooldown reuses it instead of starting a second browser read and a second Allow
        // dialog. The cancelled read keeps running to completion detached; its result is discarded.
        *last = Some((std::time::Instant::now(), false));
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
                true
            }
            Ok(Err(e)) => {
                self.refresh_failed(&e);
                false
            }
            Err(e) => {
                eprintln!("ssoxy: re-reading the session stopped unexpectedly: {e}");
                false
            }
        };
        *last = Some((std::time::Instant::now(), outcome));
        outcome
    }

    fn open_login(&self, login_url: &Url) {
        self.source.open_login(login_url);
    }
}

/// Whether a rate-limited event may happen now, at most once per `every`; records it if so.
fn due(last: &mut Option<std::time::Instant>, every: std::time::Duration) -> bool {
    if last.is_some_and(|at| at.elapsed() < every) {
        return false;
    }
    *last = Some(std::time::Instant::now());
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_failure_notice_goes_out_at_most_once_per_period() {
        let mut last = None;
        assert!(
            due(&mut last, Duration::from_secs(60)),
            "the first one goes out"
        );
        assert!(
            !due(&mut last, Duration::from_secs(60)),
            "a second within the period does not"
        );
        last = Some(Instant::now() - Duration::from_secs(61));
        assert!(
            due(&mut last, Duration::from_secs(60)),
            "one past the period does"
        );
    }

    struct Failing(fn() -> anyhow::Error);

    impl CookieSource for Failing {
        fn load(&self, _: &Url) -> Result<crate::cookie::Found> {
            Err((self.0)())
        }
    }

    #[tokio::test]
    async fn a_failed_refresh_is_noticed_unless_the_session_is_just_logged_out() {
        let target = Url::parse("https://app.test/").unwrap();
        let upstream = |e| CookieReplayUpstream::new(target.clone(), vec![], Arc::new(Failing(e)));
        let locked = upstream(|| anyhow::anyhow!("unlock the keychain")).unwrap();
        assert!(!locked.refresh().await);
        assert!(locked.failure_noticed.lock().unwrap().is_some());
        let logged_out = upstream(|| NoCookies("log in".into()).into()).unwrap();
        assert!(!logged_out.refresh().await);
        assert!(
            logged_out.failure_noticed.lock().unwrap().is_none(),
            "the expiry notice covers it"
        );
    }
}
