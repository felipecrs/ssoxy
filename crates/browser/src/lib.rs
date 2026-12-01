//! ssoxy, browser-backend method: the browser itself makes every request, so the logged-in
//! session never leaves it and ssoxy never reads a cookie. See
//! docs/adr/0004-browser-makes-the-requests.md.
//!
//! [`connect`] opens one DevTools connection to the user's running browser (the same consent flow
//! as the DevTools method's `running` mode, over [`ssoxy_cdp`]); [`BrowserUpstream`] plugs that
//! [`relay::Relay`] into core's [`Upstream`] seam, so core's proxy loop drives it unchanged.
mod relay;

pub use relay::{Fetched, Relay, connect};

use anyhow::Result;
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::{
    StatusCode,
    header::{self, HeaderMap, HeaderName, HeaderValue},
};
use ssoxy_cdp as cdp;
use ssoxy_core::cookie::NoCookies;
use ssoxy_core::notify;
use ssoxy_core::upstream::{BoxErr, RespBody, Upstream, UpstreamRequest, UpstreamResponse};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use url::Url;

/// The browser-backend as a core [`Upstream`]: every request runs in the browser over one shared
/// connection. The two cases core's expiry check cannot see for itself (the browser follows
/// redirects, and a not-logged-in tab fails in JavaScript) are turned into the response shapes it
/// already understands: a cross-host 3xx and a bare 401.
pub struct BrowserUpstream {
    relay: Arc<Relay>,
    target_origin: String,
    /// Whether the user was told the connection to the browser is gone. It never comes back (the
    /// user allowed this one connection), so once per run is enough.
    told_lost: AtomicBool,
}

impl BrowserUpstream {
    pub fn new(target: &Url, relay: Arc<Relay>) -> Self {
        Self {
            relay,
            target_origin: target.origin().ascii_serialization(),
            told_lost: AtomicBool::new(false),
        }
    }

    fn other_origin(&self, url: &str) -> bool {
        Url::parse(url).is_ok_and(|u| u.origin().ascii_serialization() != self.target_origin)
    }
}

impl Upstream for BrowserUpstream {
    async fn send(&self, req: UpstreamRequest) -> Result<UpstreamResponse> {
        let url = format!("{}{}", self.target_origin, req.path_and_query);
        // The browser sets its own Origin, Referer and Host from the tab; the values core added
        // for the HTTP backend would be wrong, and fetch ignores them anyway.
        let mut headers = req.headers;
        for k in [header::ORIGIN, header::REFERER, header::HOST] {
            headers.remove(k);
        }
        let pairs: Vec<(String, String)> = headers
            .iter()
            .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();

        let fetched = match self
            .relay
            .fetch(req.method.as_str(), &url, pairs, &req.body)
            .await
        {
            Ok(f) => f,
            // The tab is not logged in. Core's 401 path opens the login page and keeps running.
            Err(e) if e.is::<NoCookies>() => {
                eprintln!("ssoxy: {e}");
                return Ok(status_only(StatusCode::UNAUTHORIZED));
            }
            // Anything else (a closed connection, a fetch exception) is an upstream failure, which
            // core answers 502. A closed connection stays closed, so say once what fixes it.
            Err(e) => {
                if connection_lost(&e) && !self.told_lost.swap(true, Ordering::Relaxed) {
                    let name = self.relay.browser().name();
                    notify::tell(
                        "needs you to restart it",
                        &format!(
                            "open {name} again, then restart ssoxy (or the MCP server that runs \
                             it): it lost its connection to {name}, and every request fails until \
                             then"
                        ),
                    );
                }
                return Err(e);
            }
        };

        // A followed redirect that ended on another origin is an SSO login bounce. Hand core a
        // cross-host 3xx, the shape the cookie-replay path sees, so its check judges it the same.
        if fetched.redirected && self.other_origin(&fetched.url) {
            return Ok(redirect_to(&fetched.url));
        }

        let mut headers = to_header_map(&fetched.headers);
        // The body is already decoded, and core frames the outgoing length itself.
        headers.remove(header::CONTENT_ENCODING);
        headers.remove(header::CONTENT_LENGTH);
        Ok(UpstreamResponse {
            status: StatusCode::from_u16(fetched.status).unwrap_or(StatusCode::BAD_GATEWAY),
            headers,
            body: full(fetched.body),
        })
    }

    fn open_login(&self, login_url: &Url) {
        // Open the login page in the browser ssoxy drives, not the system default: this method's
        // session lives in that browser, so logging in anywhere else does not fix it. A second
        // launch of the same browser opens a tab in the already-running one.
        match cdp::executable(self.relay.browser()) {
            Ok(exe) => {
                let mut cmd = std::process::Command::new(exe);
                // Match the profile ssoxy connected to (the test/override dir), so the tab lands in
                // that browser instance and not the user's default one.
                if let Some(dir) = std::env::var_os(cdp::USER_DATA_DIR_ENV) {
                    cmd.arg(format!(
                        "--user-data-dir={}",
                        std::path::Path::new(&dir).display()
                    ));
                }
                // Silence the browser's stdio: on Linux a hand-off to an already-running Chrome
                // prints "Opening in existing browser session." which would otherwise land in the
                // wrapped command's stdout, i.e. an MCP server's JSON-RPC channel. open::that nulls
                // it too.
                let _ = cmd
                    .arg(login_url.as_str())
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn();
            }
            Err(_) => {
                let _ = open::that(login_url.as_str());
            }
        }
    }
}

/// Whether `e` means the browser is gone: it quit, or closed the DevTools connection.
fn connection_lost(e: &anyhow::Error) -> bool {
    e.downcast_ref::<cdp::Stop>() == Some(&cdp::Stop::Closed)
}

fn to_header_map(pairs: &[(String, String)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in pairs {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            h.append(name, val);
        }
    }
    h
}

fn status_only(status: StatusCode) -> UpstreamResponse {
    UpstreamResponse {
        status,
        headers: HeaderMap::new(),
        body: full(Bytes::new()),
    }
}

fn redirect_to(url: &str) -> UpstreamResponse {
    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(url) {
        headers.insert(header::LOCATION, v);
    }
    UpstreamResponse {
        status: StatusCode::FOUND,
        headers,
        body: full(Bytes::new()),
    }
}

fn full(body: Bytes) -> RespBody {
    Full::new(body)
        .map_err(|e| -> BoxErr { Box::new(e) })
        .boxed()
}
