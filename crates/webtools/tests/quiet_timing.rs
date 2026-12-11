//! The quiet tier against ssoxy's own browser on a local lab page (ADR 0056): how long each takes
//! to start and to load a page, and that both read the same page. A real headless Chrome over its
//! pipe, on a throwaway profile, never a window, and a server on this machine: like `browser.rs`, it
//! runs only when `SSOXY_REQUIRE_BROWSER` is set. It prints the table the ADR quotes.
use ssoxy_core::config::BrowserKind;
use ssoxy_webtools::browser::{Browse, Browser, Load, Via};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};
use url::Url;

/// A page of about the size of a store's results, with its content in the response.
fn lab_page() -> String {
    let items: String = (0..300)
        .map(|i| {
            format!(
                "<li class=item><a href=\"/p/{i}\">Product {i}</a> <span class=price>R$ {i},90</span></li>"
            )
        })
        .collect();
    format!("<!doctype html><title>Lab</title><main><ul>{items}</ul></main>")
}

fn serve() -> u16 {
    let listener = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let body = lab_page();
    std::thread::spawn(move || {
        for mut conn in listener.incoming().flatten() {
            let body = body.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let _ = conn.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = conn.write_all(reply.as_bytes());
            });
        }
    });
    port
}

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

#[tokio::test(flavor = "multi_thread")]
async fn the_quiet_tier_and_ssoxys_own_browser_read_the_same_lab_page() {
    if std::env::var_os("SSOXY_REQUIRE_BROWSER").is_none() {
        return;
    }
    let port = serve();
    // Hosts that are this machine: a host is paced apart from the others, so no load waits. macOS
    // answers on 127.0.0.1 only, so the ones that don't answer are left out.
    let hosts: Vec<&str> = [
        "127.0.0.1",
        "127.0.0.2",
        "127.0.0.3",
        "127.0.0.4",
        "127.0.0.5",
        "localhost",
    ]
    .into_iter()
    .filter(|h| {
        let ip = if *h == "localhost" { "127.0.0.1" } else { h };
        let addr = std::net::SocketAddr::new(ip.parse().unwrap(), port);
        std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
    })
    .collect();
    assert!(hosts.len() >= 2, "{hosts:?}");
    let url = |i: usize| Url::parse(&format!("http://{}:{port}/", hosts[i])).unwrap();
    let render = Load {
        render: true,
        ..Load::default()
    };
    let b = Browser::new(BrowserKind::Chrome, None, Via::Own);
    let started = Instant::now();
    b.enable_quiet().unwrap();
    let quiet_start = started.elapsed();
    let mut quiet = Vec::new();
    let mut seen = String::new();
    for i in 0..hosts.len() {
        let at = Instant::now();
        let page = b.open(&url(i), Load::default()).await.unwrap();
        quiet.push(at.elapsed());
        assert_eq!(page.tier, ssoxy_webtools::page::Tier::Quiet);
        seen = page.html;
    }
    // Cold: the browser starts on its first page.
    let at = Instant::now();
    let rendered = b.open(&url(0), render.clone()).await.unwrap();
    let browser_cold = at.elapsed();
    assert_eq!(rendered.tier, ssoxy_webtools::page::Tier::Browser);
    let mut browser = Vec::new();
    for i in 1..hosts.len() {
        let at = Instant::now();
        let page = b.open(&url(i), render.clone()).await.unwrap();
        browser.push(at.elapsed());
        // The same page: its items, as the browser's DOM and the response have them.
        let count = |h: &str| h.matches("class=\"item\"").count() + h.matches("class=item").count();
        assert_eq!(count(&page.html), 300);
        assert_eq!(count(&seen), 300);
    }
    b.shutdown().await;
    println!(
        "\n| | quiet | ssoxy's own browser |\n|---|---|---|\n| start (client built; browser not started) | {quiet_start:?} | none |\n| first page, cold | {:?} | {browser_cold:?} |\n| a page, median of {} / {} | {:?} | {:?} |\n",
        quiet[0],
        quiet.len() - 1,
        browser.len(),
        median(quiet[1..].to_vec()),
        median(browser),
    );
}
