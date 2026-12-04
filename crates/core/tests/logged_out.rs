//! Starting while logged out: ssoxy runs the command anyway, answers 401 without contacting the
//! site until the session appears, then picks it up with no restart.
use anyhow::Result;
use clap::Parser;
use ssoxy_core::config::RunArgs;
use ssoxy_core::cookie::{CookieSource, Found, NoCookies, NotReady};
use ssoxy_core::testkit::{Login, SESSION_VALUE};
use ssoxy_core::upstream::{CookieReplayUpstream, Upstream, UpstreamRequest, UpstreamResponse};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use url::Url;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    run: RunArgs,
}

fn args(target: &str, state: &std::path::Path, command: &[&str]) -> RunArgs {
    let state = state.to_str().unwrap();
    let env = "SITE={url}".to_owned();
    let mut argv = vec![
        "ssoxy",
        target,
        "--env",
        "SSOXY_TOKEN={token}",
        "--env",
        &env,
        "--no-open",
        "--notify",
        "never",
        "--ask",
        "never",
        "--state-dir",
        state,
        "--",
    ];
    argv.extend_from_slice(command);
    Cli::parse_from(argv).run
}

/// A site that answers 200 to anyone, as some do to anonymous API calls, and records each request.
async fn site() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut buf = vec![0; 8192];
            let n = conn.read(&mut buf).await.unwrap();
            log.lock()
                .unwrap()
                .push(String::from_utf8_lossy(&buf[..n]).to_lowercase());
            let _ = conn
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .await;
        }
    });
    (origin, seen)
}

#[tokio::test]
async fn answers_401_until_the_session_appears_then_uses_it() {
    let (origin, seen) = site().await;
    let state = tempfile::tempdir().unwrap();
    let args = args(&origin, state.path(), &["unused"]);
    let source = Arc::new(Login::default());
    let upstream = CookieReplayUpstream::new(args.target.clone(), vec![], source.clone()).unwrap();
    let proxy = ssoxy_core::proxy::start(&args, upstream, "s3cret".into())
        .await
        .unwrap();
    let get = || {
        ssoxy_core::upstream::http_client()
            .build()
            .unwrap()
            .get(format!("http://127.0.0.1:{}/api", proxy.port))
            .bearer_auth("s3cret")
            .send()
    };

    let before = get().await.unwrap();
    assert_eq!(before.status(), 401);
    assert!(before.text().await.unwrap().contains("log in"));
    assert!(
        seen.lock().unwrap().is_empty(),
        "a request went out without a session"
    );

    source.0.store(true, Ordering::SeqCst);
    // Past the refresh cooldown, which reuses the logged-out read for 3 seconds.
    tokio::time::sleep(std::time::Duration::from_millis(3100)).await;
    let after = get().await.unwrap();
    assert_eq!(after.status(), 200);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let sent = format!("cookie: sid={SESSION_VALUE}");
    assert!(seen[0].contains(&sent), "request: {}", seen[0]);
}

#[tokio::test]
async fn starts_the_command_when_logged_out_and_stops_on_other_errors() {
    struct Locked;
    impl CookieSource for Locked {
        fn load(&self, _: &Url) -> Result<Found> {
            anyhow::bail!("the cookie database is locked")
        }
    }
    /// Logged out, from a source that would rather stop than start that way.
    struct Stops;
    impl CookieSource for Stops {
        fn load(&self, _: &Url) -> Result<Found> {
            Err(NoCookies("log in first".into()).into())
        }
        fn start_logged_out(&self) -> bool {
            false
        }
    }
    /// A source that asks before it reads, so it reads on the first request only.
    struct Asks;
    impl CookieSource for Asks {
        fn load(&self, _: &Url) -> Result<Found> {
            unreachable!("read before the first request")
        }
        fn start_logged_out(&self) -> bool {
            false
        }
        fn read_at_start(&self) -> bool {
            false
        }
    }
    let state = tempfile::tempdir().unwrap();
    // This test binary as the command, running no test: it exits 0 at once on every platform.
    let me = std::env::current_exe().unwrap();
    let me = me.to_str().unwrap();
    let command = [me, "--exact", "no such test"];
    let run = |source: Arc<dyn CookieSource>| {
        ssoxy_core::run::run_with_cookie_source(
            args("https://app.test", state.path(), &command),
            source,
        )
    };

    assert_eq!(run(Arc::new(Login::default())).await.unwrap(), 0);
    let err = run(Arc::new(Locked)).await.unwrap_err();
    assert!(err.to_string().contains("locked"), "{err:#}");
    let err = run(Arc::new(Stops)).await.unwrap_err();
    assert!(err.is::<NoCookies>(), "{err:#}");
    assert_eq!(run(Arc::new(Asks)).await.unwrap(), 0);
}

#[tokio::test]
async fn read_on_request_reads_nothing_for_a_command_that_sends_no_request() {
    /// A source that reads at start, as `ssoxy-cookies` does, unless a shim says to wait.
    struct Unread;
    impl CookieSource for Unread {
        fn load(&self, _: &Url) -> Result<Found> {
            unreachable!("read for a command that sends no request")
        }
    }
    let state = tempfile::tempdir().unwrap();
    let me = std::env::current_exe().unwrap();
    let command = [me.to_str().unwrap(), "--exact", "no such test"];
    let mut args = args("https://app.test", state.path(), &command);
    args.read_on_request = true;
    let code = ssoxy_core::run::run_with_cookie_source(args, Arc::new(Unread)).await;
    assert_eq!(code.unwrap(), 0);
}

#[tokio::test]
async fn starts_the_command_before_the_browser() {
    /// A source whose browser is not running.
    struct Closed;
    impl CookieSource for Closed {
        fn load(&self, _: &Url) -> Result<Found> {
            Err(NotReady("could not reach the browser: start it".into()).into())
        }
    }
    let state = tempfile::tempdir().unwrap();
    let me = std::env::current_exe().unwrap();
    let command = [
        me.to_str().unwrap(),
        "--exact",
        "request_through_ssoxy",
        "--ignored",
    ];
    let code = ssoxy_core::run::run_with_cookie_source(
        args("https://app.test", state.path(), &command),
        Arc::new(Closed),
    )
    .await
    .unwrap();
    assert_eq!(code, 0, "the command's request got another answer");
}

/// Only the host's `initialize` says whether it shows ssoxy's sign-in page itself, so `mcp` opens
/// nothing at start: its first request does, for a host that doesn't.
#[tokio::test]
async fn an_mcp_server_started_signed_out_opens_nothing_at_start() {
    /// A method the user is signed out of, which counts the login pages it opened.
    struct SignedOut(Arc<AtomicUsize>);
    impl Upstream for SignedOut {
        async fn send(&self, _: UpstreamRequest) -> Result<UpstreamResponse> {
            unreachable!("the command sends no request")
        }
        fn open_login(&self, _: &Url) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let state = tempfile::tempdir().unwrap();
    let me = std::env::current_exe().unwrap();
    let command = [me.to_str().unwrap(), "--exact", "no such test"];
    let mut args = args("https://app.test", state.path(), &command);
    (args.bridge, args.no_open) = (true, false);
    let opened = Arc::new(AtomicUsize::new(0));
    let why = NoCookies("Log in to https://app.test".into()).into();
    let code = ssoxy_core::run::run_signed_out(args, SignedOut(opened.clone()), why)
        .await
        .unwrap();
    assert_eq!(code, 0);
    assert_eq!(opened.load(Ordering::SeqCst), 0);
}

/// The command `starts_the_command_before_the_browser` runs: a request through ssoxy, whose 401
/// says to start the browser, not to log in. With no `Retry-After`, so the mcp bridge does not wait
/// to ask again: the browser takes longer to start than the bridge would wait.
#[tokio::test]
#[ignore = "runs as the command of starts_the_command_before_the_browser"]
async fn request_through_ssoxy() {
    let (Ok(site), Ok(token)) = (std::env::var("SITE"), std::env::var("SSOXY_TOKEN")) else {
        return;
    };
    let resp = ssoxy_core::upstream::http_client()
        .build()
        .unwrap()
        .get(format!("{site}/api"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
    assert!(resp.headers().get("retry-after").is_none());
    let body = resp.text().await.unwrap();
    assert!(body.contains("start it"), "{body}");
    assert!(!body.contains("log in"), "{body}");
}
