//! `ssoxy-browser`: the browser-backend method binary. Parse its CLI, open one DevTools connection
//! to the browser, and hand core a [`BrowserUpstream`] that proxies every request through it.
use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use ssoxy_browser::{BrowserUpstream, connect};
use ssoxy_core::bridge::{self, McpArgs};
use ssoxy_core::config::{BrowserKind, ProbeArgs, RunArgs};
use ssoxy_core::run::runtime;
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
    /// Serve the remote MCP server at URL on stdio, for any MCP host, with your browser session for
    /// its site attached to every request.
    Mcp(McpCmd),
    /// Answer to another name, such as `teamcity`, and run that command through ssoxy when started
    /// under it. See `shim add --help`.
    #[command(subcommand)]
    Shim(ssoxy_core::shim::Cmd),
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

/// `mcp` plus the browser-backend's own flags.
#[derive(Args, Debug)]
struct McpCmd {
    #[command(flatten)]
    mcp: McpArgs,
    /// Browser to drive. ssoxy connects only to this browser, through its approval dialog.
    #[arg(long, value_enum)]
    browser: BrowserKind,
}

fn main() -> std::process::ExitCode {
    ssoxy_core::bridge::serve_if_child();
    let args = ssoxy_core::settings::argv(env!("CARGO_BIN_NAME"), Cli::command);
    ssoxy_core::run::exit(dispatch(Cli::parse_from(args)))
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Run(cmd) => runtime()?.block_on(async move {
            // Before the connection, whose refusal the user must fix (core's run sets it again).
            ssoxy_core::notify::init(cmd.run.notify);
            ssoxy_core::ask::init(cmd.run.ask);
            // Fail before the "Allow remote debugging?" dialog if the command would never reach
            // the proxy.
            ssoxy_core::run::ensure_target_reachable(&cmd.run)?;
            let (relay, signed_out) = connect(cmd.browser, &cmd.run.target).await?;
            let relay = Arc::new(relay);
            let upstream = BrowserUpstream::new(&cmd.run.target, relay.clone());
            let code = match signed_out {
                Some(why) => ssoxy_core::run::run_signed_out(cmd.run, upstream, why).await,
                None => ssoxy_core::run::run(cmd.run, upstream).await,
            };
            relay.close().await;
            code
        }),
        Command::Mcp(cmd) => {
            let mut run = cmd.mcp.into_run()?;
            // The browser hands back a response only once it is complete, so the bridge's GET
            // stream would deliver nothing.
            run.env
                .push((bridge::NO_STREAM_ENV.to_owned(), "1".to_owned()));
            dispatch(Cli {
                command: Command::Run(RunCmd {
                    run,
                    browser: cmd.browser,
                }),
            })
        }
        Command::Shim(cmd) => ssoxy_core::shim::command(cmd, env!("CARGO_BIN_NAME"), Cli::command),
        Command::Probe(args) => runtime()?.block_on(ssoxy_core::probe::run(args)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every flag of `run` and `mcp` is a key a site can hold, and none has a short form.
    #[test]
    fn a_site_can_hold_every_flag() {
        ssoxy_core::settings::check_cli(&Cli::command());
    }
}
