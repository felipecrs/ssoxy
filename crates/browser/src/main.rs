//! `ssoxy-browser`: the browser-backend method binary. Parse its CLI, open one DevTools connection
//! to the browser, and hand core a [`BrowserUpstream`] that proxies every request through it.
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use ssoxy_browser::{BrowserUpstream, connect};
use ssoxy_core::config::{BrowserKind, ProbeArgs, RunArgs};
use std::sync::Arc;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run a command with a loopback proxy where your browser makes every request for TARGET.
    Run(RunCmd),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

/// `run` plus the browser-backend's own flags.
#[derive(Args, Debug)]
struct RunCmd {
    #[command(flatten)]
    run: RunArgs,
    /// Browser to drive. ssoxy connects only to this browser, through its approval dialog.
    #[arg(long, value_enum)]
    browser: BrowserKind,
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
        Command::Run(cmd) => runtime()?.block_on(async move {
            // Fail before the "Allow remote debugging?" dialog if the command would never reach
            // the proxy.
            ssoxy_core::run::ensure_target_reachable(&cmd.run)?;
            let relay = Arc::new(connect(cmd.browser, &cmd.run.target).await?);
            let upstream = BrowserUpstream::new(&cmd.run.target, relay.clone());
            let code = ssoxy_core::run::run(cmd.run, upstream).await;
            relay.close().await;
            code
        }),
        Command::Probe(args) => runtime()?.block_on(ssoxy_core::probe::run(args)),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")
}
