//! `run` and `cookies` subcommands: start proxy, spawn child, propagate exit. OWNER: proxy worker.
use crate::config::{Cli, Command};

/// Returns the process exit code.
pub fn main(cli: Cli) -> anyhow::Result<u8> {
    match cli.command {
        Command::Run(_) => anyhow::bail!("run not implemented yet"),
        Command::Cookies(_) => anyhow::bail!("cookies not implemented yet"),
    }
}
