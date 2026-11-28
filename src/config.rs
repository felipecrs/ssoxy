//! CLI definition and the resolved run configuration. Owned by the lead.
use clap::{Args, Parser, Subcommand, ValueEnum};
use url::Url;

#[derive(Parser, Debug)]
#[command(version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Run a command with a loopback proxy that attaches your browser session for TARGET.
    Run(RunArgs),
    /// Print the names (never values) of the cookies the browser would send to TARGET.
    Cookies(SourceArgs),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

#[derive(Args, Debug, Clone)]
pub struct SourceArgs {
    /// Target origin, e.g. https://ci.example.com
    pub target: Url,
    /// Browser to read cookies from (default: auto-detect the most recently used profile with cookies for the target).
    #[arg(long, value_enum)]
    pub browser: Option<BrowserKind>,
    /// Browser profile directory name, e.g. "Default" or "Profile 2".
    #[arg(long)]
    pub profile: Option<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum BrowserKind {
    Chrome,
    Edge,
    Brave,
    Chromium,
    Vivaldi,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum OnExpiry {
    /// Answer the child with a 401 and keep running; the next request re-reads cookies.
    Fail,
    /// Exit non-zero so the supervising host restarts the wrapper.
    Exit,
}

#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    #[command(flatten)]
    pub source: SourceArgs,
    /// Set an env var for the child. The target URL inside VALUE is replaced with the local proxy URL,
    /// like in the command's arguments. Repeatable.
    #[arg(long = "env", value_name = "KEY=VALUE", value_parser = parse_env)]
    pub env: Vec<(String, String)>,
    /// Env var set to the per-run secret. Clients that send it as `Authorization: Bearer` make it the lock.
    #[arg(long = "token-env", value_name = "VAR")]
    pub token_env: Option<String>,
    /// URL opened in the browser on session expiry (default: the target root).
    #[arg(long)]
    pub login_url: Option<Url>,
    #[arg(long, value_enum, default_value = "fail")]
    pub on_expiry: OnExpiry,
    /// Do not add `X-Requested-With: XMLHttpRequest` to upstream requests.
    #[arg(long)]
    pub no_xhr_header: bool,
    /// Local port (default: ephemeral).
    #[arg(long, default_value_t = 0)]
    pub port: u16,
    /// Test hook: seed the jar with `name=value` directly instead of reading a browser. Repeatable. Hidden.
    #[arg(long = "seed-cookie", value_name = "NAME=VALUE", hide = true)]
    pub seed_cookie: Vec<String>,
    /// Test hook: never open a real browser on expiry. Hidden.
    #[arg(long, hide = true)]
    pub no_open: bool,
    /// Test hook: directory for status/lock files instead of the OS cache dir. Hidden.
    #[arg(long, hide = true, env = "SSOXY_STATE_DIR")]
    pub state_dir: Option<std::path::PathBuf>,
    /// The command to run, after `--`.
    #[arg(last = true, required = true, num_args = 1..)]
    pub command: Vec<String>,
}

/// Hidden diagnostic client used by the end-to-end tests (and handy for manual debugging).
#[derive(Args, Debug, Clone)]
pub struct ProbeArgs {
    /// Base URL of the proxy to talk to (usually injected via `ssoxy run --env`).
    #[arg(long, env = "SSOXY_PROBE_URL")]
    pub url: Url,
    /// Path to GET (default "/echo").
    #[arg(long, default_value = "/echo")]
    pub path: String,
    /// Send `Accept: application/json`.
    #[arg(long)]
    pub accept_json: bool,
    /// Send `Authorization: Bearer <value of this env var>` (used to carry the per-run secret).
    #[arg(long, value_name = "VAR")]
    pub bearer_env: Option<String>,
    /// Sleep this many seconds instead of making a request (for signal-propagation tests).
    #[arg(long)]
    pub sleep_secs: Option<u64>,
    /// After the request, sleep this many seconds before exiting (for on-expiry=exit tests).
    #[arg(long)]
    pub hold_secs: Option<u64>,
    /// Send a bogus `Origin` header (should be rejected by the proxy).
    #[arg(long)]
    pub send_origin: bool,
    /// Send a bogus `Host` header (should be rejected by the proxy).
    #[arg(long)]
    pub bad_host: bool,
    /// Exit with this code after the request.
    #[arg(long, default_value_t = 0)]
    pub exit_code: u8,
}

fn parse_env(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.to_owned(), v.to_owned())),
        _ => Err(format!("expected KEY=VALUE, got {s:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_nested_double_dash_for_the_child() {
        // `mise x pkg -- cmd` must reach the child untouched (the README example relies on it).
        let cli = Cli::try_parse_from([
            "ssoxy",
            "run",
            "https://ci.example.com",
            "--env",
            "URL=https://ci.example.com",
            "--",
            "mise",
            "x",
            "pipx:tool",
            "--",
            "tool",
            "--url",
            "https://ci.example.com",
        ])
        .unwrap();
        let Command::Run(args) = cli.command else {
            panic!("not run")
        };
        assert_eq!(args.env, [("URL".into(), "https://ci.example.com".into())]);
        assert_eq!(
            args.command,
            [
                "mise",
                "x",
                "pipx:tool",
                "--",
                "tool",
                "--url",
                "https://ci.example.com"
            ]
        );
    }

    #[test]
    fn rejects_env_without_equals() {
        assert!(
            Cli::try_parse_from(["ssoxy", "run", "https://a.test", "--env", "NOPE", "--", "x"])
                .is_err()
        );
        assert!(
            Cli::try_parse_from(["ssoxy", "run", "https://a.test", "--env", "=v", "--", "x"])
                .is_err()
        );
    }
}
