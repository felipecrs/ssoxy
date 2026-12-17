//! How a proxied request is fulfilled.
//!
//! Every method reads cookies and replays them with a normal HTTP client: [`CookieReplayUpstream`],
//! fed by the method's [`CookieSource`]. Core's proxy loop is generic over [`Upstream`] so its tests
//! can stand in for the site (a status, a broken body, a slow sign-in) without a server.
use crate::{
    cookie::{Cookie, CookieSource, NoCookies, REREAD_AFTER},
    expiry::login::{self, SignIn},
    jar::Jar,
    notify,
    takeover::Declined,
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
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use url::Url;

pub type BoxErr = Box<dyn std::error::Error + Send + Sync>;
pub type RespBody = BoxBody<Bytes, BoxErr>;

/// A reqwest client builder that also uses the Windows and macOS system proxy.
pub fn http_client() -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder();
    // The Windows and macOS system proxy, with the bypass rules reqwest's `system-proxy` skips.
    // TODO: remove once the hyper-util that reqwest uses has https://github.com/hyperium/hyper-util/pull/349 (macOS bypass list), https://github.com/hyperium/hyper-util/pull/280 (Windows `<local>` and loopback, keeping 0.1.21's `10.*` wildcards), macOS simple host names and loopback, Windows' per-protocol `ProxyServer` (one upstream issue drafted for these three), and `ALL_PROXY` over the system proxy (another upstream issue drafted); the owner files both.
    #[cfg(any(target_os = "macos", windows))]
    let builder = match crate::sysproxy::system() {
        Some(proxy) => builder.proxy(proxy),
        None => builder,
    };
    builder
}

/// [`http_client`] that follows no redirect, for an endpoint that answers where it is: a redirect
/// (to `http`, or to an address on this machine's network) is the caller's to see, not to follow.
pub fn http_client_no_redirect() -> reqwest::ClientBuilder {
    http_client().redirect(reqwest::redirect::Policy::none())
}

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

/// One upstream response. `body` streams: core buffers none of it except about 64 KiB of a JSON
/// 401, which never reaches the child, to see whether Grafana asks to rotate its token. A retry
/// drops the body and sends the request again. `headers` may still carry `Set-Cookie`; core strips
/// it from the child's view.
pub struct UpstreamResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: RespBody,
}

/// How a proxied request is fulfilled: [`CookieReplayUpstream`], or a test's fake.
pub trait Upstream: Send + Sync + 'static {
    /// Fulfill one proxied request.
    fn send(&self, req: UpstreamRequest) -> impl Future<Output = Result<UpstreamResponse>> + Send;

    /// Try to recover a possibly-expired session before the proxy retries once. Cookie-replay
    /// re-reads the browser (Chromium writes cookies to disk lazily, so a session just refreshed
    /// can take a moment to appear); the default does nothing and calls the session logged out.
    /// `sent` is when the failed request went out: a session read before then is one it already
    /// used.
    fn refresh(&self, sent: Instant) -> impl Future<Output = Refresh> + Send {
        let _ = sent;
        async { Refresh::LoggedOut }
    }

    /// Open `login_url` so the user can re-authenticate (core dedupes the call). The default opens
    /// the system's default browser; a backend with its own browser profile opens that instead.
    fn open_login(&self, login_url: &url::Url) {
        let _ = crate::browser::open_default(login_url);
    }

    /// How the user signs in, for the sign-in dialog. The default opens the system's browser.
    fn sign_in(&self) -> SignIn {
        SignIn::default()
    }

    /// Re-read the session now, after the user said in the sign-in dialog that they signed in.
    /// The default has nothing to read and calls it renewed.
    fn reread(&self) -> impl Future<Output = Refresh> + Send {
        async { Refresh::Renewed }
    }

    /// The least time between two reads of the session ([`CookieSource::reread_after`]): more than
    /// [`REREAD_AFTER`] where a read costs the user something.
    fn reread_after(&self) -> Duration {
        REREAD_AFTER
    }

    /// Whether a read of the session shows and starts nothing ([`CookieSource::reads_silently`]).
    fn reads_silently(&self) -> bool {
        false
    }

    /// How many times [`refresh`](Self::refresh) and [`reread`](Self::reread) have read the
    /// session, to tell a read from an outcome they reused.
    fn reads(&self) -> u64 {
        0
    }

    /// What to add to an expired session's answer when the session read holds no cookie that
    /// looks like a login ([`crate::cookie::anonymous_note`]).
    fn anonymous(&self) -> Option<String> {
        None
    }

    /// What the user does, when the last read failed because ssoxy can't use the extension it
    /// reads through ([`crate::cookie::NotConnected`]): the user's to fix, and no sign-in.
    fn unreachable(&self) -> Option<String> {
        None
    }
}

/// What [`Upstream::refresh`] found, which decides what the proxy does about an expired session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// The session was read again: retry the request.
    Renewed,
    /// The session is logged out: the user must log in, so the proxy opens the login page.
    LoggedOut,
    /// As `LoggedOut`, but by the last read, made before the request went out and reused until the
    /// next one in `.0`: a login since then shows only from that read on.
    Stale(Duration),
    /// Reading it failed for another reason (a locked keychain, a dialog to allow, a browser to
    /// quit), which the login page would not fix. Holds the error's first line, which names the
    /// fix.
    Failed(String),
    /// The read needed the screen and the user said no ([`Declined`]); holds why.
    Declined(String),
}

/// Core's built-in [`Upstream`]: replay cookies from a [`CookieSource`] through a normal HTTP
/// client. Shared by every cookie-extracting method; the method differs only in the source.
#[derive(Clone)]
pub struct CookieReplayUpstream {
    target: Url,
    /// `scheme://host[:port]` of the target, with no trailing slash.
    target_origin: String,
    jar: Arc<Mutex<Jar>>,
    client: reqwest::Client,
    source: Arc<dyn CookieSource>,
    /// Single-flight gate for [`refresh`](Self::refresh): the time and outcome of the last one.
    last_refresh: Arc<tokio::sync::Mutex<Option<(Instant, Refresh)>>>,
    /// What the source gave last.
    seen: Arc<Mutex<Seen>>,
    /// Where the sign-in lock is: the folder named, or `state` in ssoxy's data folder.
    state_dir: Option<PathBuf>,
    /// `--quiet`: a read that works prints nothing.
    quiet: bool,
    /// `--sapisid-origin`: the web app whose signed session header the requests carry.
    sapisid_origin: Option<String>,
    /// The session had no cookie to sign with, and the user was told once.
    unsigned_said: Arc<std::sync::atomic::AtomicBool>,
    /// How many reads [`Self::read`] has started.
    reads: Arc<std::sync::atomic::AtomicU64>,
}

impl CookieReplayUpstream {
    /// `seed` is the cookies read at startup; `source` re-reads them after an auth failure.
    pub fn new(target: Url, seed: Vec<Cookie>, source: Arc<dyn CookieSource>) -> Result<Self> {
        let target_origin = target.origin().ascii_serialization();
        let client = http_client()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building upstream HTTP client")?;
        // The startup read counts: it may have cost an Allow dialog or the keyboard too. No cookies
        // means it found the user logged out (run starts the command anyway).
        let startup = if seed.is_empty() {
            Refresh::LoggedOut
        } else {
            Refresh::Renewed
        };
        Ok(Self {
            target,
            target_origin,
            seen: Arc::new(Mutex::new(Seen {
                cookies: seed.clone(),
                failure: None,
                unreachable: None,
            })),
            jar: Arc::new(Mutex::new(Jar::new(seed))),
            client,
            source,
            last_refresh: Arc::new(tokio::sync::Mutex::new(Some((Instant::now(), startup)))),
            state_dir: None,
            quiet: false,
            sapisid_origin: None,
            unsigned_said: Default::default(),
            reads: Default::default(),
        })
    }

    /// The startup read found the extension it reads through unusable, and what to do about it.
    pub(crate) fn unreachable_at_start(self, ask: String) -> Self {
        self.seen.lock().unwrap().unreachable = Some(ask);
        self
    }

    /// Looks for the sign-in lock in `dir` instead of `state` in ssoxy's data folder.
    pub fn in_state_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.state_dir = dir;
        self
    }

    /// Prints nothing when a read works, as `--quiet` asks: a shim reads on every call.
    pub fn quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    /// Signs requests as the web app at `origin` ([`crate::sapisid`]).
    pub fn sapisid_origin(mut self, origin: Option<String>) -> Self {
        self.sapisid_origin = origin;
        self
    }

    /// The startup read's outcome, when it was not what the seed says: the source's browser was
    /// not running, or, with `None`, ssoxy read nothing at start, so the first request reads.
    pub(crate) async fn started(self, outcome: Option<Refresh>) -> Self {
        *self.last_refresh.lock().await = outcome.map(|o| (Instant::now(), o));
        self
    }
}

/// The double-submit CSRF tokens: a cookie the site sets that its own pages copy into a header on
/// every write. `XSRF-TOKEN` is Angular's and axios' default, which SonarQube and Laravel use, and
/// `csrftoken` is Django's.
pub const DOUBLE_SUBMIT: [(&str, &str); 2] =
    [("XSRF-TOKEN", "x-xsrf-token"), ("csrftoken", "x-csrftoken")];

impl Upstream for CookieReplayUpstream {
    async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
        let url = Url::parse(&format!("{}{}", self.target_origin, req.path_and_query))
            .context("building the upstream URL")?;
        let mut headers = req.headers;
        let cookie_header = {
            let jar = self.jar.lock().unwrap();
            if jar.is_empty() {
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
            // Do on a write what the site's own pages do: copy its token cookie into the header,
            // decoded as Angular and axios decode it. Only a cookie this request carries anyway,
            // so the value goes nowhere the cookie would not.
            if !req.method.is_safe() {
                for (cookie, name) in DOUBLE_SUBMIT {
                    if !headers.contains_key(name)
                        && let Some(v) = jar.value_for(&url, cookie)
                        && let Ok(v) = header::HeaderValue::from_bytes(
                            &percent_encoding::percent_decode_str(&v).collect::<Vec<u8>>(),
                        )
                    {
                        headers.insert(name, v);
                    }
                }
            }
            if let Some(origin) = &self.sapisid_origin {
                // As the app's own page sends it: its origin, and the signed header.
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                if let Some(v) = crate::sapisid::authorization(&jar, &url, origin, now) {
                    headers.insert(header::AUTHORIZATION, v);
                } else if !self
                    .unsigned_said
                    .swap(true, std::sync::atomic::Ordering::Relaxed)
                {
                    // The request goes out unsigned and the site answers 401, which reads as an
                    // expired session: say what is missing, once, without any value.
                    eprintln!(
                        "ssoxy: no SAPISID cookie for {}: the session cannot sign requests for \
                         --sapisid-origin",
                        url.host_str().unwrap_or_default()
                    );
                }
                if let Ok(v) = header::HeaderValue::from_str(origin) {
                    headers.insert(header::ORIGIN, v);
                }
                if let Ok(v) = header::HeaderValue::from_str(&format!("{origin}/")) {
                    headers.insert(header::REFERER, v);
                }
                if !headers.contains_key("x-goog-authuser") {
                    headers.insert("x-goog-authuser", header::HeaderValue::from_static("0"));
                }
            }
            jar.header_for(&url)
        };

        let mut rb = self
            .client
            .request(req.method, url.clone())
            .headers(headers)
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

        Ok(streamed(resp))
    }

    async fn refresh(&self, sent: Instant) -> Refresh {
        let gap = self.source.reread_after();
        // While a sign-in dialog for this site is open, its Continue reads the session. A source
        // whose read costs the user something (the screen, an Allow click) waits for it; another
        // reads as usual, so a sign-in works on the next request even before Continue.
        if gap > REREAD_AFTER && login::signing_in(&self.target, self.state_dir.as_deref()) {
            return Refresh::LoggedOut;
        }
        // Single-flight + a cooldown. The proxy calls this on every auth failure; with a
        // browser-driven source each call launches a browser and may pop an Allow dialog, so a
        // burst of concurrent or rapid failures must not each start one. The mutex serializes the
        // reads, and within the source's gap later callers reuse the last outcome instead.
        let last = Arc::clone(&self.last_refresh).lock_owned().await;
        if let Some((when, outcome)) = &*last
            && let Some(left) = gap.checked_sub(when.elapsed()).filter(|l| !l.is_zero())
        {
            // Cookies read before the request went out are the ones it failed with: resending it
            // would only fail again.
            let outcome = match outcome {
                Refresh::Renewed | Refresh::LoggedOut if *when <= sent => Refresh::Stale(left),
                other => other.clone(),
            };
            // A user who just logged in would otherwise retry in vain until the gap is over. A
            // failed read has another fix, printed beside it.
            if matches!(outcome, Refresh::LoggedOut | Refresh::Stale(_)) && gap > REREAD_AFTER {
                eprintln!(
                    "ssoxy: this method reads the session for {} at most once every {}s; log in, \
                     then retry in {}s",
                    self.target_origin,
                    gap.as_secs(),
                    left.as_millis().div_ceil(1000)
                );
            }
            return outcome;
        }
        self.read(last, false).await
    }

    fn open_login(&self, login_url: &Url) {
        self.source.open_login(login_url);
    }

    fn sign_in(&self) -> SignIn {
        self.source.sign_in()
    }

    async fn reread(&self) -> Refresh {
        let last = Arc::clone(&self.last_refresh).lock_owned().await;
        self.read(last, true).await
    }

    fn reread_after(&self) -> Duration {
        self.source.reread_after()
    }

    fn reads_silently(&self) -> bool {
        self.source.reads_silently()
    }

    fn reads(&self) -> u64 {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn anonymous(&self) -> Option<String> {
        let seen = self.seen.lock().unwrap();
        let flags = self.source.reports_flags();
        crate::cookie::anonymous_note(&self.target_origin, &seen.cookies, flags)
    }

    fn unreachable(&self) -> Option<String> {
        self.seen.lock().unwrap().unreachable.clone()
    }
}

impl CookieReplayUpstream {
    /// Reads the session and records the outcome in `last`, the gate [`Upstream::refresh`] holds.
    /// With `new_only`, the cookies the source gave last count as logged out: the user said they
    /// signed in, and a browser can take a while to save that where the source reads.
    async fn read(
        &self,
        mut last: tokio::sync::OwnedMutexGuard<Option<(Instant, Refresh)>>,
        new_only: bool,
    ) -> Refresh {
        // The read runs in a task of its own that records its outcome, holding the gate until it
        // has. If the request that triggered it is cancelled mid-read (hyper drops the handler
        // once the client hangs up), the read still finishes, and the next caller waits for it and
        // reuses its real outcome instead of starting a second browser read and Allow dialog.
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (source, target) = (self.source.clone(), self.target.clone());
        let (jar, origin) = (self.jar.clone(), self.target_origin.clone());
        let (seen, quiet) = (self.seen.clone(), self.quiet);
        let read = tokio::spawn(async move {
            let outcome = read_session(source, target, &jar, &seen, new_only, &origin, quiet).await;
            *last = Some((Instant::now(), outcome.clone()));
            outcome
        });
        read.await.unwrap_or_else(|e| {
            Refresh::Failed(format!("re-reading the session stopped unexpectedly: {e}"))
        })
    }
}

/// `resp` as an [`UpstreamResponse`] whose body streams through.
pub(crate) fn streamed(resp: reqwest::Response) -> UpstreamResponse {
    let status = resp.status();
    let headers = resp.headers().clone();
    let stream = resp
        .bytes_stream()
        .map(|r| r.map(Frame::data).map_err(|e| -> BoxErr { Box::new(e) }));
    UpstreamResponse {
        status,
        headers,
        body: BodyExt::boxed(StreamBody::new(stream)),
    }
}

/// What ssoxy prints after reading the session again: that it did, and the note of ADR 0053 when
/// none of the cookies looks like a login.
fn reread_lines(found: &crate::cookie::Found, origin: &str, flags: bool) -> Vec<String> {
    let (from, n) = (&found.profile, found.cookies.len());
    let read =
        format!("ssoxy: re-read the session for {origin} from {from} ({n} cookies), retrying");
    let note = crate::cookie::anonymous_note(origin, &found.cookies, flags);
    [read]
        .into_iter()
        .chain(note.map(|n| format!("ssoxy: {n}")))
        .collect()
}

/// What a [`CookieSource`] gave last.
struct Seen {
    /// The cookies of the last read that worked. A read after the user signed in must find others.
    cookies: Vec<Cookie>,
    /// Why the reads since then failed, printed once: a client that retries, or `serve`'s sign-in
    /// page, reads every few seconds.
    failure: Option<String>,
    /// What to do when the last read failed for want of the extension
    /// ([`crate::cookie::NotConnected`]).
    unreachable: Option<String>,
}

/// Reads the session from `source` again and reseeds `jar` with it. `seen` holds what the source
/// gave last; with `new_only`, getting the same again counts as logged out. `quiet` says nothing
/// when it works.
async fn read_session(
    source: Arc<dyn CookieSource>,
    target: Url,
    jar: &Mutex<Jar>,
    seen: &Mutex<Seen>,
    new_only: bool,
    origin: &str,
    quiet: bool,
) -> Refresh {
    let flags = source.reports_flags();
    match tokio::task::spawn_blocking(move || source.load(&target)).await {
        Ok(Ok(found)) => {
            let mut seen = seen.lock().unwrap();
            seen.failure = None;
            seen.unreachable = None;
            if new_only && found.cookies == seen.cookies {
                eprintln!("ssoxy: the browser still holds the session for {origin} that expired");
                return Refresh::LoggedOut;
            }
            seen.cookies.clone_from(&found.cookies);
            drop(seen);
            let lines = reread_lines(&found, origin, flags);
            jar.lock().unwrap().reseed(found.cookies);
            if !quiet {
                for line in lines {
                    eprintln!("{line}");
                }
            }
            Refresh::Renewed
        }
        Ok(Err(e)) => {
            let why = format!("could not re-read the session for {origin}: {e:#}");
            let mut seen = seen.lock().unwrap();
            let down = e.downcast_ref::<crate::cookie::NotConnected>();
            seen.unreachable = down.map(|n| n.ask.clone());
            if seen.failure.as_ref() != Some(&why) {
                eprintln!("ssoxy: {why}");
                seen.failure = Some(why);
            }
            drop(seen);
            if e.is::<NoCookies>() {
                Refresh::LoggedOut
            } else if e.is::<Declined>() {
                Refresh::Declined(e.to_string())
            } else if let Some(down) = down {
                // Not the source's own words, which hold a path: the 401 and the notification say
                // what to do, and stderr (printed above) why.
                Refresh::Failed(down.ask.clone())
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
        forget_startup(&locked).await;
        assert_eq!(
            locked.refresh(Instant::now()).await,
            Refresh::Failed("unlock the keychain".into())
        );
        let logged_out = upstream(|| NoCookies("log in".into()).into()).unwrap();
        forget_startup(&logged_out).await;
        assert_eq!(logged_out.refresh(Instant::now()).await, Refresh::LoggedOut);
        // Kept, so the same failure on the next read is not printed again.
        let failure = logged_out.seen.lock().unwrap().failure.clone();
        assert!(failure.is_some_and(|f| f.ends_with(": log in")));
    }

    /// A read that can't use the extension says what to do, even for a command that stopped for
    /// it at the start: its 401 and its notification hold no path or OS text, which are on stderr.
    #[tokio::test]
    async fn a_read_the_extension_cannot_serve_says_what_to_do_not_what_the_os_said() {
        let target = Url::parse("https://app.test/").unwrap();
        let upstream = CookieReplayUpstream::new(
            target,
            vec![],
            Arc::new(Failing(|| {
                crate::cookie::NotConnected {
                    why: "read /home/someone/.ssoxy/host.sock (os error 13)".into(),
                    ask: "Run ssoxy as the user who runs the browser".into(),
                    stops: true,
                }
                .into()
            })),
        )
        .unwrap();
        forget_startup(&upstream).await;
        assert_eq!(
            upstream.refresh(Instant::now()).await,
            Refresh::Failed("Run ssoxy as the user who runs the browser".into())
        );
        assert_eq!(
            upstream.unreachable().as_deref(),
            Some("Run ssoxy as the user who runs the browser")
        );
    }

    #[tokio::test]
    async fn while_signing_in_only_a_read_that_costs_the_user_waits_for_continue() {
        let slow = Counting::new(Duration::ZERO);
        let upstream = upstream_on("https://app.test/", &slow);
        forget_startup(&upstream).await;
        let target = Url::parse("https://app.test/").unwrap();
        let quick = CookieReplayUpstream::new(
            target,
            vec![],
            Arc::new(Failing(|| anyhow::anyhow!("read"))),
        )
        .unwrap();
        forget_startup(&quick).await;
        login::set_guiding(true);
        assert_eq!(upstream.refresh(Instant::now()).await, Refresh::LoggedOut);
        assert_eq!(slow.reads(), 0, "left to Continue");
        assert_eq!(
            quick.refresh(Instant::now()).await,
            Refresh::Failed("read".into())
        );
        login::set_guiding(false);
        assert_eq!(upstream.refresh(Instant::now()).await, Refresh::Renewed);
        assert_eq!(slow.reads(), 1);
        // Another wrapper's dialog for the site holds the read back too.
        let dir = tempfile::tempdir().unwrap();
        let upstream = upstream.in_state_dir(Some(dir.path().to_owned()));
        forget_startup(&upstream).await;
        let site = Url::parse("https://app.test/").unwrap();
        let login::Start::Here(held) = login::start(&site, Some(dir.path())) else {
            panic!("nothing else holds the site");
        };
        assert_eq!(upstream.refresh(Instant::now()).await, Refresh::LoggedOut);
        assert_eq!(slow.reads(), 1, "left to the other wrapper's Continue");
        drop(held);
        assert_eq!(upstream.refresh(Instant::now()).await, Refresh::Renewed);
        assert_eq!(slow.reads(), 2);
    }

    /// As if ssoxy had started longer ago than any source's gap, so the next refresh reads.
    async fn forget_startup(upstream: &CookieReplayUpstream) {
        *upstream.last_refresh.lock().await = None;
    }

    /// A source that counts its reads, takes `delay` for each, finds the session `sid=<reads>`, and
    /// wants its reads a minute apart, like the capture method.
    fn sid(target: &Url, value: &str) -> Cookie {
        Cookie {
            name: "sid".into(),
            value: value.into(),
            domain: target.host_str().unwrap().into(),
            path: "/".into(),
            secure: false,
            http_only: true,
            expires: None,
            partition_key: None,
        }
    }

    /// A browser whose `sid` cookie the test sets.
    struct Sid(Mutex<&'static str>);

    impl CookieSource for Sid {
        fn load(&self, target: &Url) -> Result<crate::cookie::Found> {
            Ok(crate::cookie::Found {
                warnings: Vec::new(),
                profile: "test".into(),
                cookies: vec![sid(target, &self.0.lock().unwrap())],
            })
        }
    }

    #[tokio::test]
    async fn continue_wants_other_cookies_than_the_ones_that_expired() {
        let target = Url::parse("https://app.test/").unwrap();
        let browser = Arc::new(Sid(Mutex::new("old")));
        let upstream =
            CookieReplayUpstream::new(target.clone(), vec![sid(&target, "old")], browser.clone())
                .unwrap();
        assert_eq!(upstream.reread().await, Refresh::LoggedOut);
        *browser.0.lock().unwrap() = "new";
        assert_eq!(upstream.reread().await, Refresh::Renewed);
        assert_eq!(
            upstream.jar.lock().unwrap().header_for(&target).as_deref(),
            Some("sid=new")
        );
    }

    #[test]
    fn a_re_read_says_when_it_found_no_login() {
        let target = Url::parse("https://app.test/").unwrap();
        let tracker = Cookie {
            name: "_ga".into(),
            http_only: false,
            ..sid(&target, "x")
        };
        let found = |cookies| crate::cookie::Found {
            warnings: Vec::new(),
            profile: "Brave, profile Default".into(),
            cookies,
        };
        let lines = reread_lines(&found(vec![tracker]), "https://app.test", true);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(
            lines[0],
            "ssoxy: re-read the session for https://app.test from Brave, profile Default (1 cookies), retrying"
        );
        assert!(
            lines[1].starts_with("ssoxy: None of the 1 cookie(s)"),
            "{lines:?}"
        );
        // A login among them, or no flags to judge by: the one line it always was.
        assert_eq!(
            reread_lines(&found(vec![sid(&target, "x")]), "https://app.test", true).len(),
            1
        );
        assert_eq!(
            reread_lines(&found(vec![]), "https://app.test", true).len(),
            1
        );
    }

    #[tokio::test]
    async fn the_upstream_says_when_what_it_holds_is_no_login() {
        let target = Url::parse("https://app.test/").unwrap();
        let tracker = Cookie {
            name: "_ga".into(),
            http_only: false,
            ..sid(&target, "x")
        };
        let browser = Arc::new(Sid(Mutex::new("signed-in")));
        let upstream =
            CookieReplayUpstream::new(target.clone(), vec![tracker], browser.clone()).unwrap();
        let note = upstream.anonymous().expect("only a tracker in the jar");
        assert!(note.contains("None of the 1 cookie(s)"), "{note}");
        // The user signs in, and the next read finds a session: nothing to say any more.
        assert_eq!(upstream.reread().await, Refresh::Renewed);
        assert_eq!(upstream.anonymous(), None);
    }

    struct Counting {
        reads: std::sync::atomic::AtomicUsize,
        delay: Duration,
    }

    impl Counting {
        fn new(delay: Duration) -> Arc<Self> {
            Arc::new(Self {
                reads: Default::default(),
                delay,
            })
        }

        fn reads(&self) -> usize {
            self.reads.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl CookieSource for Counting {
        fn load(&self, target: &Url) -> Result<crate::cookie::Found> {
            let n = self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            std::thread::sleep(self.delay);
            Ok(crate::cookie::Found {
                warnings: Vec::new(),
                profile: "test".into(),
                cookies: vec![sid(target, &n.to_string())],
            })
        }

        fn reread_after(&self) -> Duration {
            Duration::from_secs(60)
        }
    }

    fn upstream_on(target: &str, source: &Arc<Counting>) -> CookieReplayUpstream {
        let source: Arc<dyn CookieSource> = source.clone();
        CookieReplayUpstream::new(Url::parse(target).unwrap(), vec![], source).unwrap()
    }

    /// Like `upstream_on`, but started logged in with `session=1`: with an empty jar the upstream
    /// answers 401 without going out.
    fn seeded_on(target: &str, source: &Arc<Counting>) -> CookieReplayUpstream {
        let target = Url::parse(target).unwrap();
        let session = Cookie {
            name: "session".into(),
            value: "1".into(),
            domain: target.host_str().unwrap().into(),
            path: "/".into(),
            secure: false,
            http_only: false,
            expires: None,
            partition_key: None,
        };
        let source: Arc<dyn CookieSource> = source.clone();
        CookieReplayUpstream::new(target, vec![session], source).unwrap()
    }

    /// The fake site's answer to `GET path`, through `upstream`.
    async fn get(upstream: &CookieReplayUpstream, path: &str) -> Bytes {
        let req = UpstreamRequest {
            method: Method::GET,
            path_and_query: path.into(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
        };
        let resp = upstream.send(req).await.unwrap();
        resp.body.collect().await.unwrap().to_bytes()
    }

    /// The `Cookie` header the fake site got for `GET path`.
    async fn cookie_at(upstream: &CookieReplayUpstream, path: &str) -> String {
        let v: serde_json::Value = serde_json::from_slice(&get(upstream, path).await).unwrap();
        v["cookie"].as_str().unwrap().to_owned()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_refresh_whose_caller_hangs_up_still_counts() {
        let source = Counting::new(Duration::from_millis(400));
        let upstream = upstream_on("https://app.test/", &source);
        forget_startup(&upstream).await;
        let sent = Instant::now();
        // The request that started the read is cancelled, as when its client hangs up.
        let cancelled =
            tokio::time::timeout(Duration::from_millis(50), upstream.refresh(sent)).await;
        assert!(cancelled.is_err(), "the read should still be running");
        // The next caller waits for that read and gets its outcome, not a made-up logout.
        assert_eq!(upstream.refresh(sent).await, Refresh::Renewed);
        assert_eq!(
            source.reads(),
            1,
            "the second caller must reuse the first read"
        );
    }

    #[tokio::test]
    async fn reads_are_the_source_s_gap_apart_from_the_startup_read_on() {
        let source = Counting::new(Duration::ZERO);
        // No seed: the startup read found the user logged out, and that outcome stands for now.
        // It is stale for a request sent after it, which learns when the next read is.
        let logged_out = upstream_on("https://app.test/", &source);
        let stale =
            |r, secs: u64| matches!(r, Refresh::Stale(left) if left.as_secs().abs_diff(secs) <= 1);
        assert!(stale(logged_out.refresh(Instant::now()).await, 60));
        let before = Instant::now();
        let upstream = seeded_on("https://app.test/", &source);
        // A request sent before the last read retries with what it read...
        assert_eq!(upstream.refresh(before).await, Refresh::Renewed);
        // ...and one sent after it already failed with that, so it does not go out again.
        assert!(stale(upstream.refresh(Instant::now()).await, 60));
        assert_eq!(source.reads(), 0, "read again right after the startup read");
        // Past core's default 3 s but within the source's minute: the last outcome stands.
        let ago = |secs| {
            Instant::now()
                .checked_sub(Duration::from_secs(secs))
                .unwrap()
        };
        *upstream.last_refresh.lock().await = Some((ago(10), Refresh::LoggedOut));
        assert!(stale(upstream.refresh(Instant::now()).await, 50));
        // A logged-out read made after the request went out is no older than its cookies.
        *upstream.last_refresh.lock().await = Some((Instant::now(), Refresh::LoggedOut));
        assert_eq!(upstream.refresh(before).await, Refresh::LoggedOut);
        assert_eq!(source.reads(), 0, "read again within the source's minute");
        *upstream.last_refresh.lock().await = Some((ago(61), Refresh::LoggedOut));
        assert_eq!(upstream.refresh(Instant::now()).await, Refresh::Renewed);
        assert_eq!(source.reads(), 1);
    }

    #[tokio::test]
    async fn a_refresh_sends_the_session_it_read() {
        let up = crate::testkit::start();
        let upstream = upstream_on(&up.origin(), &Counting::new(Duration::ZERO));
        // Logged out at startup: the 401 has no body, so nothing reached the echo.
        assert!(get(&upstream, "/echo").await.is_empty());
        forget_startup(&upstream).await;
        assert_eq!(upstream.refresh(Instant::now()).await, Refresh::Renewed);
        assert_eq!(cookie_at(&upstream, "/echo").await, "sid=1");
    }

    /// The CSRF headers the fake site got for `method /echo`, sent through an upstream whose
    /// browser has the `(name, value, path)` cookies, with `headers` from the client.
    async fn csrf_sent(
        cookies: &[(&str, &str, &str)],
        method: Method,
        headers: &[(&'static str, &'static str)],
    ) -> serde_json::Value {
        let up = crate::testkit::start();
        let target = Url::parse(&up.origin()).unwrap();
        let seed = cookies
            .iter()
            .map(|&(name, value, path)| Cookie {
                name: name.into(),
                value: value.into(),
                domain: target.host_str().unwrap().into(),
                path: path.into(),
                secure: false,
                http_only: false,
                expires: None,
                partition_key: None,
            })
            .collect();
        let source: Arc<dyn CookieSource> = Counting::new(Duration::ZERO);
        let upstream = CookieReplayUpstream::new(target, seed, source).unwrap();
        let req = UpstreamRequest {
            method,
            path_and_query: "/echo".into(),
            headers: headers
                .iter()
                .map(|&(k, v)| (k.parse().unwrap(), v.parse().unwrap()))
                .collect(),
            body: Bytes::new(),
        };
        let body = upstream.send(req).await.unwrap().body;
        let echo: serde_json::Value =
            serde_json::from_slice(&body.collect().await.unwrap().to_bytes()).unwrap();
        echo["csrf"].clone()
    }

    #[tokio::test]
    async fn a_write_copies_the_site_s_csrf_cookie_into_its_header() {
        use serde_json::json;
        // Decoded as Angular and axios decode it, and only a cookie the request carries: Django's
        // here is scoped to another path.
        let both = [("XSRF-TOKEN", "a%3Db", "/"), ("csrftoken", "dj", "/admin")];
        assert_eq!(
            csrf_sent(&both, Method::POST, &[]).await,
            json!({"x-xsrf-token": "a=b"})
        );
        let django = [("csrftoken", "dj", "/")];
        assert_eq!(
            csrf_sent(&django, Method::POST, &[]).await,
            json!({"x-csrftoken": "dj"})
        );
        // Never on a read, and never over the client's own.
        assert_eq!(csrf_sent(&both, Method::GET, &[]).await, json!({}));
        let mine = [("x-xsrf-token", "mine")];
        assert_eq!(
            csrf_sent(&both, Method::POST, &mine).await,
            json!({"x-xsrf-token": "mine"})
        );
    }

    /// An upstream that signs as `https://app.example.org`, with a session that holds `cookies`;
    /// the fake site it talks to goes with it.
    fn signing(cookies: &[(&str, &str)]) -> (crate::testkit::FakeUpstream, CookieReplayUpstream) {
        let up = crate::testkit::start();
        let target = Url::parse(&up.origin()).unwrap();
        let seed = cookies
            .iter()
            .map(|&(name, value)| Cookie {
                name: name.into(),
                value: value.into(),
                domain: target.host_str().unwrap().into(),
                path: "/".into(),
                secure: false,
                http_only: false,
                expires: None,
                partition_key: None,
            })
            .collect();
        let source: Arc<dyn CookieSource> = Counting::new(Duration::ZERO);
        let upstream = CookieReplayUpstream::new(target, seed, source)
            .unwrap()
            .sapisid_origin(Some("https://app.example.org".into()));
        (up, upstream)
    }

    /// What the site saw of one request that carries `headers`.
    async fn echo_of(
        upstream: &CookieReplayUpstream,
        headers: &[(&'static str, &'static str)],
    ) -> serde_json::Value {
        let req = UpstreamRequest {
            method: Method::GET,
            path_and_query: "/echo".into(),
            headers: headers
                .iter()
                .map(|&(k, v)| (k.parse().unwrap(), v.parse().unwrap()))
                .collect(),
            body: Bytes::new(),
        };
        let body = upstream.send(req).await.unwrap().body;
        serde_json::from_slice(&body.collect().await.unwrap().to_bytes()).unwrap()
    }

    async fn signed_echo(
        cookies: &[(&str, &str)],
        headers: &[(&'static str, &'static str)],
    ) -> serde_json::Value {
        let (_site, upstream) = signing(cookies);
        echo_of(&upstream, headers).await
    }

    #[tokio::test]
    async fn sapisid_origin_signs_the_request_as_that_web_app() {
        let echo = signed_echo(&[("SAPISID", "s3cret-cookie")], &[]).await;
        let auth = echo["authorization"].as_str().unwrap();
        assert!(auth.starts_with("SAPISIDHASH "), "{auth}");
        // The hash, never the cookie it came from, goes to the command's request.
        assert!(!auth.contains("s3cret-cookie"), "{auth}");
        assert_eq!(echo["origin"], "https://app.example.org");
        assert_eq!(echo["referer"], "https://app.example.org/");
    }

    #[tokio::test]
    async fn the_signed_request_names_the_first_account_unless_it_names_one() {
        let session = [("SAPISID", "abc")];
        assert_eq!(signed_echo(&session, &[]).await["authuser"], "0");
        let second = [("x-goog-authuser", "1")];
        assert_eq!(signed_echo(&session, &second).await["authuser"], "1");
    }

    #[tokio::test]
    async fn a_session_that_cannot_sign_still_sends_the_request_without_the_header() {
        // The site answers 401, which the proxy takes for an expired session as it always has.
        let echo = signed_echo(&[("SID", "abc")], &[]).await;
        assert_eq!(echo["authorization"], "");
        assert_eq!(echo["origin"], "https://app.example.org");
    }

    #[tokio::test]
    async fn the_missing_cookie_is_reported_once_per_run_and_never_for_a_session_that_signs() {
        let (_site, unsigned) = signing(&[("SID", "abc")]);
        let said = || {
            unsigned
                .unsigned_said
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        assert!(!said());
        echo_of(&unsigned, &[]).await;
        assert!(said());
        // The second request finds it said already: nothing more is printed.
        echo_of(&unsigned, &[]).await;
        assert!(said());
        let (_site, signed) = signing(&[("SAPISID", "abc")]);
        echo_of(&signed, &[]).await;
        assert!(
            !signed
                .unsigned_said
                .load(std::sync::atomic::Ordering::Relaxed)
        );
    }

    #[tokio::test]
    async fn a_set_cookie_without_a_path_applies_under_the_url_that_set_it() {
        let up = crate::testkit::start();
        let upstream = seeded_on(&up.origin(), &Counting::new(Duration::ZERO));
        get(&upstream, "/scope/set").await;
        assert!(
            cookie_at(&upstream, "/scope/echo")
                .await
                .contains("scoped=1")
        );
        let root = cookie_at(&upstream, "/echo").await;
        assert!(
            !root.contains("scoped"),
            "sent outside its default path: {root}"
        );
    }
}
