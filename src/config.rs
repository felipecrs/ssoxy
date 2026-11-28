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
    /// Windows only: allow Chrome 127+ App-Bound (v20) cookie decryption, which injects into a browser process. Off by default.
    #[arg(long)]
    pub allow_abe_injection: bool,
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
    /// Env var(s) set to the local proxy URL (http://127.0.0.1:PORT) for the child. Repeatable.
    #[arg(long = "url-env", value_name = "VAR")]
    pub url_env: Vec<String>,
    /// Env var set to the per-run secret. Clients that send it as `Authorization: Bearer` make it the lock.
    #[arg(long = "token-env", value_name = "VAR")]
    pub token_env: Option<String>,
    /// URL opened in the browser on session expiry (default: the target root).
    #[arg(long)]
    pub login_url: Option<Url>,
    #[arg(long, value_enum, default_value = "fail")]
    pub on_expiry: OnExpiry,
    /// Do not replace occurrences of the target origin in the child's args and env with the local URL.
    #[arg(long)]
    pub no_rewrite: bool,
    /// Do not add `X-Requested-With: XMLHttpRequest` to upstream requests.
    #[arg(long)]
    pub no_xhr_header: bool,
    /// Local port (default: ephemeral).
    #[arg(long, default_value_t = 0)]
    pub port: u16,
    /// Test hook: never open a real browser on expiry.
    #[arg(long, hide = true)]
    pub no_open: bool,
    /// Test hook: directory for status/lock files instead of the OS cache dir.
    #[arg(long, hide = true, env = "SSOXY_STATE_DIR")]
    pub state_dir: Option<std::path::PathBuf>,
    /// The command to run, after `--`.
    #[arg(last = true, required = true, num_args = 1..)]
    pub command: Vec<String>,
}
