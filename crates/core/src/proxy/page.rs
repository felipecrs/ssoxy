//! The `mcp` bridge's sign-in page (ADR 0014): where a host that signs in through a URL (MCP's URL
//! elicitation) sends the user. It is `serve`'s page without the Allow form, since the host already
//! has the bridge and only waits for the session. Like `serve`, it answers only the user's own
//! programs, at the proxy's own address.

use super::{State, base_of, same};
use crate::{
    run::random_secret,
    serve::{self, SignInPage, peer},
    upstream::{RespBody, Upstream, http_client},
};
use hyper::{Method, Request, Response, StatusCode, body::Incoming, header};
use serde_json::json;
use std::sync::Arc;

/// Where the page is on the proxy's address. Its checks go to `/session`, its button to `/login`.
const ROUTE: &str = "/.ssoxy/sign-in";

pub(super) struct Page {
    /// In the page's address, so that only a page ssoxy gave out is answered.
    id: String,
    /// For the page's checks, which go through the proxy as the bridge's requests do.
    client: reqwest::Client,
}

impl Page {
    pub(super) fn new() -> anyhow::Result<Self> {
        let client = http_client()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            id: random_secret(),
            client,
        })
    }

    /// The page's address on the proxy at `local_url`.
    pub(super) fn url(&self, local_url: &str) -> String {
        format!("{local_url}{ROUTE}?id={}", self.id)
    }
}

/// The answer to a request for the page, its check or its button; `None` for any other path.
pub(super) async fn answer<U: Upstream>(
    state: &Arc<State<U>>,
    page: &Page,
    req: &Request<Incoming>,
    peer: std::net::SocketAddr,
) -> Option<Response<RespBody>> {
    let path = req.uri().path();
    let part = path.strip_prefix(ROUTE)?;
    if !part.is_empty() && !part.starts_with('/') {
        return None;
    }
    // Against DNS rebinding, as for the proxy itself.
    let authority = req
        .uri()
        .authority()
        .map(|a| a.as_str())
        .or_else(|| req.headers().get(header::HOST)?.to_str().ok());
    if authority.and_then(|a| base_of(state, a)).as_ref() != Some(&state.local_url) {
        return Some(serve::text(StatusCode::FORBIDDEN, "ssoxy: bad Host header"));
    }
    let id = url::form_urlencoded::parse(req.uri().query().unwrap_or("").as_bytes())
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default();
    let not_found = || Some(serve::text(StatusCode::NOT_FOUND, "not found"));
    // Before the owner check, which runs `lsof` on macOS.
    if !same(&id, &page.id) {
        return not_found();
    }
    let port = state.local_url.rsplit(':').next()?.parse().ok()?;
    if !tokio::task::spawn_blocking(move || peer::same_user(peer, port))
        .await
        .unwrap_or(false)
    {
        eprintln!(
            "ssoxy: refused a connection from {peer}: ssoxy could not tell it comes from a program \
             of this user's on this system"
        );
        return Some(serve::text(
            StatusCode::FORBIDDEN,
            "ssoxy: this page answers only your own programs, and ssoxy could not tell this \
             browser is one. A browser on the other side of WSL from ssoxy counts as another \
             user's: open the page on the same side.",
        ));
    }
    let login = state.args.login_url.as_ref().unwrap_or(&state.target);
    match (req.method(), part) {
        (&Method::GET, "") => {
            let done = format!(
                "<p>You are signed in to {}. Go back to your MCP host; if it has not gone on by \
                 itself, try again there.</p>",
                serve::esc(&state.target_origin)
            );
            let html = SignInPage {
                site: &state.target_origin,
                login,
                who: "Your MCP host",
                route: ROUTE,
                id: &page.id,
                done: &done,
            };
            Some(html.render(state.upstream.sign_in()))
        }
        // Only the page reads it, so another site cannot make ssoxy read the session.
        (&Method::GET, "/session")
            if req
                .headers()
                .get("sec-fetch-site")
                .is_none_or(|v| v == "same-origin") =>
        {
            let endpoint = format!(
                "{}{}",
                state.local_url,
                &state.target[url::Position::BeforePath..]
            );
            let out = serve::probe(&page.client, &endpoint, &state.secret, false).await;
            let unreadable = out
                .as_ref()
                .is_some_and(|(code, _)| code == super::SESSION_UNREADABLE);
            let reply = json!({ "signed_in": out.is_none(), "message": serve::on_page(out.as_ref()),
                "unreadable": unreadable });
            Some(serve::json_reply(StatusCode::OK, reply))
        }
        // The button on the page, and nothing another site posts.
        (&Method::POST, "/login") if serve::from_page(&state.local_url, req) => {
            let (state, login) = (Arc::clone(state), login.clone());
            // Opening a browser can block (xdg-open waits on some desktops).
            tokio::task::spawn_blocking(move || state.upstream.open_login(&login));
            Some(
                Response::builder()
                    .status(StatusCode::NO_CONTENT)
                    .body(serve::empty())
                    .unwrap(),
            )
        }
        _ => not_found(),
    }
}
