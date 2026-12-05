//! Signing in while the MCP server runs (docs/adr/0021-sign-in-while-serving.md). The server's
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
use hyper::header::{self, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use rmcp::model::{CustomNotification, ErrorCode, ErrorData, ServerNotification};
use rmcp::{Peer, RoleServer};
use serde_json::json;
use ssoxy_core::proxy::same;
use ssoxy_core::run::random_secret;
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
    /// The sites with a window open or waiting to open, in turn: the first one's is open. With
    /// each, the elicitations its end completes.
    open: Mutex<Vec<(String, Vec<Done>)>>,
    /// Told when a window ends, so the next one takes its turn.
    turns: tokio::sync::Notify,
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
    /// When its page expires: with the window it would open.
    until: Instant,
    /// Whether its page was opened: it opens one window, once.
    used: bool,
}

/// What became of a request for a window.
enum Window {
    /// It opens now.
    Opened,
    /// The site's window is open already: its end answers this request too.
    Joined,
    /// It opens, or the site's waiting one does, once the window open now, at this other site,
    /// ends: ssoxy shows one at a time.
    After(String),
}

impl<B: Browse + 'static> Desk<B> {
    pub fn new(web: Arc<Web<B>>) -> Arc<Self> {
        Arc::new(Desk {
            web,
            page: Default::default(),
            asked: Default::default(),
            open: Default::default(),
            turns: Default::default(),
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
        let (secret, id) = (random_secret(), random_secret());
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
        asked.retain(|_, a| a.until > Instant::now());
        asked.insert(
            secret,
            Asked {
                id,
                needs,
                peer,
                until: Instant::now() + SIGN_IN_WITHIN,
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
                "The user closed ssoxy's window at {} without getting through, so ssoxy opens \
                 none there for {} more minute(s). Use another source, or ask the user to {} in \
                 their own browser.",
                needs.site,
                (CLOSED_FOR - since).as_secs().div_ceil(60),
                verb_at(&needs)
            );
            return (agent, None);
        }
        let (site, verb, within) = (&needs.site, verb(&needs), SIGN_IN_WITHIN.as_secs() / 60);
        let ends = format!(
            "It closes by itself once {site} lets ssoxy in, or when they close it (at most \
             {within} minutes); then call this tool again."
        );
        let (agent, user, told) = match self.window(needs.clone(), None) {
            Window::After(first) => (
                format!(
                    "ssoxy's browser shows one window at a time, and the one at {first} is \
                     open: once the user is done there, one opens at {site}. Ask them to {verb} \
                     there (see `user`). {ends}"
                ),
                format!(
                    "{verb} at {site} in a window of ssoxy's browser on your desktop. It opens \
                     once you are done with the one at {first}, and closes by itself once you're \
                     through."
                ),
                Some(format!(
                    "{site} showed {} to ssoxy's browser: {verb} there in a window ssoxy opens \
                     once you are done with the one at {first}.",
                    needs.what
                )),
            ),
            got => (
                format!(
                    "A window of ssoxy's browser is open on the user's desktop at {site}: ask them \
                     to {verb} there (see `user`). {ends}"
                ),
                format!(
                    "{verb} at {site} in the window of ssoxy's browser that just opened on your \
                     desktop. It closes by itself once you're through."
                ),
                matches!(got, Window::Opened).then(|| {
                    format!(
                        "{site} showed {} to ssoxy's browser: {} in the window ssoxy opened. It \
                         closes by itself once you're through.",
                        needs.what,
                        capital(verb)
                    )
                }),
            ),
        };
        if let Some(told) = told {
            ssoxy_core::notify::tell("needs you", &told);
        }
        (agent, Some(user))
    }

    /// Opens the window for `needs`, unless one for its site is open or waiting already; `done`
    /// is the elicitation its end completes.
    fn window(self: &Arc<Self>, needs: NeedsUser, done: Option<Done>) -> Window {
        // Opened from the host's page, not unasked.
        let asked = done.is_some();
        let first = {
            let mut open = lock(&self.open);
            let first = open.first().map(|(site, _)| site.clone());
            if let Some((_, waiting)) = open.iter_mut().find(|(site, _)| *site == needs.site) {
                waiting.extend(done);
                return match first {
                    Some(first) if first != needs.site => Window::After(first),
                    _ => Window::Joined,
                };
            }
            open.push((needs.site.clone(), done.into_iter().collect()));
            first
        };
        let desk = self.clone();
        tokio::spawn(async move {
            // One window at a time, in turn: each needs the whole profile.
            loop {
                let turn = desk.turns.notified();
                if lock(&desk.open)
                    .first()
                    .is_some_and(|(site, _)| *site == needs.site)
                {
                    break;
                }
                turn.await;
            }
            let got = desk.web.sign_in(&needs).await;
            let waiting = {
                let mut open = lock(&desk.open);
                let at = open.iter().position(|(site, _)| *site == needs.site);
                at.map(|at| open.remove(at).1).unwrap_or_default()
            };
            desk.turns.notify_waiters();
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
        match first {
            Some(first) => Window::After(first),
            None => Window::Opened,
        }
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

    /// The page's answer to `req` from `peer`, on `at`. A request opens a window only with the
    /// secret of an elicitation this server gave its host: that, not where the request came
    /// from, keeps web pages out, so a host that runs in a browser can open it too.
    pub(crate) async fn answer<T>(
        self: &Arc<Self>,
        req: &Request<T>,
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
        // Reads the system's TCP table, or runs lsof on macOS: off the async threads.
        let ours = move || ssoxy_core::serve::peer::same_user(peer, at.port());
        if !tokio::task::spawn_blocking(ours).await.unwrap_or(false) {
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
        if Instant::now() >= a.until {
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
        let verb = verb(&needs);
        let opened = match self.window(needs, Some(done)) {
            Window::After(first) => format!(
                "ssoxy shows its browser in one window at a time, and the one at {} is open: \
                 once you are done there, it opens one at {site}, where you can {verb}.",
                esc(&first)
            ),
            _ => format!("ssoxy opened that browser in a window at {site}: {verb} there."),
        };
        page(
            StatusCode::OK,
            &format!(
                "{site} showed {what} to ssoxy's browser. {opened} The window closes by itself \
                 once {site} lets ssoxy in, or close it when you are done. Then go back to your \
                 agent."
            ),
        )
    }

    /// Makes every elicitation given so far expire.
    #[cfg(test)]
    pub(crate) fn expire(&self) {
        let now = Instant::now();
        lock(&self.asked).values_mut().for_each(|a| a.until = now);
    }
}

/// Answers the page's requests until the server goes.
async fn serve<B: Browse + 'static>(
    desk: std::sync::Weak<Desk<B>>,
    listener: TcpListener,
    at: SocketAddr,
) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(got) => got,
            // Such as too many open files: try again in a moment instead of spinning.
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let desk = desk.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let desk = desk.upgrade();
                async move {
                    let reply = match desk {
                        Some(desk) => desk.answer(&req, peer, at).await,
                        None => page(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "ssoxy-webtools is stopping.",
                        ),
                    };
                    Ok::<_, std::convert::Infallible>(reply)
                }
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

/// [`verb`], naming the site.
fn verb_at(needs: &NeedsUser) -> String {
    match needs.code {
        "sign_in" => format!("sign in to {}", needs.site),
        "consent" => format!("answer {}'s consent page", needs.site),
        _ => format!("pass {}'s check", needs.site),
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

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::{walled_web, windows};

    fn needs(site: &str) -> NeedsUser {
        NeedsUser {
            site: site.into(),
            url: format!("https://{site}/").parse().unwrap(),
            what: "a sign-in page",
            code: "sign_in",
        }
    }

    #[tokio::test]
    async fn a_window_the_user_closed_stays_closed_for_ten_minutes() {
        let desk = Desk::new(Arc::new(walled_web()));
        let (agent, user) = desk.open_now(needs("shop.test"));
        assert!(
            agent.starts_with("A window of ssoxy's browser is open"),
            "{agent}"
        );
        assert!(user.is_some());
        // The fake's window ends at once, closed: the site isn't signed in there.
        for _ in 0..100 {
            if !lock(&desk.closed).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (agent, user) = desk.open_now(needs("shop.test"));
        assert_eq!(
            agent,
            "The user closed ssoxy's window at shop.test without getting through, so ssoxy \
             opens none there for 10 more minute(s). Use another source, or ask the user to sign \
             in to shop.test in their own browser."
        );
        assert_eq!(user, None);
        assert_eq!(windows(&desk.web).len(), 1);
        // Another site gets its window.
        desk.open_now(needs("other.test"));
        for _ in 0..100 {
            if windows(&desk.web).len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(windows(&desk.web).len(), 2);
    }

    #[tokio::test]
    async fn a_second_sites_window_says_it_waits_for_the_first() {
        let desk = Desk::new(Arc::new(walled_web()));
        let gate = crate::tools::tests::gate(&desk.web);
        let held = gate.lock().await;
        desk.open_now(needs("first.test"));
        let (agent, user) = desk.open_now(needs("second.test"));
        assert!(
            agent.starts_with(
                "ssoxy's browser shows one window at a time, and the one at first.test is open"
            ),
            "{agent}"
        );
        assert!(user.is_some_and(|u| u.contains("once you are done with the one at first.test")));
        // A third names the window that is open, and so does the second, asked again.
        for site in ["third.test", "second.test"] {
            let (agent, _) = desk.open_now(needs(site));
            assert!(agent.contains("the one at first.test is open"), "{agent}");
        }
        drop(held);
    }

    #[tokio::test]
    async fn only_a_program_of_the_user_opens_the_page() {
        let desk = Desk::new(Arc::new(walled_web()));
        let at = SocketAddr::from((Ipv4Addr::LOCALHOST, 9));
        // No connection from this port exists, so no process of this user has it.
        let peer = SocketAddr::from((Ipv4Addr::LOCALHOST, 1));
        let req = Request::get(format!("http://{at}/sign-in/0"))
            .header(header::HOST, at.to_string())
            .body(())
            .unwrap();
        assert_eq!(
            desk.answer(&req, peer, at).await.status(),
            StatusCode::FORBIDDEN
        );
    }
}
