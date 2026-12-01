//! ssoxy, screen method (experimental): drive the browser's address bar and read the response body
//! off the clipboard, never touching the cookie store. See docs/adr/0006-screen-automation.md.
//!
//! The method is a prototype for Windows and macOS. It types `view-source:<url>`, copies the body
//! with the browser's own select-all and copy, and reads it off the clipboard (Chrome does not
//! expose the page body to UI Automation; see `screen::windows`). It steals keyboard focus while it
//! runs and is GET-only, so it is marked experimental.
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
use ssoxy_core::notify;
use ssoxy_core::upstream::{BoxErr, RespBody, Upstream, UpstreamRequest, UpstreamResponse};
use std::sync::Arc;
use std::time::Duration;
use url::Url;

/// How long the screen stays idle before ssoxy reports the reads so far done and announces the next
/// one again. An agent's tool calls come seconds apart; announcing (and counting down before) each
/// read would make every call slower and pop a notification per call.
const QUIET: Duration = Duration::from_secs(10);

/// The screen method as a core [`Upstream`]. Each request is one GET driven through the browser;
/// the body is read off the clipboard, validated as JSON before it is trusted.
pub struct ScreenUpstream {
    target_origin: String,
    opts: ScreenOptions,
    /// One request at a time: attach mode types into the focused window and reads a single window,
    /// so two in flight would interleave keystrokes and read each other's page. It also holds the
    /// tally a done report needs after the reads stop.
    gate: Arc<tokio::sync::Mutex<Takeover>>,
}

impl ScreenUpstream {
    pub fn new(target: &Url, opts: ScreenOptions) -> Self {
        Self {
            target_origin: target.origin().ascii_serialization(),
            opts,
            gate: Arc::default(),
        }
    }

    /// What the heads-up and the done report name: the target and the browser.
    fn site(&self) -> String {
        // Debug of a fieldless enum is the variant name: Chrome, Edge, ...
        format!("{} in {:?}", self.target_origin, self.opts.browser)
    }
}

/// The reads since ssoxy last announced it would take the keyboard, so that a run of reads
/// shows one heads-up before and one report after, not one of each per read.
#[derive(Default)]
struct Takeover {
    reads: u32,
    failed: u32,
    last_error: Option<String>,
    /// Bumped by every read, so the done report a read schedules stands down when another follows.
    seq: u64,
}

impl Takeover {
    /// Record one read's outcome; returns the `seq` its done report waits on.
    fn record(&mut self, error: Option<&anyhow::Error>) -> u64 {
        self.reads += 1;
        if let Some(e) = error {
            self.failed += 1;
            self.last_error = Some(notify::first_line(e));
        }
        self.seq += 1;
        self.seq
    }

    /// The done report for the reads so far, takeaway first, since a notification cuts long text.
    fn report(&self, site: &str) -> String {
        let plural = if self.reads == 1 { "" } else { "s" };
        let outcome = match &self.last_error {
            None => format!("read {} page{plural} of {site}", self.reads),
            Some(e) => format!(
                "{} of {} read{plural} of {site} failed: {e}",
                self.failed, self.reads
            ),
        };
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
        // Held across the whole browser interaction so requests never interleave.
        // shortcut: if a request is cancelled while it holds the gate, the spawn_blocking below
        // keeps driving the browser while the gate frees, so a second request can interleave
        // keystrokes. Harmless until the Chrome read-blocker is solved and ssoxy-ui is real; fix
        // then with the detached-task pattern used for CookieReplayUpstream::refresh.
        let mut takeover = self.gate.lock().await;
        let opts = self.opts.clone();
        let site = self.site();
        let announce = takeover.reads == 0;
        // fetch drives the browser and reads the clipboard; both block, so run it off the async
        // runtime. A logged-out read becomes a 401 so the proxy runs its expiry path (refresh, then
        // open the login page); an unreadable one propagates as an error, which the proxy answers
        // 502 with the message, rather than inventing a body.
        let fetched = tokio::task::spawn_blocking(move || {
            if announce {
                notify::heads_up(&format!(
                    "about to type into the browser to read {site}; leave the keyboard and mouse \
                     alone until ssoxy says it is done"
                ));
            }
            screen::fetch(&url, &opts)
        })
        .await
        .map_err(|e| anyhow!("the screen read task panicked: {e}"))?;
        if let Err(e) = &fetched {
            eprintln!("ssoxy: could not read {}: {e:#}", req.path_and_query);
        }
        let seq = takeover.record(fetched.as_ref().err());
        // Held, not sent: it goes out once the screen has been quiet a while, or at exit if the
        // command ends first, which drops this task.
        notify::hold("is done", takeover.report(&self.site()));
        drop(takeover);
        let gate = self.gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(QUIET).await;
            let mut takeover = gate.lock().await;
            if takeover.settle(seq) {
                notify::release();
            }
        });
        Ok(match fetched? {
            screen::Fetched::Body(body) => json_ok(body),
            screen::Fetched::LoggedOut => logged_out(),
        })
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
        .map_err(|e| -> BoxErr { Box::new(e) })
        .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_of_reads_is_announced_and_reported_once() {
        let mut t = Takeover::default();
        let first = t.record(None);
        // Only a tally at zero announces, so the second read goes without a heads-up.
        let second = t.record(Some(&anyhow!(
            "grant Accessibility to the app\nthat runs ssoxy"
        )));
        assert!(
            !t.settle(first),
            "a later read stands the first report down"
        );
        assert_eq!(
            t.report("S"),
            "the keyboard and mouse are yours again; 1 of 2 reads of S failed: grant \
             Accessibility to the app"
        );
        assert!(t.settle(second));
        assert_eq!(t.reads, 0, "so the next read announces itself again");
        let third = t.record(None);
        assert_eq!(
            t.report("S"),
            "the keyboard and mouse are yours again; read 1 page of S"
        );
        assert!(t.settle(third));
    }
}
