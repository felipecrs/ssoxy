//! `ssoxy-extension`: the extension method binary. When the browser starts it as the native
//! messaging host it runs the host loop; otherwise it parses its CLI and hands off to core with
//! the extension cookie source.
use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand};
use ssoxy_core::bridge::McpArgs;
use ssoxy_core::config::{ProbeArgs, RunArgs};
use ssoxy_core::run::runtime;
use ssoxy_extension::{ExtensionSource, HostArgs, InstallArgs, install, uninstall};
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
    /// Serve the remote MCP server at URL over HTTP on 127.0.0.1, for MCP hosts that connect to a
    /// URL. Hosts sign in through ssoxy's own page, with your browser session for its site.
    Serve(ssoxy_core::serve::ServeArgs),
    /// Print the names (never values) of the cookies the extension would send to TARGET.
    Cookies(CookiesCmd),
    /// Register the native messaging host a browser starts, and add the ssoxy extension to that
    /// browser: from its store once the extension is listed there, else written for you to load
    /// unpacked. Run once per browser, and again after an upgrade.
    #[command(alias = "install-native-host")]
    Install(InstallArgs),
    /// Remove a browser's native messaging host registration and the entry that adds the extension
    /// from its store, and the extension's unpacked files once no browser is registered.
    #[command(alias = "uninstall-native-host")]
    Uninstall(HostArgs),
    /// Answer to another name, such as `teamcity`, and run that command through ssoxy when started
    /// under it. See `shim add --help`.
    #[command(subcommand)]
    Shim(ssoxy_core::shim::Cmd),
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
    let args = ssoxy_core::settings::argv(env!("CARGO_BIN_NAME"), Cli::command);
    ssoxy_core::run::exit(dispatch(Cli::parse_from(args)))
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Cookies(cmd) => {
            ssoxy_extension::load_for(&cmd.target)?.print_names();
            Ok(0)
        }
        Command::Run(run) => runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(
            run,
            Arc::new(ExtensionSource),
        )),
        Command::Mcp(mcp) => dispatch(Cli {
            command: Command::Run(mcp.into_run()?),
        }),
        Command::Serve(args) => {
            runtime()?.block_on(ssoxy_core::serve::serve(args, Arc::new(ExtensionSource)))
        }
        Command::Install(args) => install(args),
        Command::Uninstall(args) => uninstall(args),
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
