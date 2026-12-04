//! `ssoxy-capture`: the visible-capture method binary (experimental). Parse its CLI, build the
//! on-screen cookie source, and hand off to core's cookie-replay proxy.
use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use ssoxy_capture::{CaptureOptions, CaptureSource, capture::check_capture_url};
use ssoxy_core::bridge::McpArgs;
use ssoxy_core::config::{BrowserKind, ProbeArgs, RunArgs};
use ssoxy_core::run::runtime;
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
enum Command {
    /// Run a command with a loopback proxy that replays your browser session for TARGET, copied
    /// once on screen through the browser's DevTools. Experimental, Windows, macOS and Linux
    /// (Wayland); see docs/adr/0007-visible-cookie-capture.md.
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

/// Which browser instance the capture uses: exactly one of the two.
#[derive(Args, Debug)]
#[group(required = true, multiple = false)]
struct Mode {
    /// Use your running browser: open a new window in it for the capture, closed again afterwards.
    #[arg(long)]
    attach: bool,
    /// Start the browser for the capture instead. Pass --user-data-dir for a throwaway profile; your
    /// normal profile only works this way when the browser is not already running.
    #[arg(long)]
    launch: bool,
}

/// How ssoxy drives the browser to copy the session.
#[derive(Args, Debug)]
struct CaptureCli {
    /// Browser to copy the session from.
    #[arg(long, value_enum)]
    browser: BrowserKind,
    #[command(flatten)]
    mode: Mode,
    /// The browser's profile directory. With --launch, a throwaway one to start the browser on;
    /// with --attach, the one the running browser was started with, if it was not the default.
    #[arg(long)]
    user_data_dir: Option<PathBuf>,
    /// The page whose request is copied (default: the target; for `mcp`, the server's origin). Its
    /// cookies are the ones replayed, so pick a page under the path your session cookie is scoped
    /// to. Must be on the target's origin.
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

/// `mcp` plus the capture's own flags.
#[derive(Args, Debug)]
struct McpCmd {
    #[command(flatten)]
    mcp: McpArgs,
    #[command(flatten)]
    capture: CaptureCli,
}

fn main() -> std::process::ExitCode {
    ssoxy_core::bridge::serve_if_child();
    let args = ssoxy_core::settings::argv(env!("CARGO_BIN_NAME"), Cli::command);
    ssoxy_core::run::exit(dispatch(Cli::parse_from(args)))
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Run(cmd) => {
            let RunCmd { run, capture: c } = cmd;
            // Before the check below, so its failure is shown too.
            ssoxy_core::notify::init(run.notify);
            let capture_url = c.capture_url.unwrap_or_else(|| run.target.clone());
            check_capture_url(&run.target, &capture_url)?;
            let source = Arc::new(CaptureSource::new(
                CaptureOptions {
                    browser: c.browser,
                    capture_url,
                    timeout: c.timeout,
                    launch: c.mode.launch,
                    user_data_dir: c.user_data_dir,
                },
                run.state_dir.clone(),
            ));
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(run, source))
        }
        Command::Mcp(cmd) => {
            let mut capture = cmd.capture;
            // The endpoint is no page to open, like for the login page: its site's home page is.
            let origin = Url::parse(&cmd.mcp.url.origin().ascii_serialization())?;
            capture.capture_url.get_or_insert(origin);
            dispatch(Cli {
                command: Command::Run(RunCmd {
                    run: cmd.mcp.into_run()?,
                    capture,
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

    fn parse(extra: &[&str]) -> Result<Cli, clap::Error> {
        let mut args = vec![
            "ssoxy-capture",
            "run",
            "https://app.example.org",
            "--browser",
            "chrome",
        ];
        args.extend_from_slice(extra);
        args.extend_from_slice(&["--env", "T={token}", "--", "tool"]);
        Cli::try_parse_from(args)
    }

    #[test]
    fn exactly_one_mode_and_the_other_flags_alongside() {
        for mode in ["--attach", "--launch"] {
            let cli = parse(&[
                mode,
                "--capture-url",
                "https://app.example.org/a",
                "--timeout",
                "5",
            ]);
            assert!(cli.is_ok(), "{mode}: {:?}", cli.err());
        }
        assert!(parse(&["--attach", "--user-data-dir", "p"]).is_ok());
        assert!(parse(&[]).is_err());
        assert!(parse(&["--attach", "--launch"]).is_err());
    }
}
