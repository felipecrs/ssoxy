//! `ssoxy-cookies`: the cookie-database method binary. Parse its CLI, build the rookie cookie
//! source, and hand off to core. The friendly default among ssoxy's per-method binaries.
use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use ssoxy_cookies::{RookieSource, SourceArgs};
use ssoxy_core::bridge::McpArgs;
use ssoxy_core::config::{Browser, ProbeArgs, RunArgs};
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
    /// Run a command with a loopback proxy that attaches your browser session for TARGET.
    Run(RunCmd),
    /// Serve the remote MCP server at URL on stdio, for any MCP host, with your browser session for
    /// its site attached to every request.
    Mcp(McpCmd),
    /// Serve the remote MCP server at URL over HTTP on 127.0.0.1, for MCP hosts that connect to a
    /// URL. Hosts sign in through ssoxy's own page, with your browser session for its site.
    Serve(ServeCmd),
    /// Print the names (never values) of the cookies the browser would send to TARGET.
    Cookies(SourceArgs),
    /// Answer to another name, such as `teamcity`, and run that command through ssoxy when started
    /// under it. See `shim add --help`.
    #[command(subcommand)]
    Shim(ssoxy_core::shim::Cmd),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

/// The cookie-database method's own flags, for `run`, `mcp` and `serve`.
#[derive(Args, Debug)]
struct Store {
    /// Browser to read cookies from. ssoxy reads only this browser.
    #[arg(long, value_enum)]
    browser: Browser,
    /// Profile to read, by directory name ("Default", "Profile 2"), profile name or full path.
    /// Without it, ssoxy reads every profile and needs exactly one with cookies for the target,
    /// except when Firefox's profiles.ini names the profile of exactly one installation (a removed
    /// one counts): then it reads that profile.
    #[arg(long)]
    profile: Option<String>,
}

/// `serve` plus the cookie-database method's own flags.
#[derive(Args, Debug)]
struct ServeCmd {
    #[command(flatten)]
    serve: ssoxy_core::serve::ServeArgs,
    #[command(flatten)]
    store: Store,
}

/// `run` plus the cookie-database method's own flags.
#[derive(Args, Debug)]
struct RunCmd {
    #[command(flatten)]
    run: RunArgs,
    #[command(flatten)]
    store: Store,
}

/// `mcp` plus the cookie-database method's own flags.
#[derive(Args, Debug)]
struct McpCmd {
    #[command(flatten)]
    mcp: McpArgs,
    #[command(flatten)]
    store: Store,
}

fn main() -> std::process::ExitCode {
    ssoxy_core::bridge::serve_if_child();
    let args = ssoxy_core::settings::argv(env!("CARGO_BIN_NAME"), Cli::command);
    ssoxy_core::run::exit(dispatch(Cli::parse_from(args)))
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Cookies(src) => {
            ssoxy_cookies::load_for(&src.target, &src)?.print_names();
            Ok(0)
        }
        Command::Run(cmd) => {
            let src = SourceArgs {
                target: cmd.run.target.clone(),
                browser: cmd.store.browser,
                profile: cmd.store.profile,
            };
            let source = Arc::new(RookieSource::new(src));
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(cmd.run, source))
        }
        Command::Mcp(cmd) => dispatch(Cli {
            command: Command::Run(RunCmd {
                run: cmd.mcp.into_run()?,
                store: cmd.store,
            }),
        }),
        Command::Serve(cmd) => {
            let source = Arc::new(RookieSource::new(SourceArgs {
                target: cmd.serve.url.clone(),
                browser: cmd.store.browser,
                profile: cmd.store.profile,
            }));
            runtime()?.block_on(ssoxy_core::serve::serve(cmd.serve, source))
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

    /// `ssoxy-cookies run https://a.test --browser chrome --env T={token} <rest>`
    fn run_with(rest: &[&str]) -> Result<Cli, clap::Error> {
        let head = [
            "ssoxy-cookies",
            "run",
            "https://a.test",
            "--browser",
            "chrome",
            "--env",
            "T={token}",
        ];
        Cli::try_parse_from(head.iter().chain(rest))
    }

    #[test]
    fn requires_browser() {
        assert!(run_with(&["--", "x"]).is_ok());
        let no_browser = [
            "ssoxy-cookies",
            "run",
            "https://a.test",
            "--env",
            "T={token}",
            "--",
            "x",
        ];
        assert!(Cli::try_parse_from(no_browser).is_err());
        assert!(Cli::try_parse_from(["ssoxy-cookies", "cookies", "https://a.test"]).is_err());
    }

    #[test]
    fn keeps_nested_double_dash_for_the_child() {
        // `mise x pkg -- cmd` must reach the child untouched (the README example relies on it).
        let cli = Cli::try_parse_from([
            "ssoxy-cookies",
            "run",
            "https://app.example.org",
            "--browser",
            "brave",
            "--env",
            "TOKEN={token}",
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
        let Command::Run(cmd) = cli.command else {
            panic!("not run")
        };
        assert_eq!(
            cmd.run.env,
            [
                ("TOKEN".into(), "{token}".into()),
                ("URL".into(), "https://app.example.org".into())
            ]
        );
        assert_eq!(
            cmd.run.command,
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
