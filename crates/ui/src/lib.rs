//! ssoxy, screen method (experimental): drive the browser's address bar and read the response body
//! back (off the clipboard on Windows and macOS, over AT-SPI on Linux), never touching the cookie
//! store. See docs/adr/0006-screen-automation.md.
//!
//! The method is a prototype for Windows, macOS and Linux (Wayland). It types `view-source:<url>`
//! and reads the body back: on Windows and macOS it copies the body with the browser's own
//! select-all and copy and reads it off the clipboard (Chrome does not expose the page body to UI
//! Automation; see `screen::windows`), and on Linux it reads the page over AT-SPI (see
//! `screen::linux`). It steals keyboard focus while it runs and is GET-only, so it is marked
//! experimental.
//!
//! [`ScreenUpstream`] plugs [`screen::fetch`] into core's [`Upstream`] seam: each proxied GET is
//! fetched through the browser and its validated body returned. Only GET is possible, since the
//! address bar sends no method, headers or body.
pub mod screen;

pub use screen::ScreenOptions;

use anyhow::{Result, anyhow};
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    Method, StatusCode,
    header::{self, HeaderMap, HeaderValue},
};
use screen::hands;
use ssoxy_core::expiry::login::{self, SignIn};
use ssoxy_core::notify;
use ssoxy_core::takeover::{self, Declined, Interrupted};
use ssoxy_core::upstream::{BoxErr, RespBody, Upstream, UpstreamRequest, UpstreamResponse};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// How long the screen stays idle before ssoxy reports the reads so far done and announces the next
/// one again. An agent's tool calls come seconds apart; announcing (and counting down before) each
/// read would make every call slower and pop a notification per call.
const QUIET: Duration = Duration::from_secs(10);

/// The screen method as a core [`Upstream`]. Each request is one GET driven through the browser;
/// the body is read back (off the clipboard, or over AT-SPI on Linux) and validated as JSON before
/// it is trusted.
pub struct ScreenUpstream {
    target_origin: String,
    opts: ScreenOptions,
    /// One request at a time: attach mode types into the focused window and reads a single window,
    /// so two in flight would interleave keystrokes and read each other's page. It also holds the
    /// tally a done report needs after the reads stop.
    gate: Arc<tokio::sync::Mutex<Takeover>>,
    /// Where the sign-in lock is: `--state-dir`, or the cache dir.
    state_dir: Option<PathBuf>,
}

impl ScreenUpstream {
    pub fn new(target: &Url, opts: ScreenOptions, state_dir: Option<PathBuf>) -> Self {
        Self {
            target_origin: target.origin().ascii_serialization(),
            opts,
            gate: Arc::default(),
            state_dir,
        }
    }

    /// What the heads-up and the done report name: the target and the browser.
    fn site(&self) -> String {
        format!("{} in {}", self.target_origin, self.opts.browser.name())
    }

    /// What the question before a run of reads says ssoxy-ui does with the screen.
    fn takeover(&self) -> String {
        let (site, browser) = (&self.target_origin, self.opts.browser.name());
        if self.opts.launch {
            format!(
                "To read {site}, ssoxy-ui will open a {browser} window and type into it, a few \
                 seconds per page. Don't type or click until it says it's done."
            )
        } else {
            format!(
                "To read {site}, ssoxy-ui will type into the {browser} window in front, a few \
                 seconds per page. After you click Use the screen, click into a {browser} window \
                 within {} seconds, then don't type or click until it says it's done.",
                notify::COUNTDOWN.as_secs()
            )
        }
    }

    /// What the question after the user typed or clicked during a read says Try again does.
    fn again(&self) -> String {
        let (site, browser) = (&self.target_origin, self.opts.browser.name());
        let first = format!(
            "ssoxy-ui stopped typing into {browser} as soon as you used the keyboard or mouse, so \
             its keys would not land in what you were doing."
        );
        if self.opts.launch {
            format!(
                "{first} Try again to read {site}, and don't type or click until it says it's done."
            )
        } else {
            format!(
                "{first} To read {site}, click Try again, click into a {browser} window within {} \
                 seconds, then don't type or click until it says it's done.",
                notify::COUNTDOWN.as_secs()
            )
        }
    }
}

/// The reads since ssoxy last announced it would take the keyboard, so that a run of reads
/// shows one heads-up before and one report after, not one of each per read.
#[derive(Default)]
struct Takeover {
    reads: u32,
    /// Reads that got a body; the rest landed on the login page or failed.
    pages: u32,
    logged_out: u32,
    failed: u32,
    last_error: Option<String>,
    /// Bumped by every read, so the done report a read schedules stands down when another follows.
    seq: u64,
    /// The next read asks for the screen again: the user typed or clicked during a read and did not
    /// choose Try again, or a read landed on the login page, where the user may now be signing in.
    ask_again: bool,
}

impl Takeover {
    /// Record one read's outcome; returns the `seq` its done report waits on.
    fn record(&mut self, fetched: &Result<screen::Fetched>) -> u64 {
        self.reads += 1;
        match fetched {
            Ok(screen::Fetched::Body(_)) => self.pages += 1,
            Ok(screen::Fetched::LoggedOut) => {
                self.logged_out += 1;
                self.ask_again = true;
            }
            Err(e) => {
                self.failed += 1;
                self.last_error = Some(notify::first_line(e));
            }
        }
        self.seq += 1;
        self.seq
    }

    /// The done report for the reads so far, takeaway first, since a notification cuts long text.
    fn report(&self, site: &str) -> String {
        let pages = |n: u32| format!("{n} page{}", if n == 1 { "" } else { "s" });
        let mut outcome = if self.pages == self.reads {
            format!("read {} of {site}", pages(self.pages))
        } else {
            format!("read {} of {} of {site}", self.pages, pages(self.reads))
        };
        if self.logged_out > 0 {
            outcome += &format!("; {} showed the login page", self.logged_out);
        }
        if let Some(e) = &self.last_error {
            outcome += &format!("; {} failed: {e}", self.failed);
        }
        format!("the keyboard and mouse are yours again; {outcome}")
    }

    /// Whether the run of reads ended at `seq`, with no read after it. If so it resets the tally,
    /// so the next read announces itself again.
    fn settle(&mut self, seq: u64) -> bool {
        if self.seq != seq || self.reads == 0 {
            return false;
        }
        *self = Self {
            seq,
            ..Self::default()
        };
        true
    }
}

impl Upstream for ScreenUpstream {
    /// Every request asks to use the screen, and then drives the browser on it.
    fn sends_silently(&self) -> bool {
        false
    }

    async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
        // The address bar can only GET: it sends no method, headers or body.
        if req.method != Method::GET {
            return Ok(text(
                StatusCode::METHOD_NOT_ALLOWED,
                "ssoxy-ui: the screen method can only GET; it drives the address bar, which cannot \
                 POST or set headers",
            ));
        }
        let url = Url::parse(&format!("{}{}", self.target_origin, req.path_and_query))
            .map_err(|e| anyhow!("building the target URL: {e}"))?;
        // Held across the whole browser interaction so requests never interleave. It moves into
        // the blocking task below with the tally and the report, all of which finish even if the
        // request is cancelled meanwhile (hyper drops the handler when the client hangs up): the
        // gate stays shut until the browser is free, and a heads-up always gets its report.
        let mut takeover = Arc::clone(&self.gate).lock_owned().await;
        // The user is signing in through an ssoxy dialog, in the browser the reads type into: there
        // is nothing to read until they click Continue.
        if login::signing_in(&url, self.state_dir.as_deref()) {
            return Ok(logged_out());
        }
        let (opts, site, path) = (self.opts.clone(), self.site(), req.path_and_query);
        let (what, question, again) = (
            format!("read {}", self.target_origin),
            self.takeover(),
            self.again(),
        );
        let (gate, runtime) = (Arc::clone(&self.gate), tokio::runtime::Handle::current());
        let state_dir = self.state_dir.clone();
        // fetch drives the browser and reads the body back; both block, so run it off the async
        // runtime. A logged-out read becomes a 401 so the proxy runs its expiry path (refresh, then
        // open the login page); an unreadable one propagates as an error, which the proxy answers
        // 502 with the message, rather than inventing a body.
        let fetched = tokio::task::spawn_blocking(move || {
            // One ssoxy process on the screen at a time, and a run of reads only once the user
            // agreed: a declined one reads nothing and leaves the tally at zero, so it asks again.
            let _screen = takeover::lock(state_dir.as_deref())?;
            if takeover.reads == 0 || takeover.ask_again {
                let heads_up = format!(
                    "about to type into the browser to read {site}; leave the keyboard and mouse \
                     alone until ssoxy says it is done"
                );
                // In attach mode the user brings the browser to the front once they answered.
                if takeover::consent(&what, &question, &heads_up)? && !opts.launch {
                    std::thread::sleep(notify::COUNTDOWN);
                }
                takeover.ask_again = false;
            }
            // Until the user lets the read finish: Try again counts as their consent.
            let fetched = loop {
                let watch = hands::watch();
                let fetched = screen::fetch(&url, &opts);
                drop(watch);
                match &fetched {
                    Err(e) if e.is::<Interrupted>() => {
                        ssoxy_core::eprintln!("ssoxy: could not read {path}: {e:#}");
                    }
                    _ => break fetched,
                }
                if let Err(declined) = takeover::try_again(&what, &again) {
                    takeover.ask_again = true;
                    return Err(declined.into());
                }
                if !opts.launch {
                    std::thread::sleep(notify::COUNTDOWN);
                }
            };
            if let Err(e) = &fetched {
                ssoxy_core::eprintln!("ssoxy: could not read {path}: {e:#}");
            }
            let seq = takeover.record(&fetched);
            // Held, not sent: it goes out once the screen has been quiet a while, or at exit if
            // the command ends first, which drops the timer.
            notify::hold("is done", takeover.report(&site));
            drop(takeover);
            runtime.spawn(async move {
                tokio::time::sleep(QUIET).await;
                if gate.lock().await.settle(seq) {
                    notify::release();
                }
            });
            fetched
        })
        .await
        .map_err(|e| anyhow!("the screen read task panicked: {e}"))?;
        // Not now: a 503 that says so, rather than the 502 of a read that failed.
        if let Err(e) = &fetched
            && e.is::<Declined>()
        {
            return Ok(text(
                StatusCode::SERVICE_UNAVAILABLE,
                &format!("ssoxy: {e}"),
            ));
        }
        Ok(match fetched? {
            screen::Fetched::Body(body) => json_ok(body),
            screen::Fetched::LoggedOut => logged_out(),
        })
    }

    /// In the browser the reads drive, on the `--user-data-dir` profile if one is set, rather than
    /// the system default browser.
    fn open_login(&self, login_url: &Url) {
        let profile = self.opts.user_data_dir.as_deref();
        ssoxy_core::browser::open(self.opts.browser, login_url, profile);
    }

    /// Continue only closes the dialog: the next read asks for the screen as every run does.
    fn sign_in(&self) -> SignIn {
        SignIn {
            browser: self.opts.browser.name().to_owned(),
            ..SignIn::default()
        }
    }
}

/// A 401 so the proxy runs its expiry path (refresh, then open the login page) instead of passing a
/// login page off as a body.
fn logged_out() -> UpstreamResponse {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    UpstreamResponse {
        status: StatusCode::UNAUTHORIZED,
        headers,
        body: full(Bytes::from_static(
            b"ssoxy-ui: the browser session is logged out",
        )),
    }
}

fn json_ok(body: String) -> UpstreamResponse {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    UpstreamResponse {
        status: StatusCode::OK,
        headers,
        body: full(Bytes::from(body)),
    }
}

fn text(status: StatusCode, msg: &str) -> UpstreamResponse {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    UpstreamResponse {
        status,
        headers,
        body: full(Bytes::from(msg.to_owned())),
    }
}

fn full(body: Bytes) -> RespBody {
    Full::new(body)
        .map_err(|e| -> BoxErr { match e {} })
        .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_of_reads_is_announced_and_reported_once() {
        let mut t = Takeover::default();
        let first = t.record(&Ok(screen::Fetched::Body("{}".into())));
        // Only a tally at zero announces, so later reads go without a heads-up.
        t.record(&Ok(screen::Fetched::LoggedOut));
        let third = t.record(&Err(anyhow!(
            "grant Accessibility to the app\nthat runs ssoxy"
        )));
        assert!(
            !t.settle(first),
            "a later read stands the first report down"
        );
        assert_eq!(
            t.report("S"),
            "the keyboard and mouse are yours again; read 1 of 3 pages of S; 1 showed the login \
             page; 1 failed: grant Accessibility to the app"
        );
        assert!(t.settle(third));
        assert_eq!(t.reads, 0, "so the next read announces itself again");
        let fourth = t.record(&Ok(screen::Fetched::Body("{}".into())));
        assert_eq!(
            t.report("S"),
            "the keyboard and mouse are yours again; read 1 page of S"
        );
        assert!(t.settle(fourth));
    }

    #[test]
    fn a_read_of_the_login_page_asks_before_the_next() {
        let mut t = Takeover::default();
        t.record(&Ok(screen::Fetched::Body("{}".into())));
        assert!(!t.ask_again);
        // The proxy now opens the login page, and the user may sign in in the tab ssoxy types into.
        t.record(&Ok(screen::Fetched::LoggedOut));
        assert!(t.ask_again);
    }

    #[test]
    fn reads_nothing_while_the_user_signs_in_through_a_dialog() {
        let dir = tempfile::tempdir().unwrap();
        let target = Url::parse("http://app.test/").unwrap();
        let login::Start::Here(_dialog) = login::start(&target, Some(dir.path())) else {
            panic!("nothing else signs in to the site");
        };
        // Were the read to go ahead anyway, it would wait here for the screen instead of taking it.
        let screen = takeover::lock(Some(dir.path())).unwrap();
        let opts = ScreenOptions {
            browser: ssoxy_core::config::BrowserKind::Chrome,
            timeout: 1,
            launch: true,
            user_data_dir: None,
        };
        let upstream = ScreenUpstream::new(&target, opts, Some(dir.path().to_owned()));
        // Its every request drives the screen, so a page's requests never reach it.
        assert!(!upstream.sends_silently());
        let req = UpstreamRequest {
            method: Method::GET,
            path_and_query: "/data".into(),
            headers: HeaderMap::new(),
            body: Bytes::new(),
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let sent = rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), upstream.send(req)).await
        });
        let Ok(Ok(resp)) = sent else {
            // Leave the read waiting for the screen until the tests exit.
            std::mem::forget(screen);
            rt.shutdown_background();
            panic!("the read went for the screen");
        };
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    }
}
