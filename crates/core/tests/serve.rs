//! `serve` (ADR 0014) as an MCP host drives it: 401 pointing at the metadata, sign-in through
//! ssoxy's page, a token that reaches the site with the session, and 401 again once the session
//! ends at the site, with the refresh token refused.
use serde_json::{Value, json};
use ssoxy_core::cookie::{CookieSource, Found};
use ssoxy_core::expiry::login::SignIn;
use ssoxy_core::serve::{ServeArgs, start};
use ssoxy_core::testkit::{Login, SESSION_VALUE};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// RFC 7636 appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const REDIRECT: &str = "http://127.0.0.1:9/callback";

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

#[tokio::test]
async fn a_host_signs_in_through_ssoxy_and_is_sent_back_when_the_session_ends() {
    let open = Arc::new(AtomicBool::new(false));
    let site = site(open.clone()).await;
    let browser = Arc::new(Firefox::default());
    let login = &browser.login;
    let state = tempfile::tempdir().unwrap();
    let args = ServeArgs {
        url: format!("{site}/mcp").parse().unwrap(),
        port: 0,
        login_url: None,
        state_dir: Some(state.path().to_owned()),
    };
    let port = start(args, browser.clone()).await.unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let post = |path: &str, body: String| {
        http.post(format!("{base}{path}"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
    };
    let call = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;

    // Signed out: 401 pointing at the resource metadata, which names ssoxy as the server.
    let resp = http
        .post(format!("{base}/mcp"))
        .body(call)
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
    assert_eq!(meta["authorization_servers"][0], base);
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
        .body(call)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);

    // Register, then open the sign-in page.
    let resp = http
        .post(format!("{base}/register"))
        .header("content-type", "application/json")
        .body(format!(
            r#"{{"client_name":"Test host","redirect_uris":["{REDIRECT}"]}}"#
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let client_id = json(resp).await["client_id"].as_str().unwrap().to_owned();
    let mcp = format!("{base}/mcp");
    let query = form(&[
        ("response_type", "code"),
        ("client_id", &client_id),
        ("redirect_uri", REDIRECT),
        ("code_challenge", CHALLENGE),
        ("code_challenge_method", "S256"),
        ("state", "st-1"),
        ("resource", &mcp),
    ]);
    let html = http
        .get(format!("{base}/authorize?{query}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(html.contains("<b>Test host</b>"), "{html}");
    let (id, nonce) = (
        hidden(&html, "id").to_owned(),
        hidden(&html, "nonce").to_owned(),
    );
    // The page signs in where ssoxy reads, which need not be the browser showing it.
    assert!(
        html.contains("Open the sign-in page in Firefox")
            && html.contains("then quit Firefox. If that closes this page"),
        "{html}"
    );
    let opener = format!("{base}/authorize/login?id={id}");
    let resp = http.post(&opener).send().await.unwrap();
    assert_eq!(resp.status(), 404, "only ssoxy's page opens the login page");
    let resp = http
        .post(&opener)
        .header("origin", &base)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 204);
    let deadline = Instant::now() + Duration::from_secs(5);
    while browser.opened.load(Ordering::SeqCst) != 1 {
        assert!(Instant::now() < deadline, "the login page never opened");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let session = || {
        http.get(format!("{base}/authorize/session?id={id}"))
            .header("sec-fetch-site", "same-origin")
            .send()
    };
    // The page says itself that the user is signed out: the proxy's text for that is the host's.
    let out = json(session().await.unwrap()).await;
    assert_eq!(
        (&out["signed_in"], &out["message"]),
        (&json!(false), &json!(""))
    );
    // Allow while still signed out shows the page again instead of a code.
    let allow = form(&[("id", &id), ("nonce", &nonce), ("action", "allow")]);
    let resp = post("/authorize", allow.clone())
        .header("origin", &base)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Sign in at the site: the page notices, and Allow sends the host its code.
    login.0.store(true, Ordering::SeqCst);
    open.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(15);
    while json(session().await.unwrap()).await["signed_in"] != true {
        assert!(Instant::now() < deadline, "the page never saw the session");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let resp = post("/authorize", allow.clone()).send().await.unwrap();
    assert_eq!(resp.status(), 403, "a POST without our Origin is refused");
    let resp = post("/authorize", allow)
        .header("origin", &base)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 303);
    let back: url::Url = resp.headers()["location"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    let q: std::collections::HashMap<_, _> = back.query_pairs().into_owned().collect();
    assert_eq!(back.as_str().split('?').next(), Some(REDIRECT));
    assert_eq!(
        (q["state"].as_str(), q["iss"].as_str()),
        ("st-1", base.as_str())
    );

    // The code, with the verifier, buys a token once.
    let exchange = form(&[
        ("grant_type", "authorization_code"),
        ("code", &q["code"]),
        ("client_id", &client_id),
        ("redirect_uri", REDIRECT),
        ("code_verifier", VERIFIER),
        ("resource", &mcp),
    ]);
    let tokens = json(post("/token", exchange.clone()).send().await.unwrap()).await;
    assert!(tokens["access_token"].is_string(), "{tokens}");
    let access = tokens["access_token"].as_str().unwrap().to_owned();
    let refresh = tokens["refresh_token"].as_str().unwrap().to_owned();
    let again = post("/token", exchange).send().await.unwrap();
    assert_eq!(again.status(), 400);
    assert_eq!(json(again).await["error"], "invalid_grant");

    // With the token, calls reach the site with the session.
    let resp = http
        .post(format!("{base}/mcp"))
        .bearer_auth(&access)
        .body(call)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(json(resp).await["result"]["site"], "ok");

    // The session ends at the site: 401 with invalid_token, and the refresh token is refused, so
    // the host shows that it needs signing in again.
    open.store(false, Ordering::SeqCst);
    login.0.store(false, Ordering::SeqCst);
    let resp = http
        .post(format!("{base}/mcp"))
        .bearer_auth(&access)
        .body(call)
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
    let resp = post(
        "/token",
        form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh),
            ("client_id", &client_id),
        ]),
    )
    .send()
    .await
    .unwrap();
    assert_eq!(resp.status(), 400);
    assert_eq!(json(resp).await["error"], "invalid_grant");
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
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let resp = http
        .post(format!("http://127.0.0.1:{before}/register"))
        .header("content-type", "application/json")
        .body(format!(
            r#"{{"client_name":"Test host","redirect_uris":["{REDIRECT}"]}}"#
        ))
        .send()
        .await
        .unwrap();
    let client_id = json(resp).await["client_id"].as_str().unwrap().to_owned();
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
