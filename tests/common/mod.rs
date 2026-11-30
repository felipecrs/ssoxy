//! A local fake SSO-protected upstream for the end-to-end tests. It echoes what it received so the
//! tests can assert the proxy's cookie injection and header rewriting, and it has endpoints that
//! simulate redirects, Set-Cookie, a lazily-recovering session (flaky), and a permanently expired
//! one. Runs on its own thread + runtime so it stays up while the external `ssoxy` process runs.
use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode, header};
use hyper_util::rt::{TokioExecutor, TokioIo};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::net::TcpListener;

pub struct Upstream {
    pub port: u16,
}

impl Upstream {
    pub fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

pub fn start() -> Upstream {
    let (tx, rx) = std::sync::mpsc::channel();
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
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let flaky = flaky.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req| serve(req, flaky.clone(), port));
                    hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(stream), svc)
                        .await
                        .ok();
                });
            }
        });
    });
    Upstream {
        port: rx.recv().unwrap(),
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
    port: u16,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let body = |status: StatusCode, b: &str| {
        Response::builder()
            .status(status)
            .body(Full::new(Bytes::from(b.to_owned())))
            .unwrap()
    };
    Ok(match (req.method(), req.uri().path()) {
        (&Method::GET, "/echo") => {
            let json = serde_json::json!({
                "host": h(&req, header::HOST),
                "origin": h(&req, header::ORIGIN),
                "referer": h(&req, header::REFERER),
                "xrw": h(&req, header::HeaderName::from_static("x-requested-with")),
                "cookie": h(&req, header::COOKIE),
                "authorization": h(&req, header::AUTHORIZATION),
                "accept": h(&req, header::ACCEPT),
            });
            Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Full::new(Bytes::from(json.to_string())))
                .unwrap()
        }
        // Same body as /echo but text/plain, so a browser renders it as raw text (no JSON viewer).
        // Used by the screen-method test, which reads it back from the accessibility tree.
        (&Method::GET, "/echotext") => {
            let json = serde_json::json!({ "cookie": h(&req, header::COOKIE) });
            Response::builder()
                .status(200)
                .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .body(Full::new(Bytes::from(json.to_string())))
                .unwrap()
        }
        // Sets a persistent cookie, then meta-refreshes to /echotext. One browser navigation plants
        // the cookie and the next carries it, so the screen-method test proves cookie-carrying and
        // the accessibility read in a single isolated window, with no cookie-persistence across runs.
        (&Method::GET, "/plant") => Response::builder()
            .status(200)
            .header(header::SET_COOKIE, "up=1; Path=/; Max-Age=3600")
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .body(Full::new(Bytes::from(
                "<!doctype html><meta http-equiv=\"refresh\" content=\"0;url=/echotext\">planting",
            )))
            .unwrap(),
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
        (&Method::GET, "/flaky") => {
            // First request looks expired (401); every later request succeeds.
            if flaky.fetch_add(1, Ordering::SeqCst) == 0 {
                body(StatusCode::UNAUTHORIZED, "first")
            } else {
                body(StatusCode::OK, "recovered")
            }
        }
        (&Method::GET, "/always401") => body(StatusCode::UNAUTHORIZED, "nope"),
        _ => body(StatusCode::NOT_FOUND, "not found"),
    })
}
