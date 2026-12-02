//! `ssoxy-devtools`: the DevTools-protocol method binary. Parse its CLI, build the DevTools cookie
//! source, and hand off to core.
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use ssoxy_core::bridge::McpArgs;
use ssoxy_core::config::{BrowserKind, ProbeArgs, RunArgs};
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
    /// Print the names (never values) of the cookies the browser would send to TARGET.
    Cookies(CookiesCmd),
    /// Open ssoxy's own profile of a browser at URL, for `--devtools dedicated`. Log in, then
    /// close the window.
    Login(LoginCmd),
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
    ssoxy_core::run::exit(dispatch(Cli::parse()))
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Cookies(cmd) => {
            let found =
                ssoxy_devtools::load_for(&cmd.target, cmd.devtools.browser, cmd.devtools.devtools)?;
            eprintln!("ssoxy: from {}", found.profile);
            for name in found.cookies.iter().map(|c| &c.name) {
                println!("{name}");
            }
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
        Command::Login(cmd) => ssoxy_devtools::login(cmd.browser, &cmd.url),
        Command::Probe(args) => runtime()?.block_on(ssoxy_core::probe::run(args)),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")
}
