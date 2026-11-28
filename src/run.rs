//! `run`, `cookies` and `probe` entry points: start the proxy, spawn the child, propagate exit.
//! OWNER: proxy worker (lead).
use crate::{
    config::{Cli, Command, RunArgs},
    cookies::{self, Cookie},
    probe, proxy,
};
use anyhow::{Context, Result};
use std::sync::Arc;
use tokio::sync::Notify;
use url::Url;

/// Returns the process exit code.
pub fn main(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Cookies(src) => {
            let cookies = cookies::load_for(&src.target, &src)?;
            for name in cookies.iter().map(|c| &c.name) {
                println!("{name}");
            }
            Ok(0)
        }
        Command::Run(args) => runtime()?.block_on(run(args)),
        Command::Probe(args) => runtime()?.block_on(probe::run(args)),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")
}

/// Parse `--seed-cookie name=value` into cookies host-scoped to the target (test/seed path).
pub fn parse_seed_cookies(specs: &[String], target: &Url) -> Vec<Cookie> {
    let host = target.host_str().unwrap_or("localhost").to_string();
    let secure = target.scheme() == "https";
    specs
        .iter()
        .filter_map(|s| s.split_once('='))
        .map(|(name, value)| Cookie {
            name: name.to_string(),
            value: value.to_string(),
            domain: host.clone(),
            path: "/".to_string(),
            secure,
            http_only: false,
            expires: None,
            partition_key: None,
        })
        .collect()
}

async fn run(args: RunArgs) -> Result<u8> {
    let target = args.source.target.clone();

    // Seed the jar: either the test/seed cookies, or the browser's cookies for the target.
    // An empty browser result is fine (first request triggers the login flow); an *error* is fatal.
    let seed = if !args.seed_cookie.is_empty() {
        parse_seed_cookies(&args.seed_cookie, &target)
    } else {
        let src = args.source.clone();
        let t = target.clone();
        tokio::task::spawn_blocking(move || cookies::load_for(&t, &src))
            .await
            .context("cookie read task panicked")??
    };

    let secret = random_secret();
    let exit_notify = Arc::new(Notify::new());
    let proxy = proxy::start(&args, seed, secret.clone(), exit_notify.clone()).await?;
    let local_url = format!("http://127.0.0.1:{}", proxy.port);

    let mut child = build_child(&args, &local_url, &secret, &target)
        .spawn()
        .with_context(|| format!("spawning child: {}", args.command.join(" ")))?;

    // Wait for: the child to exit, a confirmed expiry in `exit` mode, or Ctrl-C/SIGTERM.
    let code = tokio::select! {
        status = child.wait() => exit_code(status.context("waiting on child")?),
        _ = exit_notify.notified() => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            75 // EX_TEMPFAIL: tell a supervising host to restart us
        }
        _ = shutdown_signal() => {
            let _ = child.start_kill();
            exit_code(child.wait().await.context("waiting on child after signal")?)
        }
    };
    Ok(code)
}

fn build_child(
    args: &RunArgs,
    local_url: &str,
    secret: &str,
    target: &Url,
) -> tokio::process::Command {
    let origin = target.origin().ascii_serialization();
    let rewrite = |s: &str| -> String {
        if args.no_rewrite {
            s.to_string()
        } else {
            // Replace the target origin (with or without trailing slash) by the local URL.
            s.replace(&format!("{origin}/"), &format!("{local_url}/"))
                .replace(&origin, local_url)
        }
    };

    let mut cmd = tokio::process::Command::new(&args.command[0]);
    for arg in &args.command[1..] {
        cmd.arg(rewrite(arg));
    }
    // Rewrite target-origin occurrences in inherited env values too (e.g. a preset TEAMCITY_URL).
    if !args.no_rewrite {
        for (k, v) in std::env::vars() {
            if v.contains(&origin) {
                cmd.env(k, rewrite(&v));
            }
        }
    }
    for var in &args.url_env {
        cmd.env(var, local_url);
    }
    if let Some(var) = &args.token_env {
        cmd.env(var, secret);
    }
    cmd
}

fn exit_code(status: std::process::ExitStatus) -> u8 {
    if let Some(code) = status.code() {
        return code as u8;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128u8.wrapping_add(sig as u8);
        }
    }
    1
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = term.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn random_secret() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("OS RNG");
    b.iter().map(|x| format!("{x:02x}")).collect()
}
