//! Signing in while the MCP server runs (docs/adr/0019-sign-in-while-serving.md). The server's
//! headless browser holds ssoxy's own profile, so `ssoxy-webtools login` can't open it then: the
//! server shows that profile in a window itself, for the user to sign in, pass a check or answer a
//! consent page, then goes back to headless.
//!
//! An MCP host that opens URLs (URL-mode elicitation, MCP 2025-11-25) gets `-32042` pointing at a
//! page on 127.0.0.1 that only this server answers. Opening it shows the window; once the window
//! ends, the server sends `notifications/elicitation/complete` and the host can retry. Other hosts
//! get the window at once, with a desktop notification, and an error that says it is open.
use crate::browser::{Browse, SIGN_IN_WITHIN, SignedIn};
use crate::tools::{NeedsUser, Web};
use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use rmcp::model::{CustomNotification, ErrorCode, ErrorData, ServerNotification};
use rmcp::{Peer, RoleServer};
use serde_json::json;
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

/// MCP's `URLElicitationRequiredError` (2025-11-25, client/elicitation).
pub const URL_ELICITATION_REQUIRED: i32 = -32042;
/// After the user closed a window that ssoxy opened unasked without getting through, how long it
/// opens none for that site again.
const CLOSED_FOR: Duration = Duration::from_secs(600);

/// The server's sign-in windows and the page that opens them.
pub struct Desk<B: Browse + 'static> {
    web: Arc<Web<B>>,
    /// The page's address, once it listens.
    page: tokio::sync::OnceCell<SocketAddr>,
    /// The elicitations the host may still open, by their page's secret.
    asked: Mutex<HashMap<String, Asked>>,
    /// The sites with a window open or about to open, and the elicitations its end completes.
    open: Mutex<HashMap<String, Vec<Done>>>,
    /// When the user last closed a window ssoxy opened unasked without getting through, by site.
    closed: Mutex<HashMap<String, Instant>>,
}

/// The host to tell, and the elicitation it was given: completed when a window ends.
type Done = (Peer<RoleServer>, String);

/// An elicitation the host was given.
struct Asked {
    id: String,
    needs: NeedsUser,
    peer: Peer<RoleServer>,
    at: Instant,
    /// Whether its page was opened: it opens one window, once.
    used: bool,
}

impl<B: Browse + 'static> Desk<B> {
    pub fn new(web: Arc<Web<B>>) -> Arc<Self> {
        Arc::new(Desk {
            web,
            page: Default::default(),
            asked: Default::default(),
            open: Default::default(),
            closed: Default::default(),
        })
    }

    /// The `-32042` error that asks the host to have the user open ssoxy's page for `needs`.
    pub async fn ask(self: &Arc<Self>, needs: NeedsUser, peer: Peer<RoleServer>) -> ErrorData {
        let at = match self.listen().await {
            Ok(at) => at,
            Err(e) => {
                return ErrorData::internal_error(
                    format!("ssoxy could not start its sign-in page: {e:#}"),
                    None,
                );
            }
        };
        let (secret, id) = (random(), random());
        let url = format!("http://{at}/sign-in/{secret}");
        let message = format!(
            "{} showed {} to ssoxy's browser. Open this page to have ssoxy show its browser in a \
             window at {}, where you can {}. Your agent goes on once {} lets ssoxy in.",
            needs.site,
            needs.what,
            needs.site,
            verb(&needs),
            needs.site
        );
        let error = ErrorData::new(
            ErrorCode(URL_ELICITATION_REQUIRED),
            format!("{} needs the user: {}", needs.site, needs.what),
            Some(json!({
                "elicitations": [{
                    "mode": "url",
                    "elicitationId": id,
                    "url": url,
                    "message": message,
                }]
            })),
        );
        let mut asked = lock(&self.asked);
        asked.retain(|_, a| a.at.elapsed() < SIGN_IN_WITHIN);
        asked.insert(
            secret,
            Asked {
                id,
                needs,
                peer,
                at: Instant::now(),
                used: false,
            },
        );
        error
    }

    /// For a host that can't open ssoxy's page: the window at once, with a desktop notification.
    /// What the agent should do, and what to ask the user, if anything.
    pub fn open_now(self: &Arc<Self>, needs: NeedsUser) -> (String, Option<String>) {
        let since = lock(&self.closed)
            .get(&needs.site)
            .map(Instant::elapsed)
            .filter(|t| *t < CLOSED_FOR);
        if let Some(since) = since {
            let agent = format!(
                "The user closed ssoxy's window at {} {} minute(s) ago without getting through. \
                 Ask them whether to try again: ssoxy opens it again when asked {} minutes after.",
                needs.site,
                since.as_secs() / 60,
                CLOSED_FOR.as_secs() / 60
            );
            return (agent, None);
        }
        let agent = format!(
            "A window of ssoxy's browser is open on the user's desktop at {}: ask them to {} \
             there (see `user`). It closes by itself once {} lets ssoxy in, or when they close \
             it (at most {} minutes); then call this tool again.",
            needs.site,
            verb(&needs),
            needs.site,
            SIGN_IN_WITHIN.as_secs() / 60
        );
        let user = format!(
            "{} at {} in the window of ssoxy's browser that just opened on your desktop. It \
             closes by itself once you're through.",
            verb(&needs),
            needs.site
        );
        if self.window(needs.clone(), None) {
            ssoxy_core::notify::tell(
                "needs you",
                &format!(
                    "{} showed {} to ssoxy's browser: {} in the window ssoxy opened. It closes \
                     by itself once you're through.",
                    needs.site,
                    needs.what,
                    capital(verb(&needs))
                ),
            );
        }
        (agent, Some(user))
    }

    /// Opens the window for `needs`, unless one is open for its site already; `done` is the
    /// elicitation its end completes. Whether this opened one.
    fn window(self: &Arc<Self>, needs: NeedsUser, done: Option<Done>) -> bool {
        // Opened from the host's page, not unasked.
        let asked = done.is_some();
        {
            let mut open = lock(&self.open);
            let first = !open.contains_key(&needs.site);
            open.entry(needs.site.clone()).or_default().extend(done);
            if !first {
                return false;
            }
        }
        let desk = self.clone();
        tokio::spawn(async move {
            let got = desk.web.sign_in(&needs).await;
            let waiting = lock(&desk.open).remove(&needs.site).unwrap_or_default();
            for (peer, id) in waiting {
                let done = CustomNotification::new(
                    "notifications/elicitation/complete",
                    Some(json!({ "elicitationId": id })),
                );
                let _ = peer
                    .send_notification(ServerNotification::CustomNotification(done))
                    .await;
            }
            let how = match &got {
                Ok(SignedIn::Done) => format!("{} let ssoxy in", needs.site),
                Ok(SignedIn::Closed) => "the user closed it".into(),
                Ok(SignedIn::TimedOut) => "nobody got through in time".into(),
                Err(e) => format!("it failed: {e:#}"),
            };
            if !asked && !matches!(got, Ok(SignedIn::Done)) {
                lock(&desk.closed).insert(needs.site.clone(), Instant::now());
            }
            ssoxy_core::eprintln!("ssoxy: the sign-in window at {} ended: {how}.", needs.site);
        });
        true
    }

    /// The page's address: 127.0.0.1 on a port of its own, listening from the first call on.
    async fn listen(self: &Arc<Self>) -> std::io::Result<SocketAddr> {
        let desk = Arc::downgrade(self);
        self.page
            .get_or_try_init(|| async move {
                let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
                let at = listener.local_addr()?;
                tokio::spawn(serve(desk, listener, at));
                Ok(at)
            })
            .await
            .copied()
    }

    /// The page's answer to `req` from `peer`, on `at`.
    fn answer(
        self: &Arc<Self>,
        req: &Request<Incoming>,
        peer: SocketAddr,
        at: SocketAddr,
    ) -> Response<Full<Bytes>> {
        if req.method() != Method::GET {
            return page(StatusCode::METHOD_NOT_ALLOWED, "Only GET.");
        }
        // A DNS-rebinding page reaches 127.0.0.1 under its own name: refused by the name.
        let host = req.headers().get(header::HOST).map(HeaderValue::as_bytes);
        if host != Some(at.to_string().as_bytes()) {
            return page(
                StatusCode::BAD_REQUEST,
                "This page answers only at its own address.",
            );
        }
        // A web page that learned the address can't open it: a browser says where it came from.
        let site = req
            .headers()
            .get("sec-fetch-site")
            .map(HeaderValue::as_bytes);
        if site.is_some_and(|s| s != b"none" && s != b"same-origin") {
            return page(
                StatusCode::FORBIDDEN,
                "Open this page from your MCP host, not from another site.",
            );
        }
        if !ssoxy_core::serve::peer::same_user(peer, at.port()) {
            return page(
                StatusCode::FORBIDDEN,
                "This page answers only programs of the user ssoxy-webtools runs as, on the same \
                 side of WSL.",
            );
        }
        let Some(secret) = req.uri().path().strip_prefix("/sign-in/") else {
            return page(StatusCode::NOT_FOUND, "No such page.");
        };
        let mut asked = lock(&self.asked);
        let Some((_, a)) = asked.iter_mut().find(|(s, _)| same(s, secret)) else {
            return page(
                StatusCode::NOT_FOUND,
                "No such page: ask your agent to try again.",
            );
        };
        if a.at.elapsed() >= SIGN_IN_WITHIN {
            return page(
                StatusCode::GONE,
                "This page has expired: ask your agent to try again.",
            );
        }
        let (site, what) = (esc(&a.needs.site), a.needs.what);
        if std::mem::replace(&mut a.used, true) {
            return page(
                StatusCode::OK,
                &format!("ssoxy already opened its window at {site} for this page."),
            );
        }
        let (needs, done) = (a.needs.clone(), (a.peer.clone(), a.id.clone()));
        drop(asked);
        self.window(needs.clone(), Some(done));
        page(
            StatusCode::OK,
            &format!(
                "{site} showed {what} to ssoxy's browser. ssoxy opened that browser in a window \
                 at {site}: {} there. The window closes by itself once {site} lets ssoxy in, or \
                 close it when you are done. Then go back to your agent.",
                verb(&needs)
            ),
        )
    }
}

/// Answers the page's requests until the server goes.
async fn serve<B: Browse + 'static>(
    desk: std::sync::Weak<Desk<B>>,
    listener: TcpListener,
    at: SocketAddr,
) {
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            continue;
        };
        let desk = desk.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let reply = match desk.upgrade() {
                    Some(desk) => desk.answer(&req, peer, at),
                    None => page(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "ssoxy-webtools is stopping.",
                    ),
                };
                async move { Ok::<_, std::convert::Infallible>(reply) }
            });
            let io = hyper_util::rt::TokioIo::new(stream);
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .await;
        });
    }
}

/// A page saying `text` (HTML-escaped already), which loads nothing and can't be framed.
fn page(status: StatusCode, text: &str) -> Response<Full<Bytes>> {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>ssoxy-webtools</title>\
         <body style=\"font:16px system-ui;max-width:40em;margin:3em auto\">\
         <h1>ssoxy-webtools</h1><p>{text}</p>"
    );
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-store")
        .header("referrer-policy", "no-referrer")
        .header(
            "content-security-policy",
            "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
        )
        .body(Full::new(Bytes::from(body)))
        .expect("a valid response")
}

/// What the user does in the window for `needs`.
fn verb(needs: &NeedsUser) -> &'static str {
    match needs.code {
        "sign_in" => "sign in",
        "consent" => "answer the consent page",
        _ => "pass the check",
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// 128 random bits, as hex: a page's secret, an elicitation's id.
fn random() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("OS RNG");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `a == b`, in a time that doesn't tell how much of them matched.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}
