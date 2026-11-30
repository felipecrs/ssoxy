//! `ssoxy-ui`: the screen method binary (experimental). Parse its CLI, build the screen Upstream,
//! and hand off to core. The screen method drives the browser's address bar and reads the body
//! from the accessibility tree; it is a Windows-only prototype and does not yet work on Chrome.
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use ssoxy_core::config::{BrowserKind, ProbeArgs, RunArgs};
use ssoxy_ui::{ScreenOptions, ScreenUpstream};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run a command with a loopback proxy that fetches each GET for TARGET through your browser's
    /// address bar. Experimental, Windows only, GET only; see docs/adr/0006-screen-automation.md.
    Run(RunCmd),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

/// How ssoxy drives the browser for the screen method.
#[derive(Args, Debug)]
struct ScreenCli {
    /// Browser to drive. ssoxy drives only this browser.
    #[arg(long, value_enum)]
    browser: BrowserKind,
    /// Seconds to wait for the page to load and its body to appear in the accessibility tree.
    #[arg(long, default_value_t = 20)]
    timeout: u64,
    /// Open an isolated browser profile and navigate it, instead of driving your running browser.
    /// For demos and tests: it injects no keystrokes and does not touch your real session.
    #[arg(long)]
    launch: bool,
    /// With --launch: the (throwaway) profile directory to use.
    #[arg(long)]
    user_data_dir: Option<PathBuf>,
    /// Substring to match the browser window's title when reading (default: the target host). Hidden.
    #[arg(long, hide = true)]
    window: Option<String>,
}

/// `run` plus the screen method's own flags.
#[derive(Args, Debug)]
struct RunCmd {
    #[command(flatten)]
    run: RunArgs,
    #[command(flatten)]
    screen: ScreenCli,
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
            let opts = ScreenOptions {
                browser: cmd.screen.browser,
                timeout: cmd.screen.timeout,
                launch: cmd.screen.launch,
                user_data_dir: cmd.screen.user_data_dir,
                window: cmd.screen.window,
            };
            let upstream = ScreenUpstream::new(&cmd.run.target, opts);
            runtime()?.block_on(ssoxy_core::run::run(cmd.run, upstream))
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
