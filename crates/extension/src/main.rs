//! `ssoxy-extension`: the extension method binary. When the browser starts it as the native
//! messaging host it runs the host loop; otherwise it parses its CLI and hands off to core with
//! the extension cookie source.
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use ssoxy_core::bridge::McpArgs;
use ssoxy_core::config::{ProbeArgs, RunArgs};
use ssoxy_extension::{ExtensionSource, HostArgs, install, uninstall};
use std::sync::Arc;
use url::Url;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run a command with a loopback proxy that attaches your browser session for TARGET, read
    /// through the ssoxy browser extension.
    Run(RunArgs),
    /// Serve the remote MCP server at URL on stdio, for any MCP host, with your browser session for
    /// its site attached to every request.
    Mcp(McpArgs),
    /// Print the names (never values) of the cookies the extension would send to TARGET.
    Cookies(CookiesCmd),
    /// Write the ssoxy extension for a browser to load, and register the native messaging host that
    /// browser starts. Run once per browser, and again after an upgrade to update the extension.
    #[command(alias = "install-native-host")]
    Install(HostArgs),
    /// Remove a browser's native messaging host registration, and the extension's files once no
    /// browser is registered.
    #[command(alias = "uninstall-native-host")]
    Uninstall(HostArgs),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

#[derive(clap::Args, Debug)]
struct CookiesCmd {
    /// Target origin, e.g. https://app.example.org
    target: Url,
}

fn main() -> std::process::ExitCode {
    // The browser starts a native messaging host as `<path> chrome-extension://<id>/ [...]`.
    if std::env::args()
        .nth(1)
        .is_some_and(|a| a.starts_with("chrome-extension://"))
    {
        ssoxy_extension::host::main();
    }
    ssoxy_core::bridge::serve_if_child();
    ssoxy_core::run::exit(dispatch(Cli::parse()))
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Cookies(cmd) => {
            let found = ssoxy_extension::load_for(&cmd.target)?;
            eprintln!("ssoxy: from {}", found.profile);
            for name in found.cookies.iter().map(|c| &c.name) {
                println!("{name}");
            }
            Ok(0)
        }
        Command::Run(run) => runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(
            run,
            Arc::new(ExtensionSource),
        )),
        Command::Mcp(mcp) => dispatch(Cli {
            command: Command::Run(mcp.into_run()?),
        }),
        Command::Install(args) => install(args),
        Command::Uninstall(args) => uninstall(args),
        Command::Probe(args) => runtime()?.block_on(ssoxy_core::probe::run(args)),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")
}
