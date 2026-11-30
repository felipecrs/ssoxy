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
    /// Open ssoxy's own profile of a browser at URL, for `--devtools dedicated`. Log in, then
    /// close the window.
    Login(LoginArgs),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

#[derive(Args, Debug, Clone)]
pub struct SourceArgs {
    /// Target origin, e.g. https://app.example.org
    pub target: Url,
    /// Browser to read cookies from. ssoxy reads only this browser.
    #[arg(long, value_enum)]
    pub browser: BrowserKind,
    /// Profile to read, by directory name ("Default", "Profile 2") or full path. Needed when
    /// more than one profile of the browser has cookies for the target.
    #[arg(long)]
    pub profile: Option<String>,
    /// Ask the browser for its cookies over the DevTools protocol instead of reading its cookie
    /// files. `running`: your running browser, once you allow remote debugging at
    /// chrome://inspect/#remote-debugging; it asks you to approve each connection.
    /// `dedicated`: a separate profile that ssoxy starts; log in to it with `ssoxy login`.
    #[arg(long, value_enum, value_name = "MODE", conflicts_with = "profile")]
    pub devtools: Option<DevtoolsMode>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum DevtoolsMode {
    Running,
    Dedicated,
}

#[derive(Args, Debug, Clone)]
pub struct LoginArgs {
    /// Page to open, usually the site's login page.
    pub url: Url,
    /// Browser whose ssoxy profile to open.
    #[arg(long, value_enum)]
    pub browser: BrowserKind,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum BrowserKind {
    Chrome,
    Edge,
    Brave,
    Chromium,
    Vivaldi,
}

#[derive(Args, Debug, Clone)]
pub struct RunArgs {
    #[command(flatten)]
    pub source: SourceArgs,
    /// Set an env var for the child. The target URL inside VALUE is replaced with the local proxy URL,
    /// like in the command's arguments. Repeatable.
    #[arg(long = "env", value_name = "KEY=VALUE", value_parser = parse_env)]
    pub env: Vec<(String, String)>,
    /// Env var that receives a random per-run secret. The command must send it on every request
    /// in `Authorization`: as `Bearer <secret>`, another `<scheme> <secret>`, or the Basic password.
    #[arg(long = "token-env", value_name = "VAR")]
    pub token_env: String,
    /// Read no cookies: keep the session in your running browser and have a tab on TARGET's
    /// origin make every request, over one DevTools connection that you allow at
    /// chrome://inspect/#remote-debugging. Responses arrive whole, not streamed.
    #[arg(long, conflicts_with_all = ["devtools", "profile", "seed_cookie"])]
    pub fetch_in_browser: bool,
    /// URL opened in the browser on session expiry (default: the target root).
    #[arg(long)]
    pub login_url: Option<Url>,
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
    /// Test hook: directory for the login dedupe file instead of the OS cache dir. Hidden.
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
    /// POST this JSON body instead of a GET.
    #[arg(long)]
    pub data: Option<String>,
    /// Send N requests at once, each with `?i=<n>`, and print one `STATUS <code> MATCH` line per
    /// request whose answer echoes its own `i`.
    #[arg(long, value_name = "N")]
    pub concurrent: Option<usize>,
    /// Send `Authorization: Bearer <value of this env var>` (used to carry the per-run secret).
    #[arg(long, value_name = "VAR")]
    pub bearer_env: Option<String>,
    /// Send Basic auth with user `ssoxy` and the value of this env var as the password.
    #[arg(long, value_name = "VAR")]
    pub basic_env: Option<String>,
    /// Sleep this many seconds instead of making a request (for signal-propagation tests).
    #[arg(long)]
    pub sleep_secs: Option<u64>,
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

    /// `ssoxy run https://a.test --browser chrome --token-env T <rest>`
    fn run_with(rest: &[&str]) -> Result<Cli, clap::Error> {
        let head = [
            "ssoxy",
            "run",
            "https://a.test",
            "--browser",
            "chrome",
            "--token-env",
            "T",
        ];
        Cli::try_parse_from(head.iter().chain(rest))
    }

    #[test]
    fn requires_browser_and_token_env() {
        assert!(run_with(&["--", "x"]).is_ok());
        let no_browser = [
            "ssoxy",
            "run",
            "https://a.test",
            "--token-env",
            "T",
            "--",
            "x",
        ];
        assert!(Cli::try_parse_from(no_browser).is_err());
        let no_token = [
            "ssoxy",
            "run",
            "https://a.test",
            "--browser",
            "chrome",
            "--",
            "x",
        ];
        assert!(Cli::try_parse_from(no_token).is_err());
        assert!(Cli::try_parse_from(["ssoxy", "cookies", "https://a.test"]).is_err());
    }

    #[test]
    fn keeps_nested_double_dash_for_the_child() {
        // `mise x pkg -- cmd` must reach the child untouched (the README example relies on it).
        let cli = Cli::try_parse_from([
            "ssoxy",
            "run",
            "https://app.example.org",
            "--browser",
            "brave",
            "--token-env",
            "TOKEN",
            "--env",
            "URL=https://app.example.org",
            "--",
            "mise",
            "x",
            "pipx:tool",
            "--",
            "tool",
            "--url",
            "https://app.example.org",
        ])
        .unwrap();
        let Command::Run(args) = cli.command else {
            panic!("not run")
        };
        assert_eq!(args.env, [("URL".into(), "https://app.example.org".into())]);
        assert_eq!(
            args.command,
            [
                "mise",
                "x",
                "pipx:tool",
                "--",
                "tool",
                "--url",
                "https://app.example.org"
            ]
        );
    }

    #[test]
    fn rejects_env_without_equals() {
        assert!(run_with(&["--env", "K=v", "--", "x"]).is_ok());
        assert!(run_with(&["--env", "NOPE", "--", "x"]).is_err());
        assert!(run_with(&["--env", "=v", "--", "x"]).is_err());
    }
}
