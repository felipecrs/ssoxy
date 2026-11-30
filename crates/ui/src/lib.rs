//! ssoxy, screen method (experimental): drive the browser's address bar and read the rendered body
//! from the OS accessibility tree, never touching the cookie store. See
//! docs/adr/0006-screen-automation.md.
//!
//! The method is a Windows-only prototype and does not yet work on Chrome (the accessibility read
//! finds no page body; see `screen::windows`). It is folded in as it stands, marked experimental,
//! so the plumbing and the honest limits are in the tree while the read step is worked out.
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
use ssoxy_core::upstream::{BoxErr, RespBody, Upstream, UpstreamRequest, UpstreamResponse};
use url::Url;

/// The screen method as a core [`Upstream`]. Each request is one GET driven through the browser;
/// the body comes back from the accessibility tree, validated as JSON before it is trusted.
pub struct ScreenUpstream {
    target_origin: String,
    opts: ScreenOptions,
    /// One request at a time: attach mode types into the focused window and reads a single window,
    /// so two in flight would interleave keystrokes and read each other's page.
    gate: tokio::sync::Mutex<()>,
}

impl ScreenUpstream {
    pub fn new(target: &Url, opts: ScreenOptions) -> Self {
        Self {
            target_origin: target.origin().ascii_serialization(),
            opts,
            gate: tokio::sync::Mutex::new(()),
        }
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
        let _serial = self.gate.lock().await;
        let opts = self.opts.clone();
        // fetch drives the browser and reads UIA; both block, so run it off the async runtime. An
        // error (logged-out, unreadable) propagates as an upstream failure, which the proxy answers
        // 502 with the message, honest about the read-blocker rather than inventing a body.
        let body = tokio::task::spawn_blocking(move || screen::fetch(&url, &opts))
            .await
            .map_err(|e| anyhow!("the screen read task panicked: {e}"))??;
        Ok(json_ok(body))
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
