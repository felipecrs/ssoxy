//! Signing in while the MCP server runs (docs/adr/0021-sign-in-while-serving.md). The server's
//! headless browser holds ssoxy's own profile, so `ssoxy-webtools login` can't open it then: the
//! server shows that profile in a window itself, for the user to sign in, pass a check or answer a
//! consent page, then goes back to headless.
//!
//! An MCP host that opens URLs (URL-mode elicitation, MCP 2025-11-25) gets `-32042` pointing at a
//! page on 127.0.0.1 that only this server answers. Opening it shows the window; once the window
//! ends, the server sends `notifications/elicitation/complete` and the host can retry. A host with
//! form elicitation only is asked first, once per site however many calls need it, and the window
//! opens on a yes. A host that can't ask at all gets the page's link in the error, for the user.
//! No window opens unasked.
use crate::browser::{Browse, SIGN_IN_WITHIN, SignedIn};
use crate::tools::{Ask, NeedsUser, Web};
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
/// After the user said no to a window at a site, how long ssoxy doesn't ask again there.
const DECLINED_FOR: Duration = Duration::from_secs(600);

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
    /// The question about a window at each site while it is asked: calls that need the same site
    /// meanwhile wait for its answer instead of asking again.
    asking: Mutex<HashMap<String, Arc<tokio::sync::OnceCell<Answer>>>>,
    /// When the user last said no to a window, by site.
    declined: Mutex<HashMap<String, Instant>>,
}

/// The host to tell, and the elicitation it was given: completed when a window ends.
type Done = (Peer<RoleServer>, String);

/// A page the user may open.
struct Asked {
    needs: NeedsUser,
    /// The elicitation that gave it, to complete when the window ends; `None` for a link given
    /// to the user in an error.
    done: Option<Done>,
    /// When its page expires: with the window it would open.
    until: Instant,
    /// Whether its page was opened: it opens one window, once.
    used: bool,
}

/// The user's answer to the question about a window.
#[derive(Clone)]
enum Answer {
    /// Yes: where the window went.
    Open(Window),
    No,
    /// None came: the question timed out, or the host went away.
    Silent,
}

/// What became of a request for a window.
#[derive(Clone)]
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
            asking: Default::default(),
            declined: Default::default(),
        })
    }

    /// The `-32042` error that asks the host to have the user open ssoxy's page for `needs`. When
    /// the site's window is open or waiting, or another call's link to it is still unopened,
    /// what the agent should do instead, and what to ask the user: one question per site.
    pub async fn ask(
        self: &Arc<Self>,
        needs: NeedsUser,
        peer: Peer<RoleServer>,
    ) -> Result<(String, Option<String>), ErrorData> {
        if let Some(window) = ahead(&lock(&self.open), &needs.site) {
            return Ok(told(&needs, &window));
        }
        let id = random_secret();
        let url = match self.page_for(needs.clone(), Some((peer, id.clone()))).await {
            Ok(Some(url)) => url,
            Ok(None) => {
                let agent = format!(
                    "ssoxy asked the user a moment ago, for another call, to open a window at {} \
                     so they can {}. Call this tool again once they're through, within {} \
                     minutes.",
                    needs.site,
                    verb_at(&needs),
                    SIGN_IN_WITHIN.as_secs() / 60
                );
                return Ok((agent, None));
            }
            Err(e) => {
                return Err(ErrorData::internal_error(
                    format!("ssoxy could not start its sign-in page: {e:#}"),
                    None,
                ));
            }
        };
        let message = format!(
            "{} showed {} to ssoxy's browser. Open this page to have ssoxy show its browser in a \
             window at {}, where you can {}. Your agent goes on once {} lets ssoxy in.",
            needs.site,
            needs.what,
            needs.site,
            verb(&needs),
            needs.site
        );
        Err(ErrorData::new(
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
        ))
    }

    /// A new one-time address of ssoxy's page that opens the window for `needs`; `done` is the
    /// elicitation its end completes. `None` for an elicitation while another for the site is
    /// still unopened: the host shows the user one.
    async fn page_for(
        self: &Arc<Self>,
        needs: NeedsUser,
        done: Option<Done>,
    ) -> std::io::Result<Option<String>> {
        let at = self.listen().await?;
        let secret = random_secret();
        let url = format!("http://{at}/sign-in/{secret}");
        let mut asked = lock(&self.asked);
        asked.retain(|_, a| a.until > Instant::now());
        let pending = |a: &Asked| a.needs.site == needs.site && a.done.is_some() && !a.used;
        if done.is_some() && asked.values().any(pending) {
            return Ok(None);
        }
        let until = Instant::now() + SIGN_IN_WITHIN;
        asked.insert(
            secret,
            Asked {
                needs,
                done,
                until,
                used: false,
            },
        );
        Ok(Some(url))
    }

    /// For a host that can't open ssoxy's page: asks the user through `ask` whether to open the
    /// window, and opens it on a yes; with no way to ask, the link to ssoxy's page, for the user.
    /// What the agent should do, and what to ask the user, if anything.
    pub async fn offer(
        self: &Arc<Self>,
        needs: NeedsUser,
        ask: Option<&dyn Ask>,
    ) -> (String, Option<String>) {
        let cell = {
            let mut asking = lock(&self.asking);
            // Under `asking`: a question's answer lands in `open` or `declined` before it leaves.
            if let Some(no) = self.declined(&needs) {
                return (no, None);
            }
            if let Some(window) = ahead(&lock(&self.open), &needs.site) {
                return told(&needs, &window);
            }
            ask.map(|_| asking.entry(needs.site.clone()).or_default().clone())
        };
        let (Some(ask), Some(cell)) = (ask, cell) else {
            return self.link(needs).await;
        };
        let text = format!(
            "{} showed {} to ssoxy's browser, which runs without a window. Open it in a window so \
             you can {}? It closes by itself once you're through.",
            needs.site,
            needs.what,
            verb_at(&needs)
        );
        let init = || async {
            let answer = match ask.ask(&text).await {
                Some(true) => Answer::Open(self.window(needs.clone(), None)),
                Some(false) => {
                    lock(&self.declined).insert(needs.site.clone(), Instant::now());
                    Answer::No
                }
                None => Answer::Silent,
            };
            // Answered: a call from now on sees the window or the no, or asks anew.
            let mut asking = lock(&self.asking);
            if asking
                .get(&needs.site)
                .is_some_and(|c| Arc::ptr_eq(c, &cell))
            {
                asking.remove(&needs.site);
            }
            answer
        };
        let what = format!(
            "Waiting for the user to answer whether to open a window at {}",
            needs.site
        );
        let answer = crate::tools::reporting(&what, Duration::ZERO, cell.get_or_init(init)).await;
        match answer.clone() {
            Answer::Open(window) => told(&needs, &window),
            Answer::No => (self.declined(&needs).unwrap_or_default(), None),
            Answer::Silent => (
                format!(
                    "ssoxy asked the user whether to open a window of its browser at {}, so they \
                     can {}, and got no answer. Call this tool again to ask once more, or use \
                     another source.",
                    needs.site,
                    verb_at(&needs)
                ),
                None,
            ),
        }
    }

    /// What the agent hears while the user's no to a window at `needs`' site holds.
    fn declined(&self, needs: &NeedsUser) -> Option<String> {
        let since = lock(&self.declined)
            .get(&needs.site)
            .map(Instant::elapsed)
            .filter(|t| *t < DECLINED_FOR)?;
        Some(format!(
            "The user chose not to open a window of ssoxy's browser at {}, so ssoxy doesn't ask \
             again for {} more minute(s). Use another source, or ask the user to {} in their own \
             browser.",
            needs.site,
            (DECLINED_FOR - since).as_secs().div_ceil(60),
            verb_at(needs)
        ))
    }

    /// For a host that can't ask the user: a link to ssoxy's page in `user`, which opens the
    /// window.
    async fn link(self: &Arc<Self>, needs: NeedsUser) -> (String, Option<String>) {
        let (site, verb) = (needs.site.clone(), verb(&needs));
        let what = needs.what;
        // Without an elicitation, always a page of its own.
        let url = self
            .page_for(needs, None)
            .await
            .map(Option::unwrap_or_default);
        match url {
            Ok(url) => (
                format!(
                    "{site} showed {what} to ssoxy's browser, and this MCP host can't ask the \
                     user. Give them the link in `user`, and call this tool again once they say \
                     they're through. Don't open it yourself: it opens a window on their desktop."
                ),
                Some(format!(
                    "open {url} to have ssoxy show its browser in a window at {site}, where you \
                     can {verb}. The link works once, within {} minutes. Then tell your agent.",
                    SIGN_IN_WITHIN.as_secs() / 60
                )),
            ),
            Err(e) => (
                format!(
                    "{site} showed {what} to ssoxy's browser, and ssoxy could not start its \
                     sign-in page: {e:#}. Use another source."
                ),
                None,
            ),
        }
    }

    /// Opens the window for `needs`, unless one for its site is open or waiting already; `done`
    /// is the elicitation its end completes.
    fn window(self: &Arc<Self>, needs: NeedsUser, done: Option<Done>) -> Window {
        let first = {
            let mut open = lock(&self.open);
            if let Some(window) = ahead(&open, &needs.site) {
                let at = open.iter_mut().find(|(site, _)| *site == needs.site);
                at.expect("the site is in line").1.extend(done);
                return window;
            }
            let first = open.first().map(|(site, _)| site.clone());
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
        let (needs, done) = (a.needs.clone(), a.done.clone());
        drop(asked);
        let verb = verb(&needs);
        let opened = match self.window(needs, done) {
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

/// Where `site`'s window is in `open`, the line of windows, if it is there.
fn ahead(open: &[(String, Vec<Done>)], site: &str) -> Option<Window> {
    open.iter()
        .any(|(s, _)| s == site)
        .then(|| match open.first() {
            Some((first, _)) if first != site => Window::After(first.clone()),
            _ => Window::Joined,
        })
}

/// What the agent should do about `needs` with its site's window `window`, and what to ask the
/// user.
fn told(needs: &NeedsUser, window: &Window) -> (String, Option<String>) {
    let (site, verb, within) = (&needs.site, verb(needs), SIGN_IN_WITHIN.as_secs() / 60);
    let ends = format!(
        "It closes by itself once {site} lets ssoxy in, or when they close it (at most {within} \
         minutes); then call this tool again."
    );
    let (agent, user) = match window {
        Window::After(first) => (
            format!(
                "ssoxy's browser shows one window at a time, and the one at {first} is open: once \
                 the user is done there, one opens at {site}. Ask them to {verb} there (see \
                 `user`). {ends}"
            ),
            format!(
                "{verb} at {site} in a window of ssoxy's browser on your desktop. It opens once \
                 you are done with the one at {first}, and closes by itself once you're through."
            ),
        ),
        _ => (
            format!(
                "A window of ssoxy's browser is open on the user's desktop at {site}: ask them to \
                 {verb} there (see `user`). {ends}"
            ),
            format!(
                "{verb} at {site} in the window of ssoxy's browser on your desktop. It closes by \
                 itself once you're through."
            ),
        ),
    };
    (agent, Some(user))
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

    /// A user who answers every question with `answer` after a moment, `None` for no answer.
    #[derive(Default)]
    struct Says {
        answer: Option<bool>,
        asked: std::sync::atomic::AtomicUsize,
    }

    impl Ask for Says {
        fn ask<'a>(
            &'a self,
            _: &'a str,
        ) -> std::pin::Pin<Box<dyn Future<Output = Option<bool>> + Send + 'a>> {
            Box::pin(async {
                self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                self.answer
            })
        }
    }

    impl Says {
        fn asked(&self) -> usize {
            self.asked.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    #[tokio::test]
    async fn a_no_holds_for_ten_minutes() {
        let desk = Desk::new(Arc::new(walled_web()));
        let no = Says {
            answer: Some(false),
            ..Default::default()
        };
        for _ in 0..2 {
            let (agent, user) = desk.offer(needs("shop.test"), Some(&no)).await;
            assert_eq!(
                agent,
                "The user chose not to open a window of ssoxy's browser at shop.test, so ssoxy \
                 doesn't ask again for 10 more minute(s). Use another source, or ask the user to \
                 sign in to shop.test in their own browser."
            );
            assert_eq!(user, None);
        }
        assert_eq!(no.asked(), 1);
        // Another site is asked about.
        desk.offer(needs("other.test"), Some(&no)).await;
        assert_eq!(no.asked(), 2);
        assert!(windows(&desk.web).is_empty());
    }

    #[tokio::test]
    async fn no_answer_is_not_a_no() {
        let desk = Desk::new(Arc::new(walled_web()));
        let away = Says::default();
        for asked in [1, 2] {
            let (agent, user) = desk.offer(needs("shop.test"), Some(&away)).await;
            assert!(agent.contains("and got no answer"), "{agent}");
            assert_eq!(user, None);
            // Asked again on the next call: nobody said no.
            assert_eq!(away.asked(), asked);
        }
        assert!(windows(&desk.web).is_empty());
    }

    #[tokio::test]
    async fn parallel_calls_for_a_site_ask_once_and_open_one_window() {
        let desk = Desk::new(Arc::new(walled_web()));
        let gate = crate::tools::tests::gate(&desk.web);
        let held = gate.lock().await;
        let yes = Says {
            answer: Some(true),
            ..Default::default()
        };
        let calls = (0..5).map(|_| desk.offer(needs("shop.test"), Some(&yes)));
        for (agent, user) in futures_util::future::join_all(calls).await {
            assert!(
                agent.starts_with(
                    "A window of ssoxy's browser is open on the user's desktop at shop.test"
                ),
                "{agent}"
            );
            assert!(user.is_some_and(|u| u.starts_with("sign in at shop.test")));
        }
        // And one more while it is open.
        desk.offer(needs("shop.test"), Some(&yes)).await;
        assert_eq!(yes.asked(), 1);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(windows(&desk.web).len(), 1);
        drop(held);
    }

    #[tokio::test]
    async fn a_second_sites_window_says_it_waits_for_the_first() {
        let desk = Desk::new(Arc::new(walled_web()));
        let gate = crate::tools::tests::gate(&desk.web);
        let held = gate.lock().await;
        let yes = Says {
            answer: Some(true),
            ..Default::default()
        };
        desk.offer(needs("first.test"), Some(&yes)).await;
        let (agent, user) = desk.offer(needs("second.test"), Some(&yes)).await;
        assert!(
            agent.starts_with(
                "ssoxy's browser shows one window at a time, and the one at first.test is open"
            ),
            "{agent}"
        );
        assert!(user.is_some_and(|u| u.contains("once you are done with the one at first.test")));
        // A third names the window that is open, and so does the second, asked again.
        for site in ["third.test", "second.test"] {
            let (agent, _) = desk.offer(needs(site), Some(&yes)).await;
            assert!(agent.contains("the one at first.test is open"), "{agent}");
        }
        // The second wasn't asked about again while it waits.
        assert_eq!(yes.asked(), 3);
        drop(held);
    }

    #[tokio::test]
    async fn a_host_that_cant_ask_gets_a_link_and_no_window() {
        let desk = Desk::new(Arc::new(walled_web()));
        let (agent, user) = desk.offer(needs("shop.test"), None).await;
        assert!(agent.contains("Don't open it yourself"), "{agent}");
        let user = user.unwrap();
        assert!(user.starts_with("open http://127.0.0.1:"), "{user}");
        assert!(user.contains("/sign-in/"), "{user}");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(windows(&desk.web).is_empty());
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
