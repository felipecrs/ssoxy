//! A local fake SSO-protected upstream for the end-to-end tests. It echoes what it received so the
//! tests can assert the proxy's cookie injection and header rewriting, and it has endpoints that
//! simulate redirects, Set-Cookie, a lazily-recovering session (flaky), a slow page whose body
//! changes on every request, and a permanently expired one. Runs on its own thread + runtime so it stays up while the external `ssoxy` process runs.
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, header};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::TcpListener;

/// Cookie values set by `/login`, distinct enough to search for in output. Read by the
/// cookie-extracting methods' end-to-end tests.
pub const SESSION_VALUE: &str = "sid-7c1f0e";
pub const PERSISTENT_VALUE: &str = "keep-91ad4b";
/// The cookie `/busy` scopes to `/bg`, where its background poll goes: only that poll sends it.
pub const BACKGROUND_COOKIE: &str = "bg";

/// A fixed JSON body served at `/plant`, for the screen method's manual read check: the captured
/// body should equal this exactly.
pub const PLANT_BODY: &str = "{\"ssoxy_screen_probe\":\"ok\"}";

/// A cookie source that is logged out until `.0` is set, then has `/login`'s session for
/// 127.0.0.1. `.1` counts the reads, `.2` the login pages it was asked to open, which it never
/// opens: the default would open them in the user's browser.
#[derive(Default)]
pub struct Login(pub AtomicBool, pub AtomicUsize, pub AtomicUsize);

impl crate::cookie::CookieSource for Login {
    fn load(&self, _: &url::Url) -> anyhow::Result<crate::cookie::Found> {
        self.1.fetch_add(1, Ordering::SeqCst);
        if !self.0.load(Ordering::SeqCst) {
            return Err(crate::cookie::NoCookies("log in first".into()).into());
        }
        let sid = crate::cookie::Cookie {
            name: "sid".into(),
            value: SESSION_VALUE.into(),
            domain: "127.0.0.1".into(),
            path: "/".into(),
            secure: false,
            http_only: true,
            expires: None,
            partition_key: None,
        };
        Ok(crate::cookie::Found {
            warnings: Vec::new(),
            profile: "test".into(),
            cookies: vec![sid],
        })
    }

    fn open_login(&self, _: &url::Url) {
        self.2.fetch_add(1, Ordering::SeqCst);
    }
}

pub struct FakeUpstream {
    pub port: u16,
    /// How many times `/grafana`'s session token was asked to rotate.
    pub rotations: Arc<AtomicUsize>,
    /// How many times the fake Jenkins and TeamCity handed out a CSRF token.
    pub tokens: Arc<AtomicUsize>,
    /// Each request's path and query, as they arrived.
    pub requests: Arc<std::sync::Mutex<Vec<String>>>,
    held: Arc<AtomicBool>,
}

impl FakeUpstream {
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// A call that lets the requests whose query has a `hold` parameter through. Until it is
    /// called each is left unanswered, however long that takes: a test that needs the browser to
    /// sit at a page while it sets something up (another app in front) holds the page and
    /// releases it once that is so, instead of racing the browser with a clock.
    pub fn releaser(&self) -> impl Fn() + Send + 'static {
        let held = self.held.clone();
        move || held.store(true, Ordering::SeqCst)
    }
}

/// A config file in `dir` that allows exactly `hosts` (`allow`, ADR 0040), as `SSOXY_CONFIG` for a
/// `ssoxy` that serves a fake site: the test is not about the list, and no other host is let
/// through. A test of the list writes its own file. One file per test process and list, written
/// once under a lock, so a `ssoxy` a test starts never reads it half written.
pub fn allow_hosts(dir: &std::path::Path, hosts: &[&str]) -> std::path::PathBuf {
    static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let name: String = (hosts.iter().flat_map(|h| h.chars().chain(['-'])))
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let file = dir.join(format!("allow-{name}-{}.jsonc", std::process::id()));
    let _held = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    if !file.exists() {
        let list = serde_json::json!({ "allow": hosts });
        std::fs::write(&file, list.to_string()).expect("write the allow config");
    }
    file
}

pub fn start() -> FakeUpstream {
    let (tx, rx) = std::sync::mpsc::channel();
    let rotations = Arc::new(AtomicUsize::new(0));
    let tokens = Arc::new(AtomicUsize::new(0));
    let requests: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let (counted, handed, logged) = (rotations.clone(), tokens.clone(), requests.clone());
    let held = Arc::new(AtomicBool::new(false));
    let released = held.clone();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tx.send(port).unwrap();
            let flaky = Arc::new(AtomicUsize::new(0));
            let slow = Arc::new(AtomicUsize::new(0));
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let (flaky, slow) = (flaky.clone(), slow.clone());
                let (rotations, tokens) = (counted.clone(), handed.clone());
                let (logged, released) = (logged.clone(), released.clone());
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<Incoming>| {
                        if let Some(p) = req.uri().path_and_query() {
                            let mut log = logged.lock().unwrap_or_else(|e| e.into_inner());
                            log.push(p.as_str().to_owned());
                        }
                        let counts = (rotations.clone(), tokens.clone());
                        serve(
                            req,
                            flaky.clone(),
                            slow.clone(),
                            counts,
                            port,
                            released.clone(),
                        )
                    });
                    hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(stream), svc)
                        .await
                        .ok();
                });
            }
        });
    });
    FakeUpstream {
        port: rx.recv().unwrap(),
        rotations,
        tokens,
        requests,
        held,
    }
}

fn h(req: &Request<Incoming>, name: header::HeaderName) -> &str {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

/// The CSRF headers a request carries, by name: double-submit and session-bound ones.
fn csrf_headers(req: &Request<Incoming>) -> serde_json::Value {
    let csrf = req.headers().iter().filter(|(k, _)| {
        ["csrf", "xsrf", "crumb"]
            .iter()
            .any(|n| k.as_str().contains(n))
    });
    csrf.map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().into()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

/// The fake TeamCity's token for `session`: a UUID, as TeamCity's is, ending in the session's bytes.
/// `serve` for `site`'s `/mcp`, signed in, keeping its state in `state`, on a runtime of its own;
/// and the address of its sign-in page for a host named "Test host" whose redirect is `redirect`,
/// with `state=st-1`. For the real-browser tests of the page.
pub fn serve_sign_in_page(site: &str, state: &std::path::Path, redirect: &str) -> String {
    use base64::Engine;
    let args = crate::serve::ServeArgs {
        url: format!("{site}/mcp").parse().unwrap(),
        port: 0,
        login_url: None,
        state_dir: Some(state.to_owned()),
        limits: Default::default(),
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let signed_in = Arc::new(Login(
                AtomicBool::new(true),
                AtomicUsize::new(0),
                AtomicUsize::new(0),
            ));
            tx.send(crate::serve::start(args, signed_in).await.unwrap())
                .unwrap();
            std::future::pending::<()>().await
        });
    });
    let base = format!("http://127.0.0.1:{}", rx.recv().unwrap());
    // A client_id as /register makes it: the registration itself.
    let registration = serde_json::json!({ "name": "Test host", "redirect_uris": [redirect] });
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let client_id = format!("ssoxy-registered.{}", b64.encode(registration.to_string()));
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("response_type", "code"),
            ("client_id", &client_id),
            ("redirect_uri", redirect),
            // RFC 7636 appendix B.
            (
                "code_challenge",
                "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM",
            ),
            ("code_challenge_method", "S256"),
            ("state", "st-1"),
        ])
        .finish();
    format!("{base}/authorize?{query}")
}

/// A host's redirect on loopback: its URL, and the request line of the first request it gets. A
/// browser may open a connection it sends nothing on (a preconnect) and close it, so a connection
/// counts only once a whole request line arrives on it.
pub fn redirect_listener() -> (String, std::sync::mpsc::Receiver<String>) {
    use std::io::{BufRead, Write};
    let host = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let redirect = format!("http://{}/callback", host.local_addr().unwrap());
    let (got, arrived) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for conn in host.incoming() {
            let Ok(mut conn) = conn else { continue };
            // A preconnect may also stay open, idle, while the request comes on another one.
            let reader = conn.try_clone().unwrap();
            let got = got.clone();
            std::thread::spawn(move || {
                let mut line = String::new();
                if std::io::BufReader::new(reader).read_line(&mut line).is_ok()
                    && line.ends_with('\n')
                {
                    let _ = conn.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\ndone");
                    let _ = got.send(line.trim_end().to_owned());
                }
            });
        }
    });
    (redirect, arrived)
}

pub fn tc_token(session: &str) -> String {
    let hex: String = session.bytes().map(|b| format!("{b:02x}")).collect();
    format!("00000000-0000-4000-8000-{hex:0>12.12}")
}

/// `text` gzipped, as a site answers a client that takes gzip.
fn gzip(text: &str) -> std::io::Result<Bytes> {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gzip, text.as_bytes())?;
    Ok(Bytes::from(gzip.finish()?))
}

/// What `/form/api/report` answers: longer than [`crate::expiry::detect::SIGN_IN_READ`].
pub fn big_report() -> String {
    format!("<html>{}</html>", "<p>row</p>".repeat(60_000))
}

/// The value of the cookie `name` the request carries, or "".
fn cookie<'a>(req: &'a Request<Incoming>, name: &str) -> &'a str {
    h(req, header::COOKIE)
        .split("; ")
        .find_map(|c| c.strip_prefix(name)?.strip_prefix('='))
        .unwrap_or_default()
}

async fn serve(
    req: Request<Incoming>,
    flaky: Arc<AtomicUsize>,
    slow: Arc<AtomicUsize>,
    (rotations, tokens): (Arc<AtomicUsize>, Arc<AtomicUsize>),
    port: u16,
    released: Arc<AtomicBool>,
) -> Result<Response<Full<Bytes>>, std::io::Error> {
    // `?hold` waits for `FakeUpstream::release`.
    if (req.uri().query()).is_some_and(|q| q.split('&').any(|p| p == "hold")) {
        while !released.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    // Hangs up without an answer, which a browser's fetch reports as a network error.
    if req.uri().path() == "/hangup" {
        return Err(std::io::Error::other("hung up"));
    }
    let body = |status: StatusCode, b: &str| {
        Response::builder()
            .status(status)
            .body(Full::new(Bytes::from(b.to_owned())))
            .unwrap()
    };
    if req.method() == Method::POST && req.uri().path() == "/echo" {
        // Echoes the request body too, for the tests that check a POST makes it through.
        let cookie = h(&req, header::COOKIE).to_owned();
        let csrf = csrf_headers(&req);
        let sent = req.into_body().collect().await.map(|b| b.to_bytes());
        let json = serde_json::json!({
            "method": "POST",
            "cookie": cookie,
            "csrf": csrf,
            "body": String::from_utf8_lossy(&sent.unwrap_or_default()),
        });
        return Ok(Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(json.to_string())))
            .unwrap());
    }
    Ok(match (req.method(), req.uri().path()) {
        // Under any directory too, for the tests of where a cookie applies.
        (&Method::GET, p) if p.ends_with("/echo") => {
            let json = serde_json::json!({
                "host": h(&req, header::HOST),
                "origin": h(&req, header::ORIGIN),
                "referer": h(&req, header::REFERER),
                "xrw": h(&req, header::HeaderName::from_static("x-requested-with")),
                "cookie": h(&req, header::COOKIE),
                "authorization": h(&req, header::AUTHORIZATION),
                "authuser": h(&req, header::HeaderName::from_static("x-goog-authuser")),
                "accept": h(&req, header::ACCEPT),
                "csrf": csrf_headers(&req),
                "query": req.uri().query().unwrap_or_default(),
            });
            Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(json.to_string())))
                .unwrap()
        }
        (&Method::GET, "/plant") => Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(PLANT_BODY)))
            .unwrap(),
        // Answers after 3 seconds with a body that changes on every request, so a screen read that
        // settles on the page the tab already showed is caught. `no-store` keeps the browser's cache
        // out of it.
        (&Method::GET, "/slow") => {
            let n = slow.fetch_add(1, Ordering::SeqCst) + 1;
            tokio::time::sleep(Duration::from_secs(3)).await;
            Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CACHE_CONTROL, "no-store")
                .body(Full::new(Bytes::from(format!("{{\"slow\":{n}}}"))))
                .unwrap()
        }
        (&Method::GET, "/stream") => Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Full::new(Bytes::from("data: 1\n\ndata: 2\n\ndata: 3\n\n")))
            .unwrap(),
        (&Method::GET, "/redirect") => Response::builder()
            .status(302)
            .header(header::LOCATION, format!("http://127.0.0.1:{port}/echo"))
            .body(Full::new(Bytes::new()))
            .unwrap(),
        (&Method::GET, "/setcookie") => Response::builder()
            .status(200)
            .header(header::SET_COOKIE, "up=1; Path=/")
            .body(Full::new(Bytes::from("ok")))
            .unwrap(),
        // A cookie with no `Path`, which applies under `/scope` only (RFC 6265 default path).
        (&Method::GET, "/scope/set") => Response::builder()
            .status(200)
            .header(header::SET_COOKIE, "scoped=1")
            .body(Full::new(Bytes::from("ok")))
            .unwrap(),
        // An SSO bounce: a redirect to a login page on another origin (`localhost` against
        // `127.0.0.1`), which sends no CORS headers.
        (&Method::GET, "/sso") => Response::builder()
            .status(302)
            .header(header::LOCATION, format!("http://localhost:{port}/login"))
            .body(Full::new(Bytes::new()))
            .unwrap(),
        // A redirect within the origin to a URL that hangs up: a network error that is not a
        // redirect to another origin.
        (&Method::GET, "/inside-hangup") => Response::builder()
            .status(302)
            .header(header::LOCATION, "/hangup")
            .body(Full::new(Bytes::new()))
            .unwrap(),
        (&Method::GET, "/flaky") => {
            // First request looks expired (401); every later request succeeds.
            if flaky.fetch_add(1, Ordering::SeqCst) == 0 {
                body(StatusCode::UNAUTHORIZED, "first")
            } else {
                body(StatusCode::OK, "recovered")
            }
        }
        (&Method::GET, "/always401") => body(StatusCode::UNAUTHORIZED, "nope"),
        // A Java app's form login sends the sign-in page in the place of the API's answer:
        // `200`, no redirect. Gzipped for a client that takes it.
        (&Method::GET, "/form/api/items") => {
            let page = r#"<html><script>var a = 1;</script><form action="j_security_check">
                <input name="j_username"><input type="password" name="j_password"></form></html>"#;
            let resp = Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, "text/html;charset=UTF-8");
            if !h(&req, header::ACCEPT_ENCODING).contains("gzip") {
                return Ok(resp.body(Full::new(Bytes::from(page))).unwrap());
            }
            (resp.header(header::CONTENT_ENCODING, "gzip"))
                .body(Full::new(gzip(page)?))
                .unwrap()
        }
        // A large page of the API that asks for nothing, longer than what ssoxy reads ahead.
        (&Method::GET, "/form/api/report") => Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "text/html")
            .body(Full::new(Bytes::from(big_report())))
            .unwrap(),
        // Jenkins under `/jenkins` and TeamCity under `/tc`, each refusing a write that lacks the
        // CSRF token tied to the session (the `JSESSIONID` cookie) with a 403 page, as theirs do.
        // A write to a `denied` job is refused whatever it carries, like a missing permission, and
        // `/jenkins/relogin` starts a new session.
        // The crumb is gzipped for a client that takes gzip, as Jenkins' is.
        (&Method::GET, "/jenkins/crumbIssuer/api/json") => {
            tokens.fetch_add(1, Ordering::SeqCst);
            let crumb = format!("c-{}", cookie(&req, "JSESSIONID"));
            let json = serde_json::json!({"crumb": crumb, "crumbRequestField": "Jenkins-Crumb"});
            if !h(&req, header::ACCEPT_ENCODING).contains("gzip") {
                return Ok(body(StatusCode::OK, &json.to_string()));
            }
            Response::builder()
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Full::new(gzip(&json.to_string())?))
                .unwrap()
        }
        (&Method::GET, "/tc/authenticationTest.html") if req.uri().query() == Some("csrf") => {
            tokens.fetch_add(1, Ordering::SeqCst);
            body(StatusCode::OK, &tc_token(cookie(&req, "JSESSIONID")))
        }
        (&Method::GET, "/jenkins/relogin") => Response::builder()
            .header(header::SET_COOKIE, "JSESSIONID=renewed; Path=/")
            .body(Full::new(Bytes::from("ok")))
            .unwrap(),
        (_, p @ ("/jenkins/job/x/build" | "/jenkins/job/denied/build" | "/tc/app/mcp")) => {
            let session = cookie(&req, "JSESSIONID");
            let (name, want) = match p.starts_with("/tc") {
                true => ("x-tc-csrf-token", tc_token(session)),
                false => ("jenkins-crumb", format!("c-{session}")),
            };
            if p.contains("denied") || h(&req, header::HeaderName::from_static(name)) != want {
                // Jenkins' Stapler answers in JSON to a client that accepts JSON.
                let (kind, msg) = match h(&req, header::ACCEPT).contains("application/json") {
                    true => (
                        "application/json",
                        r#"{"message":"No valid crumb was included"}"#,
                    ),
                    false => ("text/html", "<h1>No valid crumb was included</h1>"),
                };
                return Ok(Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .header(header::CONTENT_TYPE, kind)
                    .body(Full::new(Bytes::from(msg)))
                    .unwrap());
            }
            body(
                StatusCode::OK,
                &serde_json::json!({ "csrf": csrf_headers(&req) }).to_string(),
            )
        }
        // Grafana under the sub path `/grafana`, with a session token due for rotation: its API
        // answers 401 `session.token.rotate` until the rotate endpoint swaps `grafana_session` for
        // `fresh`, and `fresh` for `fresher`. The swap takes a moment, so concurrent 401s overlap
        // it. A session `gone` cannot be rotated, and rotating `stuck` succeeds but sets no cookie.
        (&Method::POST, "/grafana/api/user/auth-tokens/rotate") => {
            rotations.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(200)).await;
            if h(&req, header::COOKIE).contains("grafana_session=gone") {
                body(StatusCode::UNAUTHORIZED, r#"{"message":"Unauthorized"}"#)
            } else if h(&req, header::COOKIE) == "grafana_session=stuck" {
                body(StatusCode::OK, "{}")
            } else {
                let next = match h(&req, header::COOKIE) {
                    "grafana_session=fresh" => "fresher",
                    _ => "fresh",
                };
                Response::builder()
                    .header(
                        header::SET_COOKIE,
                        format!("grafana_session={next}; Path=/grafana; HttpOnly"),
                    )
                    .body(Full::new(Bytes::from("{}")))
                    .unwrap()
            }
        }
        // Its 401 is gzipped for a client that takes gzip, as Grafana's is. `/grafana/api/later`
        // is a call made once `fresh` is due for rotation in turn.
        (&Method::GET, p) if p.starts_with("/grafana/api") => {
            let cookie = h(&req, header::COOKIE);
            let due = p == "/grafana/api/later";
            if cookie == "grafana_session=fresher" || (cookie == "grafana_session=fresh" && !due) {
                return Ok(body(
                    StatusCode::OK,
                    &serde_json::json!({ "cookie": cookie }).to_string(),
                ));
            }
            let rotate = r#"{"message":"Unauthorized","messageId":"session.token.rotate"}"#;
            let mut resp = Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header(header::CONTENT_TYPE, "application/json");
            if !h(&req, header::ACCEPT_ENCODING).contains("gzip") {
                return Ok(resp.body(Full::new(Bytes::from(rotate))).unwrap());
            }
            resp = resp.header(header::CONTENT_ENCODING, "gzip");
            resp.body(Full::new(gzip(rotate)?)).unwrap()
        }
        // A login that a real browser performs in the browser tests: one session cookie
        // (gone after a restart unless the browser restores the session) and one persistent.
        // The others are the same login on a page with a CSP: `/csp-login` may connect only to its
        // own origin, so the browser blocks a redirect to another one before CORS does;
        // `/csp-none-login` may connect nowhere; `/sandboxed-login` has no origin.
        (
            &Method::GET,
            path @ ("/login" | "/csp-login" | "/csp-none-login" | "/sandboxed-login"),
        ) => {
            let mut login = Response::builder()
                .status(200)
                .header(
                    header::SET_COOKIE,
                    format!("sid={SESSION_VALUE}; Path=/; HttpOnly"),
                )
                .header(
                    header::SET_COOKIE,
                    format!("keep={PERSISTENT_VALUE}; Path=/; Max-Age=3600"),
                );
            let csp = match path {
                "/csp-login" => "connect-src 'self'",
                "/csp-none-login" => "default-src 'none'",
                "/sandboxed-login" => "sandbox",
                _ => "",
            };
            if !csp.is_empty() {
                login = login.header(header::CONTENT_SECURITY_POLICY, csp);
            }
            login.body(Full::new(Bytes::from("logged in"))).unwrap()
        }
        // Logs in like `/login`, then fetches its own URL once, without credentials, like a page
        // that reloads its data from where it was served. A capture that copied that fetch, which
        // carries no cookies, would read as logged out.
        (&Method::GET, "/refetch") => Response::builder()
            .status(200)
            .header(
                header::SET_COOKIE,
                format!("sid={SESSION_VALUE}; Path=/; HttpOnly"),
            )
            .header(
                header::SET_COOKIE,
                format!("keep={PERSISTENT_VALUE}; Path=/; Max-Age=3600"),
            )
            .header(header::CONTENT_TYPE, "text/html")
            .body(Full::new(Bytes::from(
                "<!doctype html><title>refetch</title><script>\
                 fetch(location.href, { credentials: 'omit' });</script>refetch",
            )))
            .unwrap(),
        // Logs in like `/login`, and keeps sending requests in the background, twice a second: to
        // its own origin, like a page polling its API, and to another origin (`localhost` against
        // `127.0.0.1`), like a third-party beacon. The poll goes under `/bg`, where one more
        // cookie (`bg`) applies, so a capture that copied the poll instead of the page replays it.
        (&Method::GET, "/busy") => Response::builder()
            .status(200)
            .header(header::CONTENT_TYPE, "text/html")
            .header(
                header::SET_COOKIE,
                format!("sid={SESSION_VALUE}; Path=/; HttpOnly"),
            )
            .header(
                header::SET_COOKIE,
                format!("keep={PERSISTENT_VALUE}; Path=/; Max-Age=3600"),
            )
            .header(
                header::SET_COOKIE,
                format!("{BACKGROUND_COOKIE}=1; Path=/bg"),
            )
            .body(Full::new(Bytes::from(format!(
                "<!doctype html><title>busy</title><script>setInterval(() => {{ \
                 fetch('/bg/poll'); \
                 fetch('http://localhost:{port}/echo', {{ mode: 'no-cors' }}).catch(() => {{}}); \
                 }}, 500);</script>busy"
            ))))
            .unwrap(),
        _ => body(StatusCode::NOT_FOUND, "not found"),
    })
}

/// A fake remote MCP server behind a login, for the `mcp` bridge's end-to-end tests. Its endpoint is
/// `/mcp`, and it wants the `sid` cookie that `/login` sets. It speaks both shapes of Streamable
/// HTTP. For a request whose `_meta` names protocol version 2026-07-28 it checks the request
/// metadata headers, wants the `x-mcp-header` argument of its `where` tool mirrored, and keeps no
/// session. For 2025-11-25 it hands out a session at `initialize` (`s1`, `s2`, ...), wants it and the
/// negotiated version on every request after, and keeps a GET stream that sends one notification.
///
/// It refuses a 2025-11-25 request before the session's `notifications/initialized`, which it takes
/// 200 ms to accept.
///
/// Its 2025-11-25 tools: `echo` (a log notification, then the text, on an event stream), `ask` (asks
/// the host for its roots and answers with them), `big` (a 3 MB answer streamed in pieces), `cut`
/// (the stream ends before the answer, which a GET with `Last-Event-ID` resumes; `times` cuts in a
/// row, and `broken` breaks the connection the first time instead of closing the stream), `wait`
/// (answers nothing until the client closes the stream) and `forget` (ends the session, so the
/// next request gets a 404; `refuse` new sessions are then refused, and `slow` makes the next one
/// take 500 ms). Its 2026-07-28 ones: `where` (answers with its `Mcp-Param-Region`; it is listed
/// next to `bad`, whose `x-mcp-header` the spec forbids), `wait`, and `cut`, whose stream ends
/// before the answer.
/// `/flaky/mcp` answers the first request 401, like a session the browser renewed meanwhile;
/// `/no-get/mcp` has no GET stream (405), and `/html-get/mcp` answers it with a web page.
///
/// [`FakeMcp::log`] records what it saw: `initialize s1`, `refused initialize`, `GET s1`,
/// `resumed s1`, `DELETE s2`, `404 s1`, `early s1`, `notified <method>`, `answered <id>`,
/// `listed tools`, `started wait`, `closed wait`, `stray <method>` for a 2025-11-25 POST
/// without the session or version, and `got ssoxy-sign-in` for a request carrying ssoxy's own
/// header, which the proxy must keep from the site.
pub struct FakeMcp {
    pub port: u16,
    state: McpShared,
}

type McpShared = Arc<std::sync::Mutex<McpState>>;
type McpBody = http_body_util::combinators::BoxBody<Bytes, std::io::Error>;

#[derive(Default)]
struct McpState {
    log: Vec<String>,
    sessions: Vec<String>,
    started: usize,
    flaky: bool,
    /// What the host answered to the server's own requests, by id.
    answers: std::collections::HashMap<String, serde_json::Value>,
    /// Sessions whose `notifications/initialized` arrived.
    ready: Vec<String>,
    /// The answer `cut` left for the resumed stream, and how many more times to cut it.
    cut: Option<(String, u64)>,
    /// How many new sessions to refuse, and whether the next one is slow (`forget`).
    refuse: u64,
    slow: bool,
    /// Every request gets a 401, as from a site that ended the browser's session.
    out: bool,
}

impl FakeMcp {
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn log(&self) -> Vec<String> {
        self.state.lock().unwrap().log.clone()
    }

    /// Refuse the next `n` new sessions with a 503.
    pub fn refuse(&self, n: u64) {
        self.state.lock().unwrap().refuse = n;
    }

    /// Answer every request 401 while `out` is set, as a site that ended the session does.
    pub fn sign_out(&self, out: bool) {
        self.state.lock().unwrap().out = out;
    }
}

pub fn start_mcp() -> FakeMcp {
    let state = McpShared::default();
    let shared = state.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let state = shared.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req| mcp(req, state.clone()));
                    hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(stream), svc)
                        .await
                        .ok();
                });
            }
        });
    });
    FakeMcp {
        port: rx.recv().unwrap(),
        state,
    }
}

const SSE: &str = "text/event-stream";

fn reply(status: u16, kind: &str, body: impl Into<Bytes>) -> Response<McpBody> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, kind)
        .body(Full::new(body.into()).map_err(|e| match e {}).boxed())
        .unwrap()
}

/// An event stream that sends what arrives on `events`, and ends when its sender is dropped.
/// `on_close` runs when the stream goes away, whether it ended or the client closed it.
fn stream(
    events: tokio::sync::mpsc::Receiver<String>,
    on_close: impl FnOnce() + Send + Sync + 'static,
) -> Response<McpBody> {
    let body = futures_util::stream::unfold(
        (events, std::mem::DropGuard::new(on_close, |f| f())),
        |(mut events, closed)| async move {
            let event = events.recv().await?;
            Some((
                Ok(hyper::body::Frame::data(Bytes::from(event))),
                (events, closed),
            ))
        },
    );
    Response::builder()
        .header(header::CONTENT_TYPE, SSE)
        .body(http_body_util::StreamBody::new(body).boxed())
        .unwrap()
}

/// An event stream that sends `first`, then breaks the connection, as a network failure would.
fn broken(first: String) -> Response<McpBody> {
    let body = futures_util::stream::unfold(Some(first), |first| async move {
        match first {
            Some(f) => Some((Ok(hyper::body::Frame::data(Bytes::from(f))), None)),
            None => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                Some((Err(std::io::Error::other("cut")), None))
            }
        }
    });
    Response::builder()
        .header(header::CONTENT_TYPE, SSE)
        .body(http_body_util::StreamBody::new(body).boxed())
        .unwrap()
}

/// `wait`: an event stream that answers nothing until the client closes it.
fn wait(state: &McpShared) -> Response<McpBody> {
    state.lock().unwrap().log.push("started wait".into());
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move { tx.closed().await });
    let state = state.clone();
    stream(rx, move || {
        state.lock().unwrap().log.push("closed wait".into())
    })
}

/// The event that cuts a stream short: an id to resume from, and a short `retry`.
const CUT: &str = "id: cut-1\nretry: 100\ndata:\n\n";

fn event(msg: &serde_json::Value) -> String {
    format!("data: {msg}\n\n")
}

fn tool_result(id: &serde_json::Value, text: &str) -> serde_json::Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id,
        "result": {"content": [{"type": "text", "text": text}]}})
}

async fn mcp(
    req: Request<Incoming>,
    state: McpShared,
) -> Result<Response<McpBody>, std::convert::Infallible> {
    use serde_json::{Value, json};
    let log = |line: String| state.lock().unwrap().log.push(line);
    if req.headers().contains_key("ssoxy-sign-in") {
        log("got ssoxy-sign-in".into());
    }
    let path = req.uri().path().to_owned();
    if !matches!(
        path.as_str(),
        "/mcp" | "/flaky/mcp" | "/no-get/mcp" | "/html-get/mcp" | "/retry-get/mcp"
    ) {
        return Ok(reply(404, "text/plain", "not found"));
    }
    if path == "/flaky/mcp" && !std::mem::replace(&mut state.lock().unwrap().flaky, true) {
        return Ok(reply(401, "text/plain", "log in"));
    }
    if state.lock().unwrap().out
        || !h(&req, header::COOKIE).contains(&format!("sid={SESSION_VALUE}"))
    {
        return Ok(reply(401, "text/plain", "log in"));
    }
    let headers = req.headers().clone();
    let get = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let (session, version) = (get("mcp-session-id"), get("mcp-protocol-version"));
    let known = session
        .as_ref()
        .is_some_and(|s| state.lock().unwrap().sessions.contains(s));
    let session = session.unwrap_or_default();

    match *req.method() {
        Method::GET if known && version.as_deref() == Some("2025-11-25") => {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            if path == "/no-get/mcp" || path == "/html-get/mcp" {
                log(format!("GET {session}"));
                return Ok(match path.as_str() {
                    "/no-get/mcp" => reply(405, "text/plain", ""),
                    _ => reply(200, "text/html", "<html>log in</html>"),
                });
            }
            if path == "/retry-get/mcp" {
                // A server that says `retry: 0` and closes the stream, every time it is opened.
                log(format!("GET {session}"));
                tx.send("retry: 0\ndata:\n\n".to_owned()).await.ok();
                return Ok(stream(rx, || {}));
            }
            if get("last-event-id").as_deref() == Some("cut-1") {
                log(format!("resumed {session}"));
                let event = {
                    let mut st = state.lock().unwrap();
                    match st.cut.take() {
                        Some((answer, 0)) => answer,
                        Some((answer, more)) => {
                            st.cut = Some((answer, more - 1));
                            CUT.to_owned()
                        }
                        None => String::new(),
                    }
                };
                tx.send(event).await.ok(); // and the stream ends with the sender
            } else {
                log(format!("GET {session}"));
                let note = json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"});
                tx.send(event(&note)).await.ok();
                tokio::spawn(async move { tx.closed().await }); // open until the client leaves
            }
            return Ok(stream(rx, || {}));
        }
        Method::GET => return Ok(reply(400, "text/plain", "bad GET")),
        Method::DELETE => {
            log(format!("DELETE {session}"));
            state.lock().unwrap().sessions.retain(|s| *s != session);
            return Ok(reply(200, "text/plain", ""));
        }
        Method::POST => {}
        _ => return Ok(reply(405, "text/plain", "")),
    }

    let body = req.into_body().collect().await.unwrap().to_bytes();
    let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
        return Ok(reply(400, "text/plain", "not JSON"));
    };
    let method = msg["method"].as_str().unwrap_or_default();
    let id = msg["id"].clone();
    let name = msg["params"]["name"].as_str().unwrap_or_default();

    let modern = "/params/_meta/io.modelcontextprotocol~1protocolVersion";
    if let Some(modern) = msg.pointer(modern).and_then(Value::as_str) {
        // 2026-07-28: no session, and the metadata headers must match the body.
        let mismatch = |why: &str| {
            let e = json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32020, "message": why}});
            Ok(reply(400, "application/json", e.to_string()))
        };
        if version.as_deref() != Some(modern) || get("mcp-method").as_deref() != Some(method) {
            return mismatch("MCP-Protocol-Version or Mcp-Method does not match the body");
        }
        if method == "tools/call" && get("mcp-name").as_deref() != Some(name) {
            return mismatch("Mcp-Name does not match the body");
        }
        if id.is_null() {
            log(format!("notified {method}"));
            return Ok(reply(202, "text/plain", ""));
        }
        return Ok(match (method, name) {
            ("tools/list", _) => {
                log("listed tools".into());
                let schema = json!({"type": "object",
                    "properties": {"region": {"type": "string", "x-mcp-header": "Region"}}});
                let bad = json!({"type": "object",
                    "properties": {"n": {"type": "number", "x-mcp-header": "N"}}});
                let r = json!({"jsonrpc": "2.0", "id": id, "result": {"resultType": "complete",
                    "tools": [{"name": "where", "inputSchema": schema},
                              {"name": "bad", "inputSchema": bad}]}});
                reply(200, "application/json", r.to_string())
            }
            ("tools/call", "where") => {
                let region = msg["params"]["arguments"]["region"].as_str();
                if get("mcp-param-region").as_deref() != region {
                    return mismatch("Mcp-Param-Region does not match the body");
                }
                let text = format!("region={}", region.unwrap_or_default());
                reply(200, "application/json", tool_result(&id, &text).to_string())
            }
            ("tools/call", "wait") => wait(&state),
            ("tools/call", "cut") => reply(200, SSE, CUT),
            _ => reply(404, "application/json", "{}"),
        });
    }

    if method == "initialize" {
        let (refuse, slow) = {
            let mut st = state.lock().unwrap();
            let refuse = st.refuse > 0;
            st.refuse = st.refuse.saturating_sub(1);
            (refuse, std::mem::take(&mut st.slow))
        };
        if slow {
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if refuse {
            log("refused initialize".into());
            return Ok(reply(503, "text/plain", "try later"));
        }
        let s = {
            let mut st = state.lock().unwrap();
            st.started += 1;
            let s = format!("s{}", st.started);
            st.sessions.push(s.clone());
            st.log.push(format!("initialize {s}"));
            s
        };
        let r = json!({"jsonrpc": "2.0", "id": id, "result": {"protocolVersion": "2025-11-25",
            "capabilities": {"tools": {"listChanged": true}},
            "serverInfo": {"name": "fake", "version": "1"}}});
        let mut resp = reply(200, "application/json", r.to_string());
        resp.headers_mut()
            .insert("mcp-session-id", s.parse().unwrap());
        return Ok(resp);
    }
    // 2025-11-25: every request after `initialize` names the session and the negotiated version.
    if session.is_empty() || version.as_deref() != Some("2025-11-25") {
        log(format!("stray {method}"));
        return Ok(reply(400, "text/plain", "missing session or version"));
    }
    if !known {
        log(format!("404 {session}"));
        return Ok(reply(404, "text/plain", "no such session"));
    }
    if id.is_null() || method.is_empty() {
        // A notification, or the host answering one of the server's own requests.
        if method.is_empty() {
            log(format!("answered {id}"));
            state.lock().unwrap().answers.insert(id.to_string(), msg);
        } else {
            if method == "notifications/initialized" {
                tokio::time::sleep(Duration::from_millis(200)).await;
                state.lock().unwrap().ready.push(session.clone());
            }
            log(format!("notified {method}"));
        }
        return Ok(reply(202, "text/plain", ""));
    }
    if !state.lock().unwrap().ready.contains(&session) {
        log(format!("early {session}"));
        return Ok(reply(
            400,
            "text/plain",
            "the session is not initialized yet",
        ));
    }
    Ok(match (method, name) {
        ("tools/list", _) => {
            // Pretty-printed across lines, which the bridge must put on one.
            let tools: Vec<_> = ["echo", "ask", "big", "cut", "forget"]
                .iter()
                .map(|n| json!({"name": n, "inputSchema": {"type": "object"}}))
                .collect();
            let r = json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools}});
            reply(
                200,
                "application/json",
                serde_json::to_string_pretty(&r).unwrap(),
            )
        }
        ("tools/call", "echo") => {
            let text = msg["params"]["arguments"]["text"]
                .as_str()
                .unwrap_or_default();
            let note = json!({"jsonrpc": "2.0", "method": "notifications/message",
                "params": {"level": "info", "data": "echoing"}});
            let body = format!(
                "id: e1\ndata:\n\n{}{}",
                event(&note),
                event(&tool_result(&id, text))
            );
            reply(200, SSE, body)
        }
        ("tools/call", "ask") => {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            let state = state.clone();
            tokio::spawn(async move {
                let ask = json!({"jsonrpc": "2.0", "id": "srv-1", "method": "roots/list"});
                tx.send(event(&ask)).await.ok();
                for _ in 0..200 {
                    let answer = state.lock().unwrap().answers.remove("\"srv-1\"");
                    if let Some(a) = answer {
                        let text = a["result"].to_string();
                        tx.send(event(&tool_result(&id, &text))).await.ok();
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
            stream(rx, || {})
        }
        ("tools/call", "big") => {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            tokio::spawn(async move {
                let whole = event(&tool_result(&id, &"x".repeat(3 << 20)));
                for piece in whole.as_bytes().chunks(64 << 10) {
                    tx.send(String::from_utf8(piece.to_vec()).unwrap())
                        .await
                        .ok();
                }
            });
            stream(rx, || {})
        }
        ("tools/call", "cut") => {
            let args = &msg["params"]["arguments"];
            let more = args["times"].as_u64().unwrap_or(1).saturating_sub(1);
            state.lock().unwrap().cut = Some((event(&tool_result(&id, "resumed")), more));
            // The first cut says how long to wait before resuming, `retry` milliseconds.
            let first = match args["retry"].as_u64() {
                Some(ms) => format!("id: cut-1\nretry: {ms}\ndata:\n\n"),
                None => CUT.to_owned(),
            };
            match args["broken"].as_bool() {
                Some(true) => broken(first),
                _ => reply(200, SSE, first),
            }
        }
        ("tools/call", "wait") => wait(&state),
        ("tools/call", "forget") => {
            let args = &msg["params"]["arguments"];
            let mut st = state.lock().unwrap();
            st.sessions.retain(|s| *s != session);
            st.refuse = args["refuse"].as_u64().unwrap_or(0);
            st.slow = args["slow"].as_bool().unwrap_or(false);
            drop(st);
            reply(
                200,
                "application/json",
                tool_result(&id, "forgot").to_string(),
            )
        }
        _ => {
            let e = json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32601, "message": "no such method"}});
            reply(200, "application/json", e.to_string())
        }
    })
}

/// Checks what a command prints with `--json` against its golden file,
/// `crates/ssoxy/tests/golden/<name>.json` (ADR 0038): the contract is what these files say, and a
/// change to it shows in their diff. `SSOXY_WRITE_GOLDEN=1` writes them.
pub fn golden(name: &str, stdout: &str) {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../ssoxy/tests/golden")
        .join(format!("{name}.json"));
    let want = format!("{}\n", stdout.trim_end());
    if std::env::var_os("SSOXY_WRITE_GOLDEN").is_some() {
        std::fs::create_dir_all(file.parent().expect("a folder")).unwrap();
        std::fs::write(&file, &want).unwrap();
    }
    let committed = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(
        committed.replace("\r\n", "\n") == want,
        "{} is out of date: run the tests with SSOXY_WRITE_GOLDEN=1 and look at the diff\n{want}",
        file.display()
    );
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::time::Duration;

    #[test]
    fn a_held_page_is_answered_only_once_released() {
        let up = super::start();
        let release = up.releaser();
        let mut held = std::net::TcpStream::connect(("127.0.0.1", up.port)).unwrap();
        held.write_all(
            b"GET /login?from=steal&hold HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
        // It reached the server, which answers nothing yet (a slow machine can only make this
        // pass for a shorter wait, never fail).
        let seen = || {
            up.requests
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.ends_with("&hold"))
        };
        while !seen() {
            std::thread::sleep(Duration::from_millis(10));
        }
        held.set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        assert!(
            held.read(&mut [0; 1]).is_err(),
            "answered before the release"
        );
        release();
        held.set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let mut answer = String::new();
        held.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }

    #[test]
    fn the_redirect_waits_past_connections_that_send_nothing() {
        let (redirect, arrived) = super::redirect_listener();
        let addr = redirect
            .strip_prefix("http://")
            .and_then(|r| r.strip_suffix("/callback"))
            .unwrap();
        // A preconnect closed unused, and one left open and idle.
        drop(std::net::TcpStream::connect(addr).unwrap());
        let _idle = std::net::TcpStream::connect(addr).unwrap();
        let mut real = std::net::TcpStream::connect(addr).unwrap();
        real.write_all(b"GET /callback?code=c HTTP/1.1\r\n\r\n")
            .unwrap();
        let line = arrived.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(line, "GET /callback?code=c HTTP/1.1");
    }
}
