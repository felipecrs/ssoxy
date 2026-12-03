//! `serve` (ADR 0014) as an MCP host drives it: 401 pointing at the metadata, sign-in through
//! ssoxy's page, a token that reaches the site with the session, and 401 again once the session
//! ends at the site, with the refresh token refused. Then each check that keeps others out.
use serde_json::{Value, json};
use ssoxy_core::cookie::{CookieSource, Found};
use ssoxy_core::expiry::login::SignIn;
use ssoxy_core::serve::{ServeArgs, start};
use ssoxy_core::testkit::{Login, SESSION_VALUE};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// RFC 7636 appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const REDIRECT: &str = "http://127.0.0.1:9/callback";
const CALL: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;

/// A site that answers MCP calls only with the session cookie and while `open`, like one whose
/// session can end on its side.
async fn site(open: Arc<AtomicBool>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut buf = vec![0; 16384];
            let n = conn.read(&mut buf).await.unwrap();
            let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            let answer = if open.load(Ordering::SeqCst)
                && head.contains(&format!("sid={SESSION_VALUE}"))
            {
                let body = r#"{"jsonrpc":"2.0","id":1,"result":{"site":"ok"}}"#;
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                     connection: close\r\n\r\n{body}",
                    body.len()
                )
            } else {
                "HTTP/1.1 401 Unauthorized\r\ncontent-length: 6\r\nconnection: close\r\n\r\nlog in"
                    .to_owned()
            };
            let _ = conn.write_all(answer.as_bytes()).await;
        }
    });
    origin
}

/// [`Login`] read from Firefox, which must be quit after signing in, and whose login page only
/// counts how often it was opened.
#[derive(Default)]
struct Firefox {
    login: Login,
    opened: AtomicUsize,
}

impl CookieSource for Firefox {
    fn load(&self, target: &url::Url) -> anyhow::Result<Found> {
        self.login.load(target)
    }
    fn open_login(&self, _: &url::Url) {
        self.opened.fetch_add(1, Ordering::SeqCst);
    }
    fn sign_in(&self) -> SignIn {
        SignIn {
            browser: "Firefox".into(),
            then: Some("quit Firefox".into()),
            ..SignIn::default()
        }
    }
}

fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

async fn json(resp: reqwest::Response) -> Value {
    serde_json::from_slice(&resp.bytes().await.unwrap()).unwrap()
}

/// The value of the hidden input `name` on the sign-in page.
fn hidden<'a>(html: &'a str, name: &str) -> &'a str {
    let at = html.find(&format!(r#"name="{name}" value=""#)).unwrap() + name.len() + 15;
    &html[at..at + html[at..].find('"').unwrap()]
}

/// The query of a redirect's Location.
fn location(resp: &reqwest::Response) -> (String, HashMap<String, String>) {
    let to: url::Url = resp.headers()["location"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let q = to.query_pairs().into_owned().collect();
    (to.as_str().split('?').next().unwrap().to_owned(), q)
}

/// `serve` for a site, as a host sees it.
struct Serve {
    base: String,
    http: reqwest::Client,
    open: Arc<AtomicBool>,
    browser: Arc<Firefox>,
    _state: tempfile::TempDir,
}

impl Serve {
    /// Signed out at first.
    async fn start() -> Self {
        let open = Arc::new(AtomicBool::new(false));
        let site = site(open.clone()).await;
        let browser = Arc::new(Firefox::default());
        let state = tempfile::tempdir().unwrap();
        let args = ServeArgs {
            url: format!("{site}/mcp").parse().unwrap(),
            port: 0,
            login_url: None,
            state_dir: Some(state.path().to_owned()),
        };
        let port = start(args, browser.clone()).await.unwrap();
        Serve {
            base: format!("http://127.0.0.1:{port}"),
            http: client(),
            open,
            browser,
            _state: state,
        }
    }

    fn sign_in_at_the_site(&self, yes: bool) {
        self.open.store(yes, Ordering::SeqCst);
        self.browser.login.0.store(yes, Ordering::SeqCst);
    }

    fn post(&self, path: &str, body: String) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}{path}", self.base))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
    }

    async fn register(&self) -> String {
        register(&self.http, &self.base, "Test host").await
    }

    /// The authorization request's query, with `changes` over a valid one.
    fn query(&self, client_id: &str, changes: &[(&str, &str)]) -> String {
        let mcp = format!("{}/mcp", self.base);
        let mut q = vec![
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", REDIRECT),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("state", "st-1"),
            ("resource", &mcp),
        ];
        for (k, v) in changes {
            q.retain(|(key, _)| key != k);
            q.push((k, v));
        }
        form(&q)
    }

    async fn authorize(&self, query: &str) -> reqwest::Response {
        let url = format!("{}/authorize?{query}", self.base);
        self.http.get(url).send().await.unwrap()
    }

    /// Allow on a page for `client_id`, signed in: the code.
    async fn code(&self, client_id: &str) -> String {
        let page = self.authorize(&self.query(client_id, &[])).await;
        let html = page.text().await.unwrap();
        let allow = form(&[("id", hidden(&html, "id")), ("action", "allow")]);
        let resp = self.post("/authorize", allow);
        let resp = resp.header("origin", &self.base).send().await.unwrap();
        assert_eq!(resp.status(), 303);
        location(&resp).1["code"].clone()
    }

    async fn token(&self, pairs: &[(&str, &str)]) -> reqwest::Response {
        self.post("/token", form(pairs)).send().await.unwrap()
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

/// A client named `name`. The `client_id` holds the registration, so the same one gives the same.
async fn register(http: &reqwest::Client, base: &str, name: &str) -> String {
    let resp = http
        .post(format!("{base}/register"))
        .header("content-type", "application/json")
        .body(format!(
            r#"{{"client_name":"{name}","redirect_uris":["{REDIRECT}"]}}"#
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    json(resp).await["client_id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_host_signs_in_through_ssoxy_and_is_sent_back_when_the_session_ends() {
    let s = Serve::start().await;
    let (base, http) = (&s.base, &s.http);

    // Signed out: 401 pointing at the resource metadata, which names ssoxy as the server.
    let resp = http
        .post(format!("{base}/mcp"))
        .body(CALL)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
    let challenge = resp.headers()["www-authenticate"]
        .to_str()
        .unwrap()
        .to_owned();
    let prm = format!("{base}/.well-known/oauth-protected-resource/mcp");
    assert!(
        challenge.contains(&format!(r#"resource_metadata="{prm}""#)),
        "{challenge}"
    );
    let meta = json(http.get(&prm).send().await.unwrap()).await;
    assert_eq!(meta["resource"], format!("{base}/mcp"));
    assert_eq!(meta["authorization_servers"][0], base.as_str());
    let meta = json(
        http.get(format!("{base}/.well-known/oauth-authorization-server"))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(meta["code_challenge_methods_supported"][0], "S256");
    assert_eq!(meta["client_id_metadata_document_supported"], true);
    // A web page cannot call the MCP endpoint.
    let resp = http
        .post(format!("{base}/mcp"))
        .header("origin", "https://evil.example")
        .body(CALL)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);

    // Register, then open the sign-in page.
    let client_id = s.register().await;
    let query = s.query(&client_id, &[]);
    let resp = s.authorize(&query).await;
    // Same-origin, so Chromium sends the page's Origin with the form instead of `null`.
    assert_eq!(resp.headers()["referrer-policy"], "same-origin");
    let html = resp.text().await.unwrap();
    assert!(html.contains("<b>Test host</b>"), "{html}");
    assert!(
        html.contains("takes you back to http://127.0.0.1:9."),
        "{html}"
    );
    let id = hidden(&html, "id").to_owned();
    // The page signs in where ssoxy reads, which need not be the browser showing it.
    assert!(
        html.contains("Open the sign-in page in Firefox")
            && html.contains(
                "then quit Firefox. If Firefox shows this page, copy its address first and open \
                 it in another browser"
            ),
        "{html}"
    );
    let opener = format!("{base}/authorize/login?id={id}");
    for origin in [None, Some("null"), Some("https://evil.example")] {
        let mut req = http.post(&opener);
        if let Some(o) = origin {
            req = req.header("origin", o);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 404, "only ssoxy's page opens the login page");
    }
    let resp = http
        .post(&opener)
        .header("origin", base)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    let deadline = Instant::now() + Duration::from_secs(5);
    while s.browser.opened.load(Ordering::SeqCst) != 1 {
        assert!(Instant::now() < deadline, "the login page never opened");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let session = |id: &str, site: &str| {
        http.get(format!("{base}/authorize/session?id={id}"))
            .header("sec-fetch-site", site)
            .send()
    };
    assert_eq!(session(&id, "cross-site").await.unwrap().status(), 404);
    // The page says itself that the user is signed out: the proxy's text for that is the host's.
    let out = json(session(&id, "same-origin").await.unwrap()).await;
    assert_eq!(
        (&out["signed_in"], &out["message"]),
        (&json!(false), &json!(""))
    );
    // Allow while still signed out goes back to a new page, so a reload posts nothing.
    let allow = form(&[("id", &id), ("action", "allow")]);
    let resp = s
        .post("/authorize", allow)
        .header("origin", base)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 303);
    assert_eq!(
        resp.headers()["location"].to_str().unwrap(),
        format!("/authorize?{query}")
    );
    assert_eq!(session(&id, "same-origin").await.unwrap().status(), 404);
    let html = s.authorize(&query).await.text().await.unwrap();
    let id = hidden(&html, "id").to_owned();

    // Sign in at the site: the page notices, and Allow sends the host its code.
    s.sign_in_at_the_site(true);
    let deadline = Instant::now() + Duration::from_secs(15);
    while json(session(&id, "same-origin").await.unwrap()).await["signed_in"] != true {
        assert!(Instant::now() < deadline, "the page never saw the session");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let allow = form(&[("id", &id), ("action", "allow")]);
    // Chromium sends `null` for a page that hides its origin; nothing else may post the form.
    for origin in [None, Some("null"), Some("http://localhost:1")] {
        let mut req = s.post("/authorize", allow.clone());
        if let Some(o) = origin {
            req = req.header("origin", o);
        }
        assert_eq!(req.send().await.unwrap().status(), 403, "{origin:?}");
    }
    let resp = s
        .post("/authorize", allow)
        .header("origin", base)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 303);
    let (to, q) = location(&resp);
    assert_eq!(to, REDIRECT);
    assert_eq!(
        (q["state"].as_str(), q["iss"].as_str()),
        ("st-1", base.as_str())
    );

    // The code, with the verifier, buys a token once.
    let mcp = format!("{base}/mcp");
    let exchange = [
        ("grant_type", "authorization_code"),
        ("code", &q["code"]),
        ("client_id", &client_id),
        ("redirect_uri", REDIRECT),
        ("code_verifier", VERIFIER),
        ("resource", &mcp),
    ];
    let tokens = json(s.token(&exchange).await).await;
    assert!(tokens["access_token"].is_string(), "{tokens}");
    let access = tokens["access_token"].as_str().unwrap().to_owned();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
    let again = s.token(&exchange).await;
    assert_eq!(again.status(), 400);
    assert_eq!(json(again).await["error"], "invalid_grant");

    // With the token, calls reach the site with the session.
    let resp = http
        .post(format!("{base}/mcp"))
        .bearer_auth(&access)
        .body(CALL)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(json(resp).await["result"]["site"], "ok");

    // The session ends at the site: 401 with invalid_token, and the refresh token is refused, so
    // the host shows that it needs signing in again.
    s.sign_in_at_the_site(false);
    let resp = http
        .post(format!("{base}/mcp"))
        .bearer_auth(&access)
        .body(CALL)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
    let challenge = resp.headers()["www-authenticate"].to_str().unwrap();
    assert!(
        challenge.contains(r#"error="invalid_token""#)
            && challenge.contains("sign in again from your MCP host"),
        "{challenge}"
    );
    let resp = s
        .token(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client_id),
        ])
        .await;
    assert_eq!(resp.status(), 400);
    assert_eq!(json(resp).await["error"], "invalid_grant");
}

#[tokio::test]
async fn deny_tells_the_host() {
    let s = Serve::start().await;
    let client_id = s.register().await;
    let html = s.authorize(&s.query(&client_id, &[])).await;
    let html = html.text().await.unwrap();
    let deny = form(&[("id", hidden(&html, "id")), ("action", "deny")]);
    let resp = s.post("/authorize", deny).header("origin", &s.base);
    let resp = resp.send().await.unwrap();
    assert_eq!(resp.status(), 303);
    let (to, q) = location(&resp);
    assert_eq!(
        (to.as_str(), q["error"].as_str(), q["state"].as_str()),
        (REDIRECT, "access_denied", "st-1")
    );
}

fn pairs<'a>(f: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    f.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

#[tokio::test]
async fn a_code_is_only_for_its_verifier_client_and_redirect() {
    let s = Serve::start().await;
    s.sign_in_at_the_site(true);
    let client_id = s.register().await;
    let other_client = register(&s.http, &s.base, "Other host").await;
    let refused = |resp: reqwest::Response| async move {
        assert_eq!(resp.status(), 400);
        json(resp).await["error"].clone()
    };
    let exchange = |code: String, changes: Vec<(&'static str, String)>| {
        let mut f: Vec<(&str, String)> = vec![
            ("grant_type", "authorization_code".into()),
            ("client_id", client_id.clone()),
            ("redirect_uri", REDIRECT.into()),
            ("code_verifier", VERIFIER.into()),
        ];
        for (k, v) in changes {
            f.retain(|(key, _)| *key != k);
            f.push((k, v));
        }
        f.push(("code", code));
        f
    };

    for changes in [
        vec![(
            "code_verifier",
            "a-verifier-of-43-characters-or-more-000000".into(),
        )],
        vec![("code_verifier", String::new())],
        vec![("client_id", other_client.clone())],
        vec![("redirect_uri", "http://127.0.0.1:9/other".into())],
        vec![("resource", "http://127.0.0.1:1/mcp".into())],
    ] {
        let code = s.code(&client_id).await;
        let what = format!("{changes:?}");
        let f = exchange(code.clone(), changes);
        let resp = s.token(&pairs(&f)).await;
        assert_eq!(resp.status(), 400, "{what}");
        let error = refused(resp).await;
        let want = if what.contains("resource") {
            "invalid_target"
        } else {
            "invalid_grant"
        };
        assert_eq!(error, want, "{what}");
        if want == "invalid_grant" {
            // A code tried with the wrong verifier, client or redirect is used up.
            let f = exchange(code, vec![]);
            assert_eq!(refused(s.token(&pairs(&f)).await).await, "invalid_grant");
        }
    }
    let f = exchange(s.code(&client_id).await, vec![]);
    assert_eq!(s.token(&pairs(&f)).await.status(), 200);
}

#[tokio::test]
async fn a_bad_request_goes_back_to_the_host_once_the_redirect_is_known() {
    let s = Serve::start().await;
    let client_id = s.register().await;
    for (change, error) in [
        (("response_type", "token"), "unsupported_response_type"),
        (("code_challenge_method", "plain"), "invalid_request"),
        (("code_challenge", ""), "invalid_request"),
        (("resource", "http://127.0.0.1:1/mcp"), "invalid_target"),
    ] {
        let resp = s.authorize(&s.query(&client_id, &[change])).await;
        assert_eq!(resp.status(), 303, "{change:?}");
        let (to, q) = location(&resp);
        assert_eq!(to, REDIRECT);
        assert_eq!(
            (q["error"].as_str(), q["state"].as_str(), q["iss"].as_str()),
            (error, "st-1", s.base.as_str()),
            "{change:?}"
        );
    }
    // A redirect the client did not register is never followed.
    let other = s.query(&client_id, &[("redirect_uri", "http://127.0.0.1:9/other")]);
    assert_eq!(s.authorize(&other).await.status(), 400);
}

#[tokio::test]
async fn only_this_endpoint_s_host_is_answered() {
    let s = Serve::start().await;
    let port = s.base.rsplit(':').next().unwrap();
    for host in [
        format!("evil.example:{port}"),
        format!("127.0.0.1:{}", port.parse::<u16>().unwrap() + 1),
        "127.0.0.1".into(),
    ] {
        let resp = s
            .http
            .get(format!("{}/.well-known/oauth-authorization-server", s.base))
            .header("host", &host)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 403, "{host}");
    }
    let resp = s
        .http
        .get(format!("{}/.well-known/oauth-authorization-server", s.base))
        .header("host", format!("LOCALHOST:{port}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        json(resp).await["issuer"],
        format!("http://localhost:{port}")
    );
}

/// A client named by its metadata document's URL: only an https URL with a path is fetched, and a
/// document that could not be fetched is not fetched again for a while.
#[tokio::test]
async fn a_metadata_document_client_must_be_https_and_a_failed_fetch_is_kept() {
    let s = Serve::start().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let fetches = Arc::new(AtomicUsize::new(0));
    let counted = fetches.clone();
    tokio::spawn(async move {
        loop {
            // Not TLS, so every fetch fails.
            let (conn, _) = listener.accept().await.unwrap();
            counted.fetch_add(1, Ordering::SeqCst);
            drop(conn);
        }
    });
    let s = &s;
    let page = |client_id: String| async move {
        let resp = s.authorize(&s.query(&client_id, &[])).await;
        assert_eq!(resp.status(), 400, "{client_id}");
        resp.text().await.unwrap()
    };
    for (id, why) in [
        (
            format!("http://127.0.0.1:{port}/client.json"),
            "does not know this client_id",
        ),
        (
            format!("https://127.0.0.1:{port}"),
            "an https URL with a path",
        ),
        (
            format!("https://127.0.0.1:{port}/"),
            "an https URL with a path",
        ),
        (
            format!("https://127.0.0.1:{port}/a/../c.json"),
            "an https URL with a path",
        ),
        (
            format!("https://u@127.0.0.1:{port}/c.json"),
            "an https URL with a path",
        ),
        (
            format!("https://127.0.0.1:{port}/{}", "a".repeat(4096)),
            "too long",
        ),
    ] {
        let html = page(id.clone()).await;
        assert!(html.contains(why), "{id}: {html}");
    }
    assert_eq!(fetches.load(Ordering::SeqCst), 0);
    let id = format!("https://127.0.0.1:{port}/client.json");
    let html = page(id.clone()).await;
    assert!(html.contains("could not fetch the client"), "{html}");
    assert!(page(id).await.contains("could not fetch the client"));
    assert_eq!(fetches.load(Ordering::SeqCst), 1, "fetched once, kept");
}

#[tokio::test]
async fn the_oldest_page_closes_past_the_cap() {
    let s = Serve::start().await;
    let client_id = s.register().await;
    let query = s.query(&client_id, &[]);
    let mut ids = Vec::new();
    for _ in 0..65 {
        let html = s.authorize(&query).await.text().await.unwrap();
        ids.push(hidden(&html, "id").to_owned());
    }
    let session = |id: &str| {
        s.http
            .get(format!("{}/authorize/session?id={id}", s.base))
            .send()
    };
    assert_eq!(session(&ids[0]).await.unwrap().status(), 404);
    assert_eq!(session(&ids[1]).await.unwrap().status(), 200);
    assert_eq!(session(&ids[64]).await.unwrap().status(), 200);
}

/// Another loopback address is refused before HTTP, even this user's: another user's socket there
/// can share its port with one of this user's connections. macOS has only 127.0.0.1 by default.
#[cfg(not(target_os = "macos"))]
#[tokio::test]
async fn a_connection_from_another_loopback_address_gets_no_answer() {
    let s = Serve::start().await;
    let ours: std::net::SocketAddr = s.base.trim_start_matches("http://").parse().unwrap();
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.2:0".parse().unwrap()).unwrap();
    let mut conn = socket.connect(ours).await.unwrap();
    let get = "GET /.well-known/oauth-authorization-server HTTP/1.1\r\nhost: x\r\n\r\n";
    // The write may fail once ssoxy has closed the connection.
    let _ = conn.write_all(get.as_bytes()).await;
    let mut answer = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(10), conn.read_to_end(&mut answer));
    let _ = read.await.expect("ssoxy closes the connection");
    assert!(answer.is_empty(), "{}", String::from_utf8_lossy(&answer));
}

#[tokio::test]
async fn a_client_registered_before_a_restart_still_signs_in() {
    let site = site(Arc::new(AtomicBool::new(false))).await;
    let state = tempfile::tempdir().unwrap();
    let serve = || {
        let args = ServeArgs {
            url: format!("{site}/mcp").parse().unwrap(),
            port: 0,
            login_url: None,
            state_dir: Some(state.path().to_owned()),
        };
        start(args, Arc::new(Firefox::default()))
    };
    // Two instances with nothing in common stand in for one before and after a restart.
    let (before, after) = (serve().await.unwrap(), serve().await.unwrap());
    let http = client();
    let client_id = register(&http, &format!("http://127.0.0.1:{before}"), "Test host").await;
    let page = |client_id: &str, redirect: &str| {
        let base = format!("http://127.0.0.1:{after}");
        let query = form(&[
            ("response_type", "code"),
            ("client_id", client_id),
            ("redirect_uri", redirect),
            ("code_challenge", CHALLENGE),
            ("code_challenge_method", "S256"),
            ("resource", &format!("{base}/mcp")),
        ]);
        http.get(format!("{base}/authorize?{query}")).send()
    };
    let resp = page(&client_id, REDIRECT).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("<b>Test host</b>"));
    // Only the redirect it registered.
    let other = "http://127.0.0.1:9/elsewhere";
    assert_eq!(page(&client_id, other).await.unwrap().status(), 400);
    assert_eq!(page("made-up", REDIRECT).await.unwrap().status(), 400);
}

/// `serve` stopped and started again on its port keeps the tokens it issued, so a host's calls
/// still go through.
#[test]
fn a_token_still_works_after_a_restart() {
    let open = Arc::new(AtomicBool::new(true));
    let browser = Arc::new(Firefox::default());
    browser.login.0.store(true, Ordering::SeqCst);
    let state = tempfile::tempdir().unwrap();
    let here = tokio::runtime::Runtime::new().unwrap();
    let site = here.block_on(site(open));
    let args = |port| ServeArgs {
        url: format!("{site}/mcp").parse().unwrap(),
        port,
        login_url: None,
        state_dir: Some(state.path().to_owned()),
    };
    let first = tokio::runtime::Runtime::new().unwrap();
    let port = first.block_on(start(args(0), browser.clone())).unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let http = client();
    let call = |access: String| {
        let req = http.post(format!("{base}/mcp")).bearer_auth(access);
        async move { req.body(CALL).send().await.unwrap().status() }
    };
    let access = here.block_on(async {
        let s = Serve {
            base: base.clone(),
            http: http.clone(),
            open: Arc::default(),
            browser: browser.clone(),
            _state: tempfile::tempdir().unwrap(),
        };
        let client_id = s.register().await;
        let code = s.code(&client_id).await;
        let tokens = s
            .token(&[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("client_id", &client_id),
                ("code_verifier", VERIFIER),
            ])
            .await;
        let tokens = json(tokens).await;
        tokens["access_token"].as_str().unwrap().to_owned()
    });
    assert_eq!(here.block_on(call(access.clone())), 200);

    // Stopping the runtime closes the listener and drops everything but the file.
    first.shutdown_timeout(Duration::from_secs(10));
    let second = tokio::runtime::Runtime::new().unwrap();
    let again = second.block_on(start(args(port), browser)).unwrap();
    assert_eq!(again, port);
    assert_eq!(here.block_on(call(access)), 200);
    assert_eq!(here.block_on(call("made-up".into())), 401);
}
