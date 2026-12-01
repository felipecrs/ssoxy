//! `ssoxy-ui-cookies`: the visible-capture method binary (experimental). Parse its CLI, build the
//! on-screen cookie source, and hand off to core's cookie-replay proxy.
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use ssoxy_core::config::{BrowserKind, ProbeArgs, RunArgs};
use ssoxy_ui_cookies::{CaptureOptions, UiCookieSource, capture::check_capture_url};
use std::path::PathBuf;
use std::sync::Arc;
use url::Url;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant, reason = "parsed once at startup")]
enum Command {
    /// Run a command with a loopback proxy that replays your browser session for TARGET, copied
    /// once on screen through the browser's DevTools. Experimental, Windows only; see
    /// docs/adr/0007-visible-cookie-capture.md.
    Run(RunCmd),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

/// How ssoxy drives the browser to copy the session.
#[derive(Args, Debug)]
struct CaptureCli {
    /// Browser to copy the session from.
    #[arg(long, value_enum)]
    browser: BrowserKind,
    /// Use your running browser: bring its most recent window to the front and open a new window
    /// there for the capture, closed again afterwards. Mutually exclusive with --launch.
    #[arg(long)]
    attach: bool,
    /// Start the browser for the capture instead. Pass --user-data-dir for a throwaway profile; your
    /// normal profile only works this way when the browser is not already running. Mutually
    /// exclusive with --attach.
    #[arg(long)]
    launch: bool,
    /// With --launch: the (throwaway) profile directory to use.
    #[arg(long)]
    user_data_dir: Option<PathBuf>,
    /// The page whose request is copied (default: the target). Its cookies are the ones replayed,
    /// so pick a page under the path your session cookie is scoped to. Must be on the target's
    /// origin.
    #[arg(long)]
    capture_url: Option<Url>,
    /// Seconds to wait for each step of the capture.
    #[arg(long, default_value_t = 30)]
    timeout: u64,
}

/// `run` plus the capture's own flags.
#[derive(Args, Debug)]
struct RunCmd {
    #[command(flatten)]
    run: RunArgs,
    #[command(flatten)]
    capture: CaptureCli,
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match dispatch(cli) {
        Ok(code) => std::process::ExitCode::from(code),
        Err(e) => {
            eprintln!("ssoxy: {e:#}");
            std::process::ExitCode::from(70)
        }
    }
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Run(cmd) => {
            let RunCmd { run, capture: c } = cmd;
            if c.attach == c.launch {
                anyhow::bail!(
                    "choose exactly one of --attach (use your running browser) or --launch (start \
                     the browser for the capture)"
                );
            }
            let capture_url = c.capture_url.unwrap_or_else(|| run.target.clone());
            check_capture_url(&run.target, &capture_url)?;
            let source = Arc::new(UiCookieSource::new(CaptureOptions {
                browser: c.browser,
                capture_url,
                timeout: c.timeout,
                launch: c.launch,
                user_data_dir: c.user_data_dir,
            }));
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(run, source))
        }
        Command::Probe(args) => runtime()?.block_on(ssoxy_core::probe::run(args)),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")
}
