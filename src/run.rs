//! `run`, `cookies` and `probe` entry points: start the proxy, spawn the child, propagate exit.
//! OWNER: proxy worker (lead).
use crate::{
    config::{Cli, Command, RunArgs},
    cookies::{self, Cookie},
    devtools,
    expiry::login,
    probe, proxy,
};
use anyhow::{Context, Result, bail};
use url::Url;

/// Returns the process exit code.
pub fn main(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Cookies(src) => {
            let found = cookies::load_for(&src.target, &src)?;
            eprintln!("ssoxy: from {}", found.profile);
            for name in found.cookies.iter().map(|c| &c.name) {
                println!("{name}");
            }
            Ok(0)
        }
        Command::Login(args) => devtools::login(&args),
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
    let origin = target.origin().ascii_serialization();

    // Fail before touching any cookie if the command would never reach the proxy.
    let hits: usize = args.command[1..]
        .iter()
        .chain(args.env.iter().map(|(_, v)| v))
        .map(|s| replace_origin(s, &origin, "").1)
        .sum();
    if hits == 0 {
        bail!(
            "{origin} does not appear in the command's arguments or in any --env value, so the \
             command would never use the proxy. Pass it where the tool takes its URL, for example \
             `--env SOME_URL={origin}` or `-- some-tool --url {origin}`"
        );
    }

    // Seed the jar from the test/seed cookies or the browser. No session means nothing to do, so
    // fail now; when the user is simply not logged in, open the login page first.
    // With --fetch-in-browser there are no cookies: the browser keeps the session and makes
    // every request, over a connection opened (and approved) here, before the command starts.
    let mut relay = None;
    let seed = if !args.seed_cookie.is_empty() {
        parse_seed_cookies(&args.seed_cookie, &target)
    } else {
        let loaded = if args.fetch_in_browser {
            devtools::relay::connect(args.source.browser, &target)
                .await
                .map(|r| {
                    relay = Some(std::sync::Arc::new(r));
                    Vec::new()
                })
        } else {
            let src = args.source.clone();
            let t = target.clone();
            tokio::task::spawn_blocking(move || cookies::load_for(&t, &src))
                .await
                .context("cookie read task panicked")?
                .map(|found| {
                    let names: Vec<_> = found.cookies.iter().map(|c| c.name.as_str()).collect();
                    eprintln!(
                        "ssoxy: sending {} cookie(s) from {} to {origin}: {}",
                        names.len(),
                        found.profile,
                        names.join(", ")
                    );
                    found.cookies
                })
        };
        match loaded {
            Ok(cookies) => cookies,
            Err(e) => {
                if e.is::<cookies::NoCookies>() {
                    let login_url = args.login_url.clone().unwrap_or_else(|| target.clone());
                    login::open_once(
                        &target,
                        &login_url,
                        args.state_dir.as_deref(),
                        login::Opener::for_run(&args),
                    );
                }
                return Err(e);
            }
        }
    };

    let secret = random_secret();
    let proxy = proxy::start(&args, seed, secret.clone(), relay.clone()).await?;
    let local_url = format!("http://127.0.0.1:{}", proxy.port);

    let mut child = build_child(&args, &origin, &local_url, &secret)
        .spawn()
        .with_context(|| format!("spawning child: {}", args.command.join(" ")))?;

    // Wait for the child to exit, or for Ctrl-C/SIGTERM to stop it.
    let code = tokio::select! {
        status = child.wait() => exit_code(status.context("waiting on child")?),
        _ = shutdown_signal() => {
            let _ = child.start_kill();
            exit_code(child.wait().await.context("waiting on child after signal")?)
        }
    };
    if let Some(relay) = relay {
        relay.close().await;
    }
    Ok(code)
}

fn build_child(
    args: &RunArgs,
    origin: &str,
    local_url: &str,
    secret: &str,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(&args.command[0]);
    for arg in &args.command[1..] {
        cmd.arg(replace_origin(arg, origin, local_url).0);
    }
    for (k, v) in &args.env {
        cmd.env(k, replace_origin(v, origin, local_url).0);
    }
    cmd.env(&args.token_env, secret);
    cmd
}

/// Replaces each `origin` in `s` that is not followed by more host or port characters, so
/// `https://a.test` matches `https://a.test/x` but not `https://a.test.evil` or `https://a.test:8443`.
/// Returns the new string and how many occurrences were replaced.
fn replace_origin(s: &str, origin: &str, with: &str) -> (String, usize) {
    let (mut out, mut count, mut rest) = (String::with_capacity(s.len()), 0, s);
    while let Some(i) = rest.find(origin) {
        let after = &rest[i + origin.len()..];
        let continues_host = after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_'));
        out.push_str(&rest[..i]);
        if continues_host {
            out.push_str(origin);
        } else {
            out.push_str(with);
            count += 1;
        }
        rest = after;
    }
    out.push_str(rest);
    (out, count)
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

#[cfg(test)]
mod tests {
    use super::replace_origin;

    const O: &str = "https://app.example.org";
    const L: &str = "http://127.0.0.1:5555";

    #[test]
    fn replaces_origin_on_a_boundary_only() {
        let cases = [
            ("https://app.example.org", "http://127.0.0.1:5555", 1),
            ("https://app.example.org/", "http://127.0.0.1:5555/", 1),
            (
                "https://app.example.org/job/x?a=1",
                "http://127.0.0.1:5555/job/x?a=1",
                1,
            ),
            (
                "--url=https://app.example.org",
                "--url=http://127.0.0.1:5555",
                1,
            ),
            (
                "https://app.example.org.evil.com",
                "https://app.example.org.evil.com",
                0,
            ),
            (
                "https://app.example.org:8443/x",
                "https://app.example.org:8443/x",
                0,
            ),
            (
                "https://app.example.organization",
                "https://app.example.organization",
                0,
            ),
            (
                "a https://app.example.org b https://app.example.org/",
                "a http://127.0.0.1:5555 b http://127.0.0.1:5555/",
                2,
            ),
            ("no target here", "no target here", 0),
        ];
        for (input, want, n) in cases {
            assert_eq!(
                replace_origin(input, O, L),
                (want.to_owned(), n),
                "input: {input}"
            );
        }
    }
}
