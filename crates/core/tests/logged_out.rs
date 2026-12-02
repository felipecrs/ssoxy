//! Starting while logged out: ssoxy runs the command anyway, answers 401 without contacting the
//! site until the session appears, then picks it up with no restart.
use anyhow::Result;
use clap::Parser;
use ssoxy_core::config::RunArgs;
use ssoxy_core::cookie::{Cookie, CookieSource, Found, NoCookies, NotReady};
use ssoxy_core::upstream::CookieReplayUpstream;
use std::sync::atomic::{AtomicBool, Ordering};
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
    let env = format!("SITE={target}");
    let mut argv = vec![
        "ssoxy",
        target,
        "--token-env",
        "SSOXY_TOKEN",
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

/// Logged out until `logged_in` is set, then a session cookie for 127.0.0.1.
#[derive(Default)]
struct Login(AtomicBool);

impl CookieSource for Login {
    fn load(&self, _: &Url) -> Result<Found> {
        if !self.0.load(Ordering::SeqCst) {
            return Err(NoCookies("log in first".into()).into());
        }
        Ok(Found {
            profile: "test".into(),
            cookies: vec![Cookie {
                name: "sid".into(),
                value: "1".into(),
                domain: "127.0.0.1".into(),
                path: "/".into(),
                secure: false,
                http_only: true,
                expires: None,
                partition_key: None,
            }],
        })
    }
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
        reqwest::Client::new()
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
    assert!(seen[0].contains("cookie: sid=1"), "request: {}", seen[0]);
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

/// The command `starts_the_command_before_the_browser` runs: a request through ssoxy, whose 401
/// says to start the browser, not to log in.
#[tokio::test]
#[ignore = "runs as the command of starts_the_command_before_the_browser"]
async fn request_through_ssoxy() {
    let (Ok(site), Ok(token)) = (std::env::var("SITE"), std::env::var("SSOXY_TOKEN")) else {
        return;
    };
    let resp = reqwest::Client::new()
        .get(format!("{site}/api"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
    let body = resp.text().await.unwrap();
    assert!(body.contains("start it"), "{body}");
    assert!(!body.contains("log in"), "{body}");
}
