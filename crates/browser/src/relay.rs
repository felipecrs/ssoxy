//! The browser makes every request, and ssoxy never reads a cookie.
//!
//! ssoxy connects once to the user's running browser through its consent flow (the same channel
//! as the DevTools method's `running` mode), attaches to a tab on the target's origin, and answers
//! each proxied request by running `fetch(url, { credentials: "include" })` in that tab. The
//! session stays in the browser. See docs/adr/0004-browser-makes-the-requests.md.
use anyhow::{Context, Result, bail};
use base64::Engine;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use ssoxy_cdp::{self as cdp, APPROVAL};
use ssoxy_core::config::BrowserKind;
use ssoxy_core::cookie::NoCookies;
use ssoxy_core::upstream::DOUBLE_SUBMIT;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
use url::Url;

/// How long one request may take in the browser, body included.
const REQUEST: Duration = Duration::from_secs(300);
/// How long a CDP command other than a request may take.
const COMMAND: Duration = Duration::from_secs(30);

/// Runs in the tab. `req` is JSON from [`Relay::fetch`]. The tab's own origin decides what the
/// browser sends: its cookies, `Origin`, and the CORS rules.
///
/// A redirect to another origin, such as an SSO login page, fails like a network error when that
/// origin sends no CORS headers or the page's CSP does not let it connect there. After a network
/// error (a `TypeError`; a timeout is not one) the tab asks again with GETs, which are safe to
/// repeat, unlike a POST:
///
/// - A `no-cors` GET whose answer turns opaque left the origin.
/// - CSP reports a blocked redirect hop under the request's own URL, as it does a block of that URL
///   itself. After such a report, a `redirect: "manual"` GET that the URL answers with a redirect
///   tells the two apart: the block was on a hop, and a hop the page's CSP blocks leaves the origin.
///
/// Either means the site sent the request away; any other failure stays a network error. The
/// report comes within a millisecond of the failure (measured in Chrome, in a hidden tab too), so
/// it is in before a `no-cors` GET that goes back to the site settles. One that CSP blocks outright
/// fails at once, maybe before the report, and a network error is then the answer either way. The
/// GETs' bodies are not read, so they hold no stream open, such as an MCP server's one SSE channel.
/// One timeout covers every request. A sandboxed page (CSP `sandbox`) has no origin, so it counts
/// as another origin.
///
/// A write gets the site's double-submit CSRF cookie in its header, as the site's own pages and
/// core's cookie-replay upstream send it ([`DOUBLE_SUBMIT`]), unless the command set the header.
const FETCH_JS: &str = r#"async (req) => {
  if (self.origin !== req.origin) return { wrongOrigin: self.origin };
  const signal = AbortSignal.timeout(req.timeoutMs);
  const headers = new Headers(req.headers);
  if (!["GET", "HEAD", "OPTIONS", "TRACE"].includes(req.method))
    for (const [name, header] of req.doubleSubmit) {
      const c = document.cookie.split("; ").find((c) => c.startsWith(name + "="));
      if (c && !headers.has(header))
        try { headers.set(header, decodeURIComponent(c.slice(name.length + 1))); } catch {}
    }
  const init = { method: req.method, headers, credentials: "include",
    cache: "no-store", redirect: "follow", signal };
  if (req.body !== null) init.body = Uint8Array.from(atob(req.body), (c) => c.charCodeAt(0));
  const url = new URL(req.url, location.href).href;
  let blocked = false;
  const csp = (v) => {
    if (v.disposition === "enforce" && v.effectiveDirective === "connect-src"
        && new URL(v.blockedURI, location.href).href === url) blocked = true;
  };
  document.addEventListener("securitypolicyviolation", csp);
  let res;
  try {
    res = await fetch(req.url, init);
  } catch (e) {
    if (e.name !== "TypeError") throw e;
    const probe = (how) => fetch(req.url, { headers: req.headers, credentials: "include",
      cache: "no-store", signal, ...how })
      .then((r) => { r.body?.cancel().catch(() => {}); return r.type; }, () => null);
    if (await probe({ mode: "no-cors" }) === "opaque") return { sentAway: true };
    if (blocked && await probe({ redirect: "manual" }) === "opaqueredirect")
      return { sentAway: true };
    throw e;
  } finally {
    document.removeEventListener("securitypolicyviolation", csp);
  }
  const bytes = new Uint8Array(await res.arrayBuffer());
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000)
    bin += String.fromCharCode.apply(null, bytes.subarray(i, i + 0x8000));
  return { status: res.status, headers: [...res.headers], redirected: res.redirected,
    url: res.url, body: btoa(bin) };
}"#;

/// What the browser got back.
pub struct Fetched {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// The browser followed a redirect, ending at `url`.
    pub redirected: bool,
    pub url: String,
    /// Already decoded: drop `Content-Encoding` before passing it on.
    pub body: Bytes,
}

/// One DevTools connection for the whole run, shared by every request: each new connection would
/// show the user another "Allow remote debugging?" dialog.
pub struct Relay {
    socket: Socket,
    browser: BrowserKind,
    origin: String,
    root: Url,
    tab: tokio::sync::Mutex<Option<Tab>>,
}

struct Tab {
    target_id: String,
    session_id: String,
    /// ssoxy opened it, so ssoxy closes it.
    ours: bool,
}

/// Checks the policies, connects (the user clicks Allow once), and attaches to a tab on the
/// target's origin, so a missing session shows before the command starts.
/// The relay, and the [`NoCookies`] error when the tab found the user logged out, which stops ssoxy
/// unless a dialog can guide the user.
pub async fn connect(browser: BrowserKind, target: &Url) -> Result<(Relay, Option<anyhow::Error>)> {
    tokio::task::spawn_blocking(move || cdp::check_policies(browser))
        .await
        .context("policy check panicked")??;
    let (port, path) = cdp::endpoint(browser)?;
    ssoxy_core::notify::tell(
        "needs you to click Allow",
        &format!(
            "click Allow in {}'s \"Allow remote debugging?\" dialog so ssoxy can connect; it asks \
             once for this run",
            browser.name()
        ),
    );
    let socket = Socket::connect(port, &path)
        .await
        .map_err(|e| cdp::connect_error(browser, e))?;
    let relay = Relay {
        socket,
        browser,
        origin: target.origin().ascii_serialization(),
        root: target.join("/").unwrap_or_else(|_| target.clone()),
        tab: tokio::sync::Mutex::new(None),
    };
    match relay.session().await {
        // Logged out, with a dialog to guide the user: start, and ssoxy guides them (main.rs).
        Err(e) if e.is::<NoCookies>() && ssoxy_core::ask::available() => Ok((relay, Some(e))),
        r => r.map(|_| (relay, None)),
    }
}

impl Relay {
    /// Has the tab make the request. A `NoCookies` error means the tab is not logged in.
    pub async fn fetch(
        &self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: &[u8],
    ) -> Result<Fetched> {
        let b64 = base64::engine::general_purpose::STANDARD;
        let req = json!({
            "origin": self.origin, "method": method, "url": url, "headers": headers,
            "body": (!body.is_empty()).then(|| b64.encode(body)),
            "timeoutMs": REQUEST.as_millis() as u64,
            "doubleSubmit": DOUBLE_SUBMIT,
        });
        let params = json!({
            "expression": format!("({FETCH_JS})({req})"),
            "awaitPromise": true,
            "returnByValue": true,
        });
        // A second try after the tab went away or left the origin, in a tab found or opened anew.
        for retry in [false, true] {
            let session = self.session().await?;
            let reply = self
                .socket
                .call(
                    "Runtime.evaluate",
                    params.clone(),
                    Some(&session),
                    REQUEST + COMMAND,
                )
                .await;
            let v = match reply {
                Err(e) if !retry && is_session_gone(&e) => {
                    self.release_tab().await;
                    continue;
                }
                r => r?,
            };
            if let Some(ex) = v.get("exceptionDetails") {
                let what = ex["exception"]["description"].as_str();
                bail!("{}", what.or(ex["text"].as_str()).unwrap_or("fetch failed"));
            }
            let r = &v["result"]["value"];
            if r["sentAway"].as_bool() == Some(true) {
                let name = self.browser.name();
                return Err(NoCookies(format!(
                    "{} sent the request to another site, usually its login page. Log in to {} \
                     in {name}, then try again.",
                    self.origin, self.root
                ))
                .into());
            }
            if let Some(other) = r["wrongOrigin"].as_str() {
                self.release_tab().await;
                if retry {
                    return Err(self.not_logged_in(other));
                }
                // A sandboxed page shows the target's URL, so attaching again would find it again.
                if other == "null" {
                    let mut tab = self.tab.lock().await;
                    if tab.is_none() {
                        *tab = Some(self.attach(false).await?);
                    }
                }
                continue;
            }
            let body = b64
                .decode(r["body"].as_str().unwrap_or_default())
                .context("decoding the browser's response body")?;
            let headers = r["headers"].as_array().into_iter().flatten();
            return Ok(Fetched {
                status: r["status"]
                    .as_u64()
                    .context("the browser returned no status")? as u16,
                headers: headers
                    .filter_map(|h| Some((h[0].as_str()?.to_owned(), h[1].as_str()?.to_owned())))
                    .collect(),
                redirected: r["redirected"].as_bool().unwrap_or(false),
                url: r["url"].as_str().unwrap_or_default().to_owned(),
                body: body.into(),
            });
        }
        unreachable!("the loop returns on its second pass")
    }

    /// The browser this relay drives, so the caller can open the login page in the same one.
    pub fn browser(&self) -> BrowserKind {
        self.browser
    }

    /// Closes the tab if ssoxy opened it, or detaches from the user's tab. Dropping the relay
    /// then closes the connection, and the browser's "controlled" banner goes away.
    pub async fn close(&self) {
        self.release_tab().await;
    }

    /// The attached tab's session, attaching first if needed.
    async fn session(&self) -> Result<String> {
        let mut tab = self.tab.lock().await;
        if tab.is_none() {
            *tab = Some(self.attach(true).await?);
        }
        Ok(tab
            .as_ref()
            .map(|t| t.session_id.clone())
            .unwrap_or_default())
    }

    /// Attaches to a tab already on the target's origin when `reuse` is set, or opens one in the
    /// background.
    async fn attach(&self, reuse: bool) -> Result<Tab> {
        let targets = match reuse {
            true => self.call("Target.getTargets", json!({}), None).await?,
            false => Value::Null,
        };
        let on_origin = targets["targetInfos"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| {
                t["type"] == "page"
                    && t["url"]
                        .as_str()
                        .and_then(|u| Url::parse(u).ok())
                        .is_some_and(|u| u.origin().ascii_serialization() == self.origin)
            });
        let (target_id, ours) = match on_origin {
            Some(t) => (t["targetId"].as_str().unwrap_or_default().to_owned(), false),
            None => {
                let params = json!({ "url": self.root.as_str(), "background": true });
                let made = self.call("Target.createTarget", params, None).await?;
                (
                    made["targetId"].as_str().unwrap_or_default().to_owned(),
                    true,
                )
            }
        };
        let params = json!({ "targetId": target_id, "flatten": true });
        let attached = self.call("Target.attachToTarget", params, None).await?;
        let tab = Tab {
            session_id: attached["sessionId"]
                .as_str()
                .context("Target.attachToTarget returned no session")?
                .to_owned(),
            target_id,
            ours,
        };
        if ours && let Err(e) = self.wait_for_origin(&tab.session_id).await {
            self.close_tab(tab).await;
            return Err(e);
        }
        Ok(tab)
    }

    /// Waits until a tab ssoxy opened shows the target's origin. A page that finishes loading on
    /// another origin is a login page: the browser has no session for the target.
    async fn wait_for_origin(&self, session: &str) -> Result<()> {
        let deadline = Instant::now() + COMMAND;
        let params = json!({
            "expression": "[location.origin, document.readyState]",
            "returnByValue": true,
        });
        loop {
            let v = self
                .socket
                .call("Runtime.evaluate", params.clone(), Some(session), COMMAND)
                .await?;
            let state = &v["result"]["value"];
            let (origin, ready) = (state[0].as_str(), state[1].as_str());
            if origin == Some(self.origin.as_str()) {
                return Ok(());
            }
            if let (Some(other), Some("complete")) = (origin, ready)
                && other != "null"
            {
                return Err(self.not_logged_in(other));
            }
            if Instant::now() > deadline {
                bail!("the tab ssoxy opened did not load {} in time", self.root);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn release_tab(&self) {
        if let Some(tab) = self.tab.lock().await.take() {
            self.close_tab(tab).await;
        }
    }

    async fn close_tab(&self, tab: Tab) {
        let _ = if tab.ours {
            let params = json!({ "targetId": tab.target_id });
            self.call("Target.closeTarget", params, None).await
        } else {
            let params = json!({ "sessionId": tab.session_id });
            self.call("Target.detachFromTarget", params, None).await
        };
    }

    async fn call(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        self.socket.call(method, params, session, COMMAND).await
    }

    fn not_logged_in(&self, other_origin: &str) -> anyhow::Error {
        let name = self.browser.name();
        NoCookies(format!(
            "{name}'s tab for {} shows a page on {other_origin} instead, usually a login page. \
             Log in to {} in {name}, then try again.",
            self.origin, self.root
        ))
        .into()
    }
}

/// A CDP error reply, kept typed so a closed tab can be told apart from other failures.
#[derive(Debug)]
struct ProtocolError {
    code: i64,
    message: String,
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for ProtocolError {}

/// The tab's session ended: the user closed or reloaded the tab into another process.
fn is_session_gone(e: &anyhow::Error) -> bool {
    // -32001: "Session with given id not found."
    e.downcast_ref::<ProtocolError>()
        .is_some_and(|p| p.code == -32001)
}

/// A WebSocket to the browser endpoint that carries many commands at once: replies are matched
/// to callers by id.
struct Socket {
    out: mpsc::UnboundedSender<Message>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    next_id: AtomicU64,
    /// Set once the reader task sees the connection end, so a later request fails fast instead of
    /// waiting out the full request timeout against a browser that is no longer there.
    closed: Arc<AtomicBool>,
}

impl Socket {
    async fn connect(port: u16, path: &str) -> Result<Socket, cdp::ConnectError> {
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|_| cdp::ConnectError::NotListening)?;
        // Response bodies travel base64-encoded in one message.
        let config = WebSocketConfig::default()
            .max_message_size(Some(512 << 20))
            .max_frame_size(None);
        let url = format!("ws://127.0.0.1:{port}{path}");
        // In approval mode the browser holds the handshake until the user answers its dialog.
        let handshake = tokio_tungstenite::client_async_with_config(url, stream, Some(config));
        let (ws, _) = tokio::time::timeout(APPROVAL, handshake)
            .await
            .map_err(|_| cdp::ConnectError::Refused("no answer".into()))?
            .map_err(|e| cdp::ConnectError::Refused(e.to_string()))?;
        let (mut sink, mut stream) = ws.split();

        let (out, mut queue) = mpsc::unbounded_channel::<Message>();
        tokio::spawn(async move {
            while let Some(m) = queue.recv().await {
                if sink.send(m).await.is_err() {
                    return;
                }
            }
            let _ = sink.close().await; // the relay was dropped
        });
        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>> = Arc::default();
        let closed: Arc<AtomicBool> = Arc::default();
        let waiting = pending.clone();
        let reader_closed = closed.clone();
        tokio::spawn(async move {
            while let Some(Ok(msg)) = stream.next().await {
                let Message::Text(text) = msg else { continue };
                let Ok(v) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                // Events have no id; nothing here waits for them.
                if let Some(id) = v["id"].as_u64()
                    && let Some(tx) = lock(&waiting).remove(&id)
                {
                    let _ = tx.send(v);
                }
            }
            reader_closed.store(true, Ordering::Relaxed); // later calls bail at once
            lock(&waiting).clear(); // every caller still waiting gets `Closed`
        });
        Ok(Socket {
            out,
            pending,
            next_id: AtomicU64::new(0),
            closed,
        })
    }

    async fn call(
        &self,
        method: &str,
        params: Value,
        session: Option<&str>,
        timeout: Duration,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let (tx, rx) = oneshot::channel();
        {
            // Check `closed` while holding the pending lock, before inserting. The reader sets
            // `closed` and then clears the map under this same lock, so either we observe it closed
            // and bail, or our sender is in the map the reader is about to drop (which wakes `rx`).
            // Checking outside the lock would let a request register after the clear and hang until
            // its full timeout.
            let mut pending = lock(&self.pending);
            if self.closed.load(Ordering::Relaxed) {
                return Err(cdp::Stop::Closed.into());
            }
            pending.insert(id, tx);
        }
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        if self.out.send(Message::text(msg.to_string())).is_err() {
            lock(&self.pending).remove(&id);
            return Err(cdp::Stop::Closed.into());
        }
        let mut reply = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(v)) => v,
            Ok(Err(_)) => return Err(cdp::Stop::Closed.into()),
            Err(_) => {
                lock(&self.pending).remove(&id);
                return Err(cdp::Stop::TimedOut.into());
            }
        };
        if let Some(err) = reply.get("error") {
            return Err(ProtocolError {
                code: err["code"].as_i64().unwrap_or_default(),
                message: err["message"]
                    .as_str()
                    .unwrap_or("unknown error")
                    .to_owned(),
            })
            .with_context(|| format!("{method} failed"));
        }
        Ok(reply["result"].take())
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_tab_is_told_apart() {
        let gone = anyhow::Error::new(ProtocolError {
            code: -32001,
            message: "Session with given id not found.".into(),
        })
        .context("Runtime.evaluate failed");
        assert!(is_session_gone(&gone));
        let other = anyhow::anyhow!(ProtocolError {
            code: -32000,
            message: "x".into()
        });
        assert!(!is_session_gone(&other));
    }
}
