//! `ssoxy-ui`: the screen method binary (experimental). Parse its CLI, build the screen Upstream,
//! and hand off to core. The screen method drives the browser's address bar and reads the body back
//! (off the clipboard on Windows and macOS, over AT-SPI on Linux); it is a prototype for Windows,
//! macOS and Linux (Wayland) that steals keyboard focus while it runs.
use anyhow::Result;
use clap::{Args, CommandFactory, Parser, Subcommand};
use ssoxy_core::config::{BrowserKind, ProbeArgs, RunArgs};
use ssoxy_core::run::runtime;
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
    /// address bar. Experimental and GET only; Windows, macOS and Linux (Wayland); see
    /// docs/adr/0006-screen-automation.md.
    Run(RunCmd),
    /// Answer to another name, such as `teamcity`, and run that command through ssoxy when started
    /// under it. See `shim add --help`.
    #[command(subcommand)]
    Shim(ssoxy_core::shim::Cmd),
    /// Test/diagnostic client: make one request to a proxy URL and print what it saw. Hidden.
    #[command(hide = true)]
    Probe(ProbeArgs),
}

/// How ssoxy drives the browser for the screen method.
#[derive(Args, Debug)]
struct ScreenCli {
    /// Browser to use. With --launch, which browser to start. With --attach it names the browser in
    /// messages: on Windows attach types into whatever window is focused, which may not be this
    /// browser; on macOS it types only while this browser is the frontmost app and, except for
    /// Vivaldi, Cmd+L has focused its address bar; on Linux it types only while this browser's
    /// window is the active one, checked over AT-SPI before every burst of keys.
    #[arg(long, value_enum)]
    browser: BrowserKind,
    /// Seconds to wait for the page to load and its body to be read back.
    #[arg(long, default_value_t = 20)]
    timeout: u64,
    /// Drive your focused browser window: type Ctrl+L (Cmd+L on macOS), the URL and Enter into it.
    /// A tab that shows a view-source page leaves it first. Opt-in and risky (read the warning it
    /// prints). Mutually exclusive with --launch.
    #[arg(long)]
    attach: bool,
    /// Open a browser window on the URL instead of typing into a focused one. Pass --user-data-dir
    /// for a throwaway profile; without it this uses your normal profile. Mutually exclusive with
    /// --attach.
    #[arg(long)]
    launch: bool,
    /// With --launch: the (throwaway) profile directory to use.
    #[arg(long)]
    user_data_dir: Option<PathBuf>,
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
    let args = ssoxy_core::settings::argv(env!("CARGO_BIN_NAME"), Cli::command);
    ssoxy_core::run::exit(dispatch(Cli::parse_from(args)))
}

/// Returns the process exit code.
fn dispatch(cli: Cli) -> Result<u8> {
    match cli.command {
        Command::Run(cmd) => {
            // Before the checks below, so their failure is shown too.
            ssoxy_core::notify::init(cmd.run.notify);
            let s = cmd.screen;
            // Attach mode is not the default: it injects keystrokes into the focused window, which
            // in an MCP setup is usually a terminal or chat app, where the URL would run as a
            // command or be sent as a message. Require an explicit choice and warn loudly.
            if s.attach == s.launch {
                anyhow::bail!(
                    "choose exactly one of --attach (drive your focused browser window) or \
                     --launch (open a window on the URL)"
                );
            }
            if s.attach {
                ssoxy_core::eprintln!(
                    "ssoxy-ui: WARNING: --attach types Ctrl+L (Cmd+L on macOS), the URL and Enter \
                     into whatever window is focused. If that is your terminal or chat app, the URL \
                     runs as a command or is sent as a message (macOS refuses unless the --browser \
                     browser is the frontmost app, Linux unless its window is the active one). \
                     Focus the target browser window and keep it focused while ssoxy runs."
                );
            }
            let opts = ScreenOptions {
                browser: s.browser,
                timeout: s.timeout,
                launch: s.launch,
                user_data_dir: s.user_data_dir,
            };
            let upstream = ScreenUpstream::new(&cmd.run.target, opts, cmd.run.state_dir.clone());
            runtime()?.block_on(ssoxy_core::run::run(cmd.run, upstream))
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
