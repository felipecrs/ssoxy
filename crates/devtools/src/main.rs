//! `ssoxy-devtools`: the DevTools-protocol method binary. Parse its CLI, build the DevTools cookie
//! source, and hand off to core.
use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use ssoxy_core::bridge::McpArgs;
use ssoxy_core::config::{BrowserKind, ProbeArgs, RunArgs};
use ssoxy_core::run::runtime;
use ssoxy_devtools::{DevtoolsMode, DevtoolsSource};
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
    /// over the DevTools protocol.
    Run(RunCmd),
    /// Serve the remote MCP server at URL on stdio, for any MCP host, with your browser session for
    /// its site attached to every request.
    Mcp(McpCmd),
    /// Serve the remote MCP server at URL over HTTP on 127.0.0.1, for MCP hosts that connect to a
    /// URL. Hosts sign in through ssoxy's own page, with your browser session for its site.
    Serve(ServeCmd),
    /// Print the names (never values) of the cookies the browser would send to TARGET.
    Cookies(CookiesCmd),
    /// Open ssoxy's own profile of a browser at URL, for `--devtools dedicated`. Log in, then
    /// close the window.
    Login(LoginCmd),
    /// Answer to another name, such as `teamcity`, and run that command through ssoxy when started
    /// under it. See `shim add --help`.
    #[command(subcommand)]
    Shim(ssoxy_core::shim::Cmd),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

/// How ssoxy reaches the browser over the DevTools protocol.
#[derive(Args, Debug)]
struct DevtoolsArgs {
    /// Browser to read cookies from. ssoxy reads only this browser.
    #[arg(long, value_enum)]
    browser: BrowserKind,
    /// Which DevTools endpoint: `running` (your running browser, through its approval dialog) or
    /// `dedicated` (a separate profile ssoxy starts; log in with `ssoxy-devtools login`).
    #[arg(long, value_enum)]
    devtools: DevtoolsMode,
}

/// `run` plus the DevTools method's own flags.
#[derive(Args, Debug)]
struct RunCmd {
    #[command(flatten)]
    run: RunArgs,
    #[command(flatten)]
    devtools: DevtoolsArgs,
}

/// `mcp` plus the DevTools method's own flags.
#[derive(Args, Debug)]
struct McpCmd {
    #[command(flatten)]
    mcp: McpArgs,
    #[command(flatten)]
    devtools: DevtoolsArgs,
}

/// `serve` plus the DevTools method's own flags.
#[derive(Args, Debug)]
struct ServeCmd {
    #[command(flatten)]
    serve: ssoxy_core::serve::ServeArgs,
    #[command(flatten)]
    devtools: DevtoolsArgs,
}

#[derive(Args, Debug)]
struct CookiesCmd {
    /// Target origin, e.g. https://app.example.org
    target: Url,
    #[command(flatten)]
    devtools: DevtoolsArgs,
}

#[derive(Args, Debug)]
struct LoginCmd {
    /// Page to open, usually the site's login page.
    url: Url,
    /// Browser whose ssoxy profile to open.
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
        Command::Cookies(cmd) => {
            ssoxy_devtools::load_for(&cmd.target, cmd.devtools.browser, cmd.devtools.devtools)?
                .print_names();
            Ok(0)
        }
        Command::Run(cmd) => {
            let source = Arc::new(DevtoolsSource::new(
                cmd.devtools.browser,
                cmd.devtools.devtools,
            ));
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(cmd.run, source))
        }
        Command::Mcp(cmd) => dispatch(Cli {
            command: Command::Run(RunCmd {
                run: cmd.mcp.into_run()?,
                devtools: cmd.devtools,
            }),
        }),
        Command::Serve(cmd) => {
            let source = Arc::new(DevtoolsSource::new(
                cmd.devtools.browser,
                cmd.devtools.devtools,
            ));
            runtime()?.block_on(ssoxy_core::serve::serve(cmd.serve, source))
        }
        Command::Login(cmd) => ssoxy_devtools::login(cmd.browser, &cmd.url),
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
