//! `ssoxy-cookies`: the cookie-database method binary. Parse its CLI, build the rookie cookie
//! source, and hand off to core. The friendly default among ssoxy's per-method binaries.
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use ssoxy_cookies::{RookieSource, SourceArgs};
use ssoxy_core::bridge::McpArgs;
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
    /// Run a command with a loopback proxy that attaches your browser session for TARGET.
    Run(RunCmd),
    /// Serve the remote MCP server at URL on stdio, for any MCP host, with your browser session for
    /// its site attached to every request.
    Mcp(McpCmd),
    /// Print the names (never values) of the cookies the browser would send to TARGET.
    Cookies(SourceArgs),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

/// `run` plus the cookie-database method's own flags.
#[derive(Args, Debug)]
struct RunCmd {
    #[command(flatten)]
    run: RunArgs,
    /// Browser to read cookies from. ssoxy reads only this browser.
    #[arg(long, value_enum)]
    browser: BrowserKind,
    /// Profile to read, by directory name ("Default", "Profile 2") or full path. Needed when
    /// more than one profile of the browser has cookies for the target.
    #[arg(long)]
    profile: Option<String>,
}

/// `mcp` plus the cookie-database method's own flags, as `run` takes them.
#[derive(Args, Debug)]
struct McpCmd {
    #[command(flatten)]
    mcp: McpArgs,
    /// Browser to read cookies from. ssoxy reads only this browser.
    #[arg(long, value_enum)]
    browser: BrowserKind,
    /// Profile to read, by directory name ("Default", "Profile 2") or full path. Needed when
    /// more than one profile of the browser has cookies for the server.
    #[arg(long)]
    profile: Option<String>,
}

fn main() -> std::process::ExitCode {
    ssoxy_core::bridge::serve_if_child();
    ssoxy_core::run::exit(dispatch(Cli::parse()))
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Cookies(src) => {
            let found = ssoxy_cookies::load_for(&src.target, &src)?;
            eprintln!("ssoxy: from {}", found.profile);
            for name in found.cookies.iter().map(|c| &c.name) {
                println!("{name}");
            }
            Ok(0)
        }
        Command::Run(cmd) => {
            let src = SourceArgs {
                target: cmd.run.target.clone(),
                browser: cmd.browser,
                profile: cmd.profile,
            };
            let source = Arc::new(RookieSource::new(src));
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(cmd.run, source))
        }
        Command::Mcp(cmd) => dispatch(Cli {
            command: Command::Run(RunCmd {
                run: cmd.mcp.into_run()?,
                browser: cmd.browser,
                profile: cmd.profile,
            }),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// `ssoxy-cookies run https://a.test --browser chrome --token-env T <rest>`
    fn run_with(rest: &[&str]) -> Result<Cli, clap::Error> {
        let head = [
            "ssoxy-cookies",
            "run",
            "https://a.test",
            "--browser",
            "chrome",
            "--token-env",
            "T",
        ];
        Cli::try_parse_from(head.iter().chain(rest))
    }

    #[test]
    fn requires_browser_and_token_env() {
        assert!(run_with(&["--", "x"]).is_ok());
        let no_browser = [
            "ssoxy-cookies",
            "run",
            "https://a.test",
            "--token-env",
            "T",
            "--",
            "x",
        ];
        assert!(Cli::try_parse_from(no_browser).is_err());
        let no_token = [
            "ssoxy-cookies",
            "run",
            "https://a.test",
            "--browser",
            "chrome",
            "--",
            "x",
        ];
        assert!(Cli::try_parse_from(no_token).is_err());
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
            "--token-env",
            "TOKEN",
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
            [("URL".into(), "https://app.example.org".into())]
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
