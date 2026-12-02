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
use std::sync::atomic::{AtomicUsize, Ordering};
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

pub struct FakeUpstream {
    pub port: u16,
    /// How many times `/grafana`'s session token was asked to rotate.
    pub rotations: Arc<AtomicUsize>,
}

impl FakeUpstream {
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

pub fn start() -> FakeUpstream {
    let (tx, rx) = std::sync::mpsc::channel();
    let rotations = Arc::new(AtomicUsize::new(0));
    let counted = rotations.clone();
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
                let (flaky, slow, rotations) = (flaky.clone(), slow.clone(), counted.clone());
                tokio::spawn(async move {
                    let svc = service_fn(move |req| {
                        serve(req, flaky.clone(), slow.clone(), rotations.clone(), port)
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
    }
}

fn h(req: &Request<Incoming>, name: header::HeaderName) -> &str {
    req.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

async fn serve(
    req: Request<Incoming>,
    flaky: Arc<AtomicUsize>,
    slow: Arc<AtomicUsize>,
    rotations: Arc<AtomicUsize>,
    port: u16,
) -> Result<Response<Full<Bytes>>, std::io::Error> {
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
        let sent = req.into_body().collect().await.map(|b| b.to_bytes());
        let json = serde_json::json!({
            "method": "POST",
            "cookie": cookie,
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
                "accept": h(&req, header::ACCEPT),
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
            let mut gzip =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            std::io::Write::write_all(&mut gzip, rotate.as_bytes())?;
            resp = resp.header(header::CONTENT_ENCODING, "gzip");
            resp.body(Full::new(Bytes::from(gzip.finish()?))).unwrap()
        }
        // A login that a real browser performs in the `--devtools` tests: one session cookie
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
