//! `ssoxy-cookies`: the cookie-database method binary. Parse the shared CLI, build the rookie
//! cookie source, and hand off to core. The friendly default among ssoxy's per-method binaries.
use anyhow::{Context, Result};
use clap::Parser;
use ssoxy_cookies::RookieSource;
use ssoxy_core::config::{Cli, Command};
use std::sync::Arc;

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    match dispatch(cli) {
        Ok(code) => std::process::ExitCode::from(code),
        Err(e) => {
            eprintln!("ssoxy: {e:#}");
            std::process::ExitCode::from(70)
        }
    }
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
        Command::Run(args) => {
            let source = Arc::new(RookieSource::new(args.source.clone()));
            runtime()?.block_on(ssoxy_core::run::run_with_cookie_source(args, source))
        }
        Command::Probe(args) => runtime()?.block_on(ssoxy_core::probe::run(args)),
    }
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")
}
