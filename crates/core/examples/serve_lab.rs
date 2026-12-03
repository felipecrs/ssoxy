//! A lab for `serve` (ADR 0014), to try MCP hosts against it with no real site or browser: core's
//! fake MCP server, which wants the session cookie, served at `http://127.0.0.1:<PORT>/mcp`.
//! On `<PORT + 1>`, `/login` and `/logout` stand in for signing in and out in the browser, and
//! `/log` prints what the fake server saw. The site is a gate on `<PORT + 2>` in front of the fake
//! server, which answers 401 while signed out, as a site whose session ended does.
//!
//! `cargo run -p ssoxy-core --example serve_lab -- 8931`
use ssoxy_core::serve::{ServeArgs, serve};
use ssoxy_core::testkit::{Login, start_mcp};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let port: u16 = std::env::args()
        .nth(1)
        .as_deref()
        .unwrap_or("8931")
        .parse()?;
    let mcp = Arc::new(start_mcp());
    let login = Arc::new(Login::default());
    let control = tokio::net::TcpListener::bind(("127.0.0.1", port + 1)).await?;
    let (session, server) = (login.clone(), mcp.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut conn, _)) = control.accept().await else {
                continue;
            };
            let mut buf = [0; 4096];
            let n = conn.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]);
            let path = head.split_whitespace().nth(1).unwrap_or("/");
            let body = match path {
                "/login" => {
                    session.0.store(true, Ordering::SeqCst);
                    "signed in (lab)".to_owned()
                }
                "/logout" => {
                    session.0.store(false, Ordering::SeqCst);
                    "signed out (lab)".to_owned()
                }
                "/log" => server.log().join("\n"),
                _ => "not found".to_owned(),
            };
            eprintln!("lab: {path}");
            let answer = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = conn.write_all(answer.as_bytes()).await;
        }
    });
    let gate = tokio::net::TcpListener::bind(("127.0.0.1", port + 2)).await?;
    let (session, upstream) = (login.clone(), format!("{}/mcp", mcp.origin()));
    tokio::spawn(async move {
        let client = ssoxy_core::upstream::http_client()
            .no_proxy()
            .build()
            .unwrap();
        loop {
            let Ok((conn, _)) = gate.accept().await else {
                continue;
            };
            let (session, client, upstream) = (session.clone(), client.clone(), upstream.clone());
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(
                    move |req: hyper::Request<hyper::body::Incoming>| {
                        let (session, client, upstream) =
                            (session.clone(), client.clone(), upstream.clone());
                        async move { gated(req, &session, &client, &upstream).await }
                    },
                );
                let _ = hyper_util::server::conn::auto::Builder::new(
                    hyper_util::rt::TokioExecutor::new(),
                )
                .serve_connection(hyper_util::rt::TokioIo::new(conn), svc)
                .await;
            });
        }
    });
    let state = tempfile::tempdir()?;
    let args = ServeArgs {
        url: format!("http://127.0.0.1:{}/mcp", port + 2).parse()?,
        port,
        login_url: Some(format!("http://127.0.0.1:{}/login", port + 1).parse()?),
        state_dir: Some(state.path().to_owned()),
    };
    serve(args, login).await?;
    Ok(())
}

type Body =
    http_body_util::combinators::BoxBody<bytes::Bytes, Box<dyn std::error::Error + Send + Sync>>;

/// The gate: 401 while signed out, else the request passed on to the fake server.
async fn gated(
    req: hyper::Request<hyper::body::Incoming>,
    session: &Login,
    client: &reqwest::Client,
    upstream: &str,
) -> Result<hyper::Response<Body>, std::convert::Infallible> {
    use futures_util::TryStreamExt;
    use http_body_util::BodyExt;
    if !session.0.load(Ordering::SeqCst) {
        let body = http_body_util::Full::new(bytes::Bytes::from("log in"))
            .map_err(|e| match e {})
            .boxed();
        return Ok(hyper::Response::builder().status(401).body(body).unwrap());
    }
    let (parts, body) = req.into_parts();
    let body = body
        .collect()
        .await
        .map(|b| b.to_bytes())
        .unwrap_or_default();
    let mut headers = parts.headers;
    headers.remove(hyper::header::HOST);
    let resp = client
        .request(parts.method, upstream)
        .headers(headers)
        .body(body)
        .send()
        .await;
    let Ok(resp) = resp else {
        let body = http_body_util::Full::new(bytes::Bytes::from("down"))
            .map_err(|e| match e {})
            .boxed();
        return Ok(hyper::Response::builder().status(502).body(body).unwrap());
    };
    let mut out = hyper::Response::builder().status(resp.status());
    for (k, v) in resp.headers() {
        if k != hyper::header::TRANSFER_ENCODING {
            out = out.header(k, v);
        }
    }
    let stream = resp
        .bytes_stream()
        .map_ok(hyper::body::Frame::data)
        .map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { Box::new(e) });
    Ok(out
        .body(BodyExt::boxed(http_body_util::StreamBody::new(stream)))
        .unwrap())
}
