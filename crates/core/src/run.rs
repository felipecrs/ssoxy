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
use std::process::{ExitCode, ExitStatus};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use url::Url;

/// How long the child gets to exit once ssoxy is asked to stop, before ssoxy kills it. It must end
/// before the host's SIGKILL reaches ssoxy, which would leave the child running on macOS. The MCP
/// SDKs' `close()` sends SIGKILL 2 s after SIGTERM, and the TypeScript SDK's version-negotiation
/// probe (`versionNegotiation: 'auto'`, since v2.4.0) only 1 s after it.
const STOP_GRACE: Duration = Duration::from_millis(900);

/// The child's exit code when it does not fit the `u8` that [`ExitCode`] holds: Windows codes are 32
/// bits, such as an NTSTATUS after a crash. [`exit`] passes it on whole.
static WIDE_CODE: OnceLock<i32> = OnceLock::new();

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
    match WIDE_CODE.get() {
        // 1 is what [`exit_code`] returned in its place.
        Some(&wide) if code == 1 => std::process::exit(wide),
        _ => ExitCode::from(code),
    }
}

/// The tokio runtime a method binary runs its async work on.
pub fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")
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
/// opens the login page and starts the command anyway, unless the source says not to. Returns the
/// process exit code.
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

    // Seed the jar once. When the user is simply not logged in, open the login page and start
    // anyway with an empty jar: the proxy answers 401 without contacting the site until a re-read
    // finds the session, so an MCP host keeps the server instead of marking it failed. Any other
    // failure (a locked store, a keychain prompt, an unknown profile) needs a fix the login page
    // does not bring, so it stops ssoxy here.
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
            Err(e) if e.is::<NoCookies>() => {
                let login_url = args.login_url.clone().unwrap_or_else(|| target.clone());
                // The source says "Log in to" the URL it read the session for. `mcp` reads it
                // for the endpoint, which is no page to log in on. Only that phrase changes: the
                // message can name the URL for another reason, such as where capture looked.
                let e: anyhow::Error = NoCookies(format!("{e:#}").replace(
                    &format!("Log in to {target}"),
                    &format!("Log in to {login_url}"),
                ))
                .into();
                let first =
                    login::open_once(&target, args.state_dir.as_deref(), args.no_open, || {
                        source.open_login(&login_url)
                    });
                if !source.start_logged_out() {
                    return Err(e);
                }
                let meanwhile = "The command runs meanwhile, and its requests get 401 until ssoxy \
                                 reads your session; no restart needed.";
                eprintln!("ssoxy: {e:#}. {meanwhile}");
                // One notification however many wrappers start logged out together, as for an
                // expiry. The source's first line says how to log in for this method (in which
                // browser or window, and whether to quit or close it after).
                if first {
                    let opened = if args.no_open {
                        ""
                    } else {
                        " ssoxy opened the login page."
                    };
                    notify::desktop(
                        "needs you to log in",
                        &format!("{}{opened} {meanwhile}", notify::first_line(&e)),
                    );
                }
                Vec::new()
            }
            Err(e) => return Err(e),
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
        .map_err(|e| spawn_error(&args.command[0], e))?;
    #[cfg(windows)]
    kill_on_exit(&child);

    // Wait for the child to exit, or for Ctrl-C/SIGTERM to stop it.
    let status = tokio::select! {
        status = child.wait() => status.context("waiting on child")?,
        signal = shutdown => stop(&mut child, signal).await?,
    };
    Ok(exit_code(status))
}

/// Stop the child after ssoxy got `signal`: pass a SIGTERM on, give the child [`STOP_GRACE`] to
/// exit, then kill it. A SIGINT is not passed on: Ctrl-C in a terminal already reached the child,
/// which is in the same process group (on Windows, every process on the console gets it), and a
/// second one makes some programs quit at once. MCP hosts stop a stdio server with SIGTERM.
async fn stop(child: &mut tokio::process::Child, signal: Signal) -> Result<ExitStatus> {
    #[cfg(unix)]
    if signal == libc::SIGTERM
        && let Some(pid) = child.id()
    {
        // SAFETY: kill(2) takes no pointers. The pid is our own child, not reaped yet (id() is
        // Some until wait() reaps it), so it cannot name another process.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
    #[cfg(windows)]
    let () = signal;
    if let Ok(status) = tokio::time::timeout(STOP_GRACE, child.wait()).await {
        return status.context("waiting on child after signal");
    }
    let _ = child.start_kill();
    child
        .wait()
        .await
        .context("waiting on child after killing it")
}

/// Put the child in a job object that Windows kills when ssoxy exits, however it exits: an MCP host
/// that stops ssoxy with TerminateProcess would otherwise leave the child, and everything it
/// started, running. Best effort: without the job the run goes on as before.
/// shortcut: the child joins the job just after it starts, so a grandchild it spawns in that first
/// moment stays outside; spawn suspended if that ever matters.
#[cfg(windows)]
fn kill_on_exit(child: &tokio::process::Child) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    let Some(process) = child.raw_handle() else {
        return;
    };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: `limits` outlives the call that reads it, with its size passed alongside, and
    // `process` is the live child's handle, which `child` keeps open. The job handle is never
    // closed: Windows closes it when ssoxy exits, which is what kills the job.
    let joined = unsafe {
        CreateJobObjectW(None, windows::core::PCWSTR::null()).and_then(|job| {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )?;
            AssignProcessToJobObject(job, HANDLE(process))
        })
    };
    if let Err(e) = joined {
        eprintln!("ssoxy: could not tie the command to ssoxy's lifetime: {e}");
    }
}

/// Why the command did not start, with the fix first since a notification shows only that.
fn spawn_error(program: &str, e: std::io::Error) -> anyhow::Error {
    if e.kind() != std::io::ErrorKind::NotFound {
        return anyhow::Error::new(e).context(format!("could not start {program}"));
    }
    // Windows looks a bare name up as `<name>.exe` only, so script shims such as `npx.cmd` are
    // not found, while they work in a shell. On Unix NotFound also means a script's `#!`
    // interpreter is missing.
    let hint = if cfg!(windows) {
        ": install it or give its full path. On Windows only .exe files are found by name, so \
         start Node and Python tools through `mise x`, as the README shows"
    } else {
        ", or the interpreter its #! line names: install it or give its full path"
    };
    anyhow::anyhow!("could not find {program}{hint}")
}

/// Fail before starting the command if it could never use the proxy: the target origin appears in
/// neither the command's arguments nor any --env value, or no --env value has [`TOKEN`] to give the
/// command the per-run secret, or an argument has it. Public so a method that must touch the browser
/// before [`run`] (the browser backend opens a consented connection first) can bail on a
/// misconfigured command before prompting the user.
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
    if !args.env.iter().any(|(_, v)| v.contains(TOKEN)) {
        bail!(
            "put {{token}} in an --env value, such as `--env 'API_TOKEN={{token}}'`, quoted for \
             PowerShell and fish\nthe command must send ssoxy's per-run token on every request, and \
             no --env value has {{token}}, which ssoxy replaces with it"
        );
    }
    if args.command[1..].iter().any(|a| a.contains(TOKEN)) {
        bail!(
            "pass {{token}} through --env, not in the command's arguments\nother users on the \
             machine can read a command's arguments, so ssoxy puts its token only in the environment"
        );
    }
    Ok(())
}

/// The placeholder for the per-run secret in --env values. Only there: the command's arguments are
/// visible to every user on the machine, its environment only to the user who runs it.
const TOKEN: &str = "{token}";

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
        let v = replace_origin(v, origin, local_url).0;
        cmd.env(k, v.replace(TOKEN, secret));
    }
    for (k, v) in loopback_no_proxy(|name| child_var(args, name)) {
        cmd.env(k, v);
    }
    #[cfg(target_os = "linux")]
    {
        // The kernel kills the child when the thread that spawned it exits. That is the main
        // thread, which `block_on` runs ssoxy on, so it means when ssoxy exits, even by SIGKILL.
        // macOS has no equivalent.
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: prctl(2) and getppid(2) are async-signal-safe, and nothing here allocates: the
        // child of a multi-threaded process may not call malloc before exec.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // ssoxy died before the prctl took effect. Nobody is left to read a message.
                if libc::getppid() != parent {
                    return Err(std::io::ErrorKind::Other.into());
                }
                Ok(())
            });
        }
    }
    cmd
}

/// The value the child gets for `name`: the last `--env` that sets it, else ssoxy's own.
fn child_var(args: &RunArgs, name: &str) -> Option<String> {
    // Windows environment names are case-insensitive.
    let same = |k: &str| k == name || (cfg!(windows) && k.eq_ignore_ascii_case(name));
    match args.env.iter().rev().find(|(k, _)| same(k)) {
        Some((_, v)) => Some(v.clone()),
        None => std::env::var(name).ok(),
    }
}

/// `NO_PROXY` and `no_proxy` with `127.0.0.1` and `localhost` added, so a child whose HTTP client
/// takes a proxy from `HTTP(S)_PROXY` or `ALL_PROXY` reaches the loopback proxy directly. Nothing
/// is added when none of those is set: Python reads the system proxy (Windows Internet settings,
/// macOS network settings) only when no `*_proxy` variable exists, so a lone `no_proxy` would turn
/// it off for every host. Each variable the child already gets keeps its list. When neither is
/// set both are, since clients differ in which one they read, and when both are set Python, Node
/// and curl prefer the lowercase one, so creating only the missing one would hide the user's list.
fn loopback_no_proxy(get: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
    const PROXIES: [&str; 6] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    if !PROXIES
        .iter()
        .any(|&n| get(n).is_some_and(|v| !v.is_empty()))
    {
        return Vec::new();
    }
    const NAMES: [&str; 2] = ["NO_PROXY", "no_proxy"];
    let set: Vec<_> = NAMES.iter().filter_map(|&n| Some((n, get(n)?))).collect();
    if set.is_empty() {
        return NAMES.map(|n| (n, "127.0.0.1,localhost".to_owned())).into();
    }
    set.into_iter()
        .map(|(n, list)| (n, with_loopback(&list)))
        .collect()
}

/// `list` with `127.0.0.1` and `localhost` appended where missing. A lone `*` already bypasses
/// every host, and curl and Python recognise it only as the whole value, so it stays as is.
fn with_loopback(list: &str) -> String {
    if list.trim() == "*" {
        return list.to_owned();
    }
    let mut out = list.trim_end_matches([',', ' ']).to_owned();
    for host in ["127.0.0.1", "localhost"] {
        if !list.split(',').any(|e| e.trim().eq_ignore_ascii_case(host)) {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(host);
        }
    }
    out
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
        // Only Windows codes can be wider; truncating them would make 256 a success.
        return u8::try_from(code).unwrap_or_else(|_| {
            let _ = WIDE_CODE.set(code);
            1
        });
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

/// The signal that asked ssoxy to stop: its number on Unix; on Windows only Ctrl-C is caught.
#[cfg(unix)]
type Signal = libc::c_int;
#[cfg(windows)]
type Signal = ();

/// Registers the Ctrl-C/SIGTERM handlers now (tokio's `ctrl_c()` would wait for its first poll)
/// and returns a future that resolves on the first of them.
fn shutdown_signal() -> Result<impl Future<Output = Signal>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut int = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
        let mut term = signal(SignalKind::terminate()).context("listening for SIGTERM")?;
        Ok(async move {
            tokio::select! {
                _ = int.recv() => libc::SIGINT,
                _ = term.recv() => libc::SIGTERM,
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
    use super::{
        build_child, ensure_target_reachable, loopback_no_proxy, replace_origin, with_loopback,
    };

    /// `t <argv>` parsed as `run`'s arguments.
    fn run_args(argv: &[&str]) -> crate::config::RunArgs {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        Cli::try_parse_from(std::iter::once("t").chain(argv.iter().copied()))
            .unwrap()
            .run
    }

    #[test]
    fn puts_the_token_in_env_values_and_nowhere_else() {
        let headers = r#"VAULT_HEADERS={"Authorization":"Bearer {token}","X":"{token}"}"#;
        let args = run_args(&[
            "http://app.test",
            "--env",
            headers,
            "--env",
            "U=http://app.test/x?t={token}",
            "--",
            "x",
            "{token}",
        ]);
        let cmd = build_child(&args, "http://app.test", "http://127.0.0.1:1", "s3cret");
        let env = |cmd: &tokio::process::Command, name: &str| {
            let v = cmd.as_std().get_envs().find(|(k, _)| *k == name);
            v.and_then(|(_, v)| Some(v?.to_str()?.to_owned()))
        };
        assert_eq!(
            env(&cmd, "VAULT_HEADERS").as_deref(),
            Some(r#"{"Authorization":"Bearer s3cret","X":"s3cret"}"#)
        );
        assert_eq!(
            env(&cmd, "U").as_deref(),
            Some("http://127.0.0.1:1/x?t=s3cret")
        );
        let argv: Vec<_> = cmd.as_std().get_args().collect();
        assert_eq!(argv, ["{token}"], "arguments are visible to every user");
    }

    #[test]
    fn needs_the_token_in_an_env_value_and_never_in_an_argument() {
        let url = "U=http://app.test";
        let none = run_args(&["http://app.test", "--env", url, "--", "x"]);
        let e = ensure_target_reachable(&none).unwrap_err().to_string();
        assert!(e.starts_with("put {token} in an --env value"), "{e}");
        let env = ["http://app.test", "--env", url, "--env", "T={token}"];
        let arg = run_args(&[&env[..], &["--", "x", "--token={token}"]].concat());
        let e = ensure_target_reachable(&arg).unwrap_err().to_string();
        assert!(e.starts_with("pass {token} through --env"), "{e}");
        let with = run_args(&[
            "http://app.test",
            "--env",
            url,
            "--env",
            "T={token}",
            "--",
            "x",
        ]);
        assert!(ensure_target_reachable(&with).is_ok());
    }

    #[test]
    fn the_child_s_no_proxy_takes_the_last_env_and_gets_loopback() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        let cli = Cli::try_parse_from([
            "t",
            "http://app.test",
            "--env",
            "T={token}",
            "--env",
            "https_proxy=http://corp:3128",
            "--env",
            "NO_PROXY=old.example",
            "--env",
            "NO_PROXY=corp.example",
            "--",
            "x",
        ])
        .unwrap();
        let cmd = build_child(&cli.run, "http://app.test", "http://127.0.0.1:1", "s");
        // Windows keeps one variable whatever the case, so look it up the way it does.
        let no_proxy = cmd
            .as_std()
            .get_envs()
            .find(|(k, _)| k.eq_ignore_ascii_case("NO_PROXY"))
            .and_then(|(_, v)| v?.to_str());
        assert_eq!(no_proxy, Some("corp.example,127.0.0.1,localhost"));
    }

    #[test]
    fn adds_loopback_to_no_proxy_and_keeps_the_users_list() {
        let cases = [
            ("", "127.0.0.1,localhost"),
            ("corp.example", "corp.example,127.0.0.1,localhost"),
            ("corp.example, ", "corp.example,127.0.0.1,localhost"),
            ("localhost", "localhost,127.0.0.1"),
            ("127.0.0.1, LOCALHOST", "127.0.0.1, LOCALHOST"),
            ("*", "*"),
            (
                ".corp.example,10.0.0.0/8",
                ".corp.example,10.0.0.0/8,127.0.0.1,localhost",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(with_loopback(input), want, "input: {input:?}");
        }
    }

    #[test]
    fn sets_both_no_proxy_names_only_when_neither_is_set() {
        let proxy = |n: &str| (n == "https_proxy").then(|| "http://corp:3128".to_owned());
        let none = loopback_no_proxy(proxy);
        assert_eq!(
            none,
            [
                ("NO_PROXY", "127.0.0.1,localhost".into()),
                ("no_proxy", "127.0.0.1,localhost".into())
            ]
        );
        // Adding the lowercase one would hide the user's uppercase list from clients that prefer
        // lowercase.
        let upper = loopback_no_proxy(|n| match n {
            "NO_PROXY" => Some("corp".into()),
            n => proxy(n),
        });
        assert_eq!(upper, [("NO_PROXY", "corp,127.0.0.1,localhost".into())]);
        let both = loopback_no_proxy(|n| Some(n.into()));
        assert_eq!(
            both,
            [
                ("NO_PROXY", "NO_PROXY,127.0.0.1,localhost".into()),
                ("no_proxy", "no_proxy,127.0.0.1,localhost".into())
            ]
        );
    }

    /// `--login-url` changes where the message says to log in, and no other URL in it: here
    /// ssoxy-capture's, which names where it looked.
    #[tokio::test]
    async fn a_logged_out_start_keeps_other_urls_in_the_message() {
        use crate::cookie::{CookieSource, Found, NoCookies};
        use clap::Parser;
        struct Capture;
        impl CookieSource for Capture {
            fn load(&self, target: &url::Url) -> anyhow::Result<Found> {
                Err(NoCookies(format!(
                    "Chrome sent no cookies to {target}api/me: log in there, then try again"
                ))
                .into())
            }
            fn start_logged_out(&self) -> bool {
                false
            }
        }
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            run: crate::config::RunArgs,
        }
        let state = tempfile::tempdir().unwrap();
        let cli = Cli::try_parse_from([
            "t",
            "https://app.example.org/",
            "--env",
            "T={token}",
            "--login-url",
            "https://sso.example.org/login",
            "--no-open",
            "--state-dir",
            state.path().to_str().unwrap(),
            "--",
            "x",
            "https://app.example.org/",
        ])
        .unwrap();
        let e = super::run_with_cookie_source(cli.run, std::sync::Arc::new(Capture))
            .await
            .unwrap_err();
        assert_eq!(
            e.to_string(),
            "Chrome sent no cookies to https://app.example.org/api/me: log in there, then try again"
        );
    }

    #[test]
    fn leaves_no_proxy_alone_without_a_proxy_variable() {
        // A system proxy only: a new no_proxy would make Python ignore it for every host.
        assert!(loopback_no_proxy(|_| None).is_empty());
        assert!(loopback_no_proxy(|n| (n == "HTTP_PROXY").then(String::new)).is_empty());
        assert!(loopback_no_proxy(|n| (n == "no_proxy").then(|| "corp".into())).is_empty());
    }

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
