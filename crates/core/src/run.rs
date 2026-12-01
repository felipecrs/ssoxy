//! Core run entry points: validate, start the proxy, spawn the child, propagate the exit code.
//! A method binary parses its CLI, builds its [`Upstream`] (or [`CookieSource`]) and hands off
//! here. OWNER: proxy worker (lead).
use crate::{
    config::RunArgs,
    cookie::{Cookie, CookieSource, Found, NoCookies},
    expiry::login,
    notify, proxy,
    upstream::{CookieReplayUpstream, Upstream},
};
use anyhow::{Context, Result, bail};
use std::process::ExitCode;
use std::sync::Arc;
use url::Url;

/// A method binary's exit: the command's own code, or for an error the message on stderr and 70. The
/// error's first line also goes to the desktop when notifications are on, since an MCP host hides
/// stderr and the user would otherwise not learn why their server stopped. Either way it first lets
/// the notifications still pending reach the desktop (see [`notify::flush`]).
pub fn exit(result: Result<u8>) -> ExitCode {
    let code = match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ssoxy: {e:#}");
            notify::desktop("stopped", &notify::first_line(&e));
            70
        }
    };
    notify::flush();
    ExitCode::from(code)
}

/// Run a command against a loopback proxy fulfilled by `upstream`. For methods that proxy through
/// the browser directly; cookie-extracting methods use [`run_with_cookie_source`] instead. Returns
/// the process exit code.
pub async fn run<U: Upstream>(args: RunArgs, upstream: U) -> Result<u8> {
    notify::init(args.notify);
    ensure_target_reachable(&args)?;
    serve(args, upstream).await
}

/// Run a command against a loopback proxy that replays the cookies `source` supplies. The startup
/// read prints which profile was used and the cookie names (never values); with no session it
/// opens the login page and returns the error. Returns the process exit code.
pub async fn run_with_cookie_source(args: RunArgs, source: Arc<dyn CookieSource>) -> Result<u8> {
    notify::init(args.notify);
    // Fail before touching any cookie if the command would never reach the proxy.
    ensure_target_reachable(&args)?;

    let target = args.target.clone();
    let origin = target.origin().ascii_serialization();

    // The hidden --seed-cookie test hook stands in for the real source (no browser read).
    let seeded = !args.seed_cookie.is_empty();
    let source: Arc<dyn CookieSource> = if seeded {
        Arc::new(SeedSource(args.seed_cookie.clone()))
    } else {
        source
    };

    // Seed the jar once. No session means nothing to do, so fail now; when the user is simply not
    // logged in, open the login page first.
    let seed = {
        let s = source.clone();
        let t = target.clone();
        let loaded = tokio::task::spawn_blocking(move || s.load(&t))
            .await
            .context("cookie read task panicked")?;
        match loaded {
            Ok(found) => {
                if !seeded {
                    let names: Vec<_> = found.cookies.iter().map(|c| c.name.as_str()).collect();
                    eprintln!(
                        "ssoxy: sending {} cookie(s) from {} to {origin}: {}",
                        names.len(),
                        found.profile,
                        names.join(", ")
                    );
                }
                found.cookies
            }
            Err(e) => {
                if e.is::<NoCookies>() {
                    let login_url = args.login_url.clone().unwrap_or_else(|| target.clone());
                    login::open_once(&target, args.state_dir.as_deref(), args.no_open, || {
                        source.open_login(&login_url)
                    });
                }
                return Err(e);
            }
        }
    };

    let upstream = CookieReplayUpstream::new(target, seed, source)?;
    serve(args, upstream).await
}

/// Start the proxy, spawn the child pointed at it, and wait for it to exit or for a shutdown signal.
async fn serve<U: Upstream>(args: RunArgs, upstream: U) -> Result<u8> {
    let target = args.target.clone();
    let origin = target.origin().ascii_serialization();

    let secret = random_secret();
    let proxy = proxy::start(&args, upstream, secret.clone()).await?;
    let local_url = format!("http://127.0.0.1:{}", proxy.port);

    // Listen before the child exists: a signal that lands right after the spawn would otherwise
    // kill ssoxy with its default action and leave the child running.
    let shutdown = shutdown_signal()?;
    let mut child = build_child(&args, &origin, &local_url, &secret)
        .spawn()
        .with_context(|| format!("spawning child: {}", args.command.join(" ")))?;

    // Wait for the child to exit, or for Ctrl-C/SIGTERM to stop it.
    let code = tokio::select! {
        status = child.wait() => exit_code(status.context("waiting on child")?),
        _ = shutdown => {
            let _ = child.start_kill();
            exit_code(child.wait().await.context("waiting on child after signal")?)
        }
    };
    Ok(code)
}

/// Fail before starting the command if the target origin appears in neither the command's arguments
/// nor any --env value, so the command would never reach the proxy. Public so a method that must
/// touch the browser before [`run`] (the browser backend opens a consented connection first) can
/// bail on a misconfigured command before prompting the user.
pub fn ensure_target_reachable(args: &RunArgs) -> Result<()> {
    let origin = args.target.origin().ascii_serialization();
    let hits: usize = args.command[1..]
        .iter()
        .chain(args.env.iter().map(|(_, v)| v))
        .map(|s| replace_origin(s, &origin, "").1)
        .sum();
    if hits == 0 {
        // The fix first: a notification shows only the first line.
        bail!(
            "pass {origin} where the command takes its URL, for example `--env SOME_URL={origin}` \
             or `-- some-tool --url {origin}`\n{origin} does not appear in the command's arguments \
             or in any --env value, so the command would never use the proxy"
        );
    }
    Ok(())
}

/// The --seed-cookie test hook as a [`CookieSource`]: host-scope each `name=value` to the target.
struct SeedSource(Vec<String>);

impl CookieSource for SeedSource {
    fn load(&self, target: &Url) -> Result<Found> {
        Ok(Found {
            profile: "seed cookies".to_string(),
            cookies: parse_seed_cookies(&self.0, target),
        })
    }
}

/// Parse `--seed-cookie name=value` into cookies host-scoped to the target (test/seed path).
fn parse_seed_cookies(specs: &[String], target: &Url) -> Vec<Cookie> {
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

/// Registers the Ctrl-C/SIGTERM handlers now (tokio's `ctrl_c()` would wait for its first poll)
/// and returns a future that resolves on the first of them.
fn shutdown_signal() -> Result<impl Future<Output = ()>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut int = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
        let mut term = signal(SignalKind::terminate()).context("listening for SIGTERM")?;
        Ok(async move {
            tokio::select! {
                _ = int.recv() => {},
                _ = term.recv() => {},
            }
        })
    }
    #[cfg(windows)]
    {
        let mut ctrl_c = tokio::signal::windows::ctrl_c().context("listening for Ctrl-C")?;
        Ok(async move {
            ctrl_c.recv().await;
        })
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
