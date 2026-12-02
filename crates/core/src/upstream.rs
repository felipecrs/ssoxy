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
    time::Duration,
};
use tokio::time::Instant;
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

/// How long a [`CookieReplayUpstream::refresh`] that read the session again is reused before another
/// is allowed, so a burst of auth failures shares one browser read instead of each starting its own.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(3);

/// How long one that failed is reused. A read can cost the user an "Allow remote debugging?" dialog
/// or the keyboard and screen for a few seconds, and nothing changes until they act (unlock the
/// keychain, allow the dialog), so a client retrying in a loop must not set off a read each time.
/// One that found the user logged out waits [`CookieSource::reread_logged_out_after`] instead. The
/// login page opens at most once a minute too.
pub const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(60);

/// Core's built-in [`Upstream`]: replay cookies from a [`CookieSource`] through a normal HTTP
/// client. Shared by every cookie-extracting method; the method differs only in the source.
pub struct CookieReplayUpstream {
    target: Url,
    /// `scheme://host[:port]` of the target, with no trailing slash.
    target_origin: String,
    jar: Arc<Mutex<Jar>>,
    client: reqwest::Client,
    source: Arc<dyn CookieSource>,
    /// Single-flight gate for [`refresh`](Self::refresh): the time and outcome of the last one.
    last_refresh: Arc<tokio::sync::Mutex<Option<(Instant, Refresh)>>>,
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
            jar: Arc::new(Mutex::new(Jar::new(seed))),
            client,
            source,
            last_refresh: Arc::default(),
        })
    }
}

impl Upstream for CookieReplayUpstream {
    async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
        let url = Url::parse(&format!("{}{}", self.target_origin, req.path_and_query))
            .context("building the upstream URL")?;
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
            jar.header_for(&url)
        };

        let mut rb = self
            .client
            .request(req.method, url.clone())
            .headers(req.headers)
            .body(req.body);
        if let Some(c) = cookie_header {
            rb = rb.header(header::COOKIE, c);
        }
        let resp = rb.send().await.context("upstream request failed")?;

        // Capture every Set-Cookie into the jar so session changes persist; core strips them from
        // the child's view. They are stored against the URL that set them, so one without a `Path`
        // gets that URL's directory as its default path (RFC 6265 section 5.1.4).
        {
            let mut jar = self.jar.lock().unwrap();
            for v in resp.headers().get_all(header::SET_COOKIE) {
                if let Ok(sc) = v.to_str() {
                    jar.store_set_cookie(&url, sc);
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
        // Single-flight + a cooldown. The proxy calls this on every auth failure; with a
        // browser-driven source each call launches a browser and may pop an Allow dialog, so a
        // burst of concurrent or rapid failures must not each start one. The mutex serializes the
        // reads, and within the cooldown later callers reuse the last outcome instead of re-reading.
        let mut last = Arc::clone(&self.last_refresh).lock_owned().await;
        if let Some((when, outcome)) = &*last {
            let reuse = match outcome {
                Refresh::Renewed => REFRESH_COOLDOWN,
                Refresh::LoggedOut => self.source.reread_logged_out_after(),
                Refresh::Failed(_) => RETRY_AFTER_FAILURE,
            };
            if when.elapsed() < reuse {
                return outcome.clone();
            }
        }
        // The read runs in a task of its own that records its outcome, holding the gate until it
        // has. If the request that triggered it is cancelled mid-read (hyper drops the handler
        // once the client hangs up), the read still finishes, and the next caller waits for it and
        // reuses its real outcome instead of starting a second browser read and Allow dialog.
        let (source, target) = (self.source.clone(), self.target.clone());
        let (jar, origin) = (self.jar.clone(), self.target_origin.clone());
        let read = tokio::spawn(async move {
            let outcome = read_session(source, target, &jar, &origin).await;
            *last = Some((Instant::now(), outcome.clone()));
            outcome
        });
        read.await.unwrap_or_else(|e| {
            Refresh::Failed(format!("re-reading the session stopped unexpectedly: {e}"))
        })
    }

    fn open_login(&self, login_url: &Url) {
        self.source.open_login(login_url);
    }
}

/// Reads the session from `source` again and reseeds `jar` with it.
async fn read_session(
    source: Arc<dyn CookieSource>,
    target: Url,
    jar: &Mutex<Jar>,
    origin: &str,
) -> Refresh {
    match tokio::task::spawn_blocking(move || source.load(&target)).await {
        Ok(Ok(found)) => {
            let n = found.cookies.len();
            jar.lock().unwrap().reseed(found.cookies);
            eprintln!("ssoxy: re-read the session for {origin} ({n} cookies), retrying");
            Refresh::Renewed
        }
        Ok(Err(e)) => {
            eprintln!("ssoxy: could not re-read the session for {origin}: {e:#}");
            if e.is::<NoCookies>() {
                Refresh::LoggedOut
            } else {
                Refresh::Failed(notify::first_line(&e))
            }
        }
        Err(e) => Refresh::Failed(format!("re-reading the session stopped unexpectedly: {e}")),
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

    /// A source that counts its reads, takes `delay` for each, and finds a session only when
    /// `logged_in`.
    struct Counting {
        reads: std::sync::atomic::AtomicUsize,
        delay: Duration,
        logged_in: bool,
    }

    impl Counting {
        fn new(delay: Duration, logged_in: bool) -> Arc<Self> {
            Arc::new(Self {
                reads: Default::default(),
                delay,
                logged_in,
            })
        }

        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl CookieSource for Counting {
        fn load(&self, _: &Url) -> Result<crate::cookie::Found> {
            self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::thread::sleep(self.delay);
            if !self.logged_in {
                return Err(NoCookies("log in".into()).into());
            }
            Ok(crate::cookie::Found {
                profile: "test".into(),
                cookies: vec![],
            })
        }

        // A read as costly as DevTools', so a logged-out result is reused for the full minute.
        fn reread_logged_out_after(&self) -> Duration {
            RETRY_AFTER_FAILURE
        }
    }

    fn upstream_on(target: &str, source: &Arc<Counting>) -> CookieReplayUpstream {
        let source: Arc<dyn CookieSource> = source.clone();
        CookieReplayUpstream::new(Url::parse(target).unwrap(), vec![], source).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refresh_whose_caller_hangs_up_still_counts() {
        let source = Counting::new(Duration::from_millis(400), true);
        let upstream = upstream_on("https://app.test/", &source);
        // The request that started the read is cancelled, as when its client hangs up.
        let cancelled = tokio::time::timeout(Duration::from_millis(50), upstream.refresh()).await;
        assert!(cancelled.is_err(), "the read should still be running");
        // The next caller waits for that read and gets its outcome, not a made-up logout.
        assert_eq!(upstream.refresh().await, Refresh::Renewed);
        assert_eq!(
            source.reads(),
            1,
            "the second caller must reuse the first read"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_logged_out_session_is_read_again_only_after_a_minute() {
        let source = Counting::new(Duration::ZERO, false);
        let upstream = upstream_on("https://app.test/", &source);
        assert_eq!(upstream.refresh().await, Refresh::LoggedOut);
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(upstream.refresh().await, Refresh::LoggedOut);
        assert_eq!(
            source.reads(),
            1,
            "a retry loop must not read the browser each time"
        );
        tokio::time::advance(RETRY_AFTER_FAILURE).await;
        assert_eq!(upstream.refresh().await, Refresh::LoggedOut);
        assert_eq!(source.reads(), 2);
    }

    #[tokio::test]
    async fn a_set_cookie_without_a_path_applies_under_the_url_that_set_it() {
        let up = crate::testkit::start();
        let target = Url::parse(&up.origin()).unwrap();
        // A session to send: with an empty jar the upstream answers 401 without going out.
        let session = crate::cookie::Cookie {
            name: "session".into(),
            value: "1".into(),
            domain: target.host_str().unwrap().into(),
            path: "/".into(),
            secure: false,
            http_only: false,
            expires: None,
            partition_key: None,
        };
        let source: Arc<dyn CookieSource> = Counting::new(Duration::ZERO, true);
        let upstream = CookieReplayUpstream::new(target, vec![session], source).unwrap();
        let get = |path: &str| UpstreamRequest {
            method: Method::GET,
            path_and_query: path.into(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
        };
        let cookie_at = |path| {
            let req = get(path);
            let upstream = &upstream;
            async move {
                let resp = upstream.send(req).await.unwrap();
                let body = resp.body.collect().await.unwrap().to_bytes();
                let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
                v["cookie"].as_str().unwrap().to_owned()
            }
        };
        upstream.send(get("/scope/set")).await.unwrap();
        assert!(cookie_at("/scope/echo").await.contains("scoped=1"));
        let root = cookie_at("/echo").await;
        assert!(
            !root.contains("scoped"),
            "sent outside its default path: {root}"
        );
    }
}
