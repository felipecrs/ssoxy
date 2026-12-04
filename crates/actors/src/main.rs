//! `ssoxy-actors`: runs open-source Apify actors in a local container, with your browser session
//! for one site, and serves them as MCP tools. See docs/adr/0018-open-source-actors.md.
mod actor;
mod mcp;
mod sandbox;
mod schema;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use sandbox::{Sandbox, Session};
use std::process::ExitCode;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Run ACTOR on an input and print its dataset's items as a JSON array.
    Run {
        /// A catalog name (`ssoxy-actors list`) or the Git URL of an open-source actor:
        /// https://github.com/user/repo[#ref][:dir]. A ref is resolved to its commit, which is
        /// what runs.
        actor: String,
        /// The input: JSON, or @FILE. The actor's input schema fills in its defaults.
        #[arg(long, default_value = "{}")]
        input: String,
        #[command(flatten)]
        session: SessionArgs,
    },
    /// Serve ACTORs as MCP tools on stdio, each with the input schema the actor declares.
    Mcp {
        #[arg(required = true)]
        actors: Vec<String>,
        #[command(flatten)]
        session: SessionArgs,
    },
    /// List the catalog: the store's actors whose source is open, pinned to a commit.
    List,
}

#[derive(Args, Debug)]
struct SessionArgs {
    /// Give the actor your browser session for SITE, a URL or a site from ssoxy's config file:
    /// runs this command again under `ssoxy-<METHOD> run SITE`, which proxies the actor's
    /// requests to SITE with the session. Without it, the actor runs with none.
    #[arg(long)]
    site: Option<String>,
    /// The ssoxy method that reads the session.
    #[arg(long, default_value = "cookies", requires = "site")]
    method: String,
    /// More arguments for `ssoxy-<METHOD> run`, such as `--browser brave`.
    #[arg(last = true)]
    method_args: Vec<String>,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("ssoxy-actors: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    let session = match &cli.command {
        Cmd::Run { session, .. } | Cmd::Mcp { session, .. } => Some(session),
        Cmd::List => None,
    };
    if let Some(SessionArgs {
        site: Some(site),
        method,
        method_args,
    }) = session
        && std::env::var_os("SSOXY_PROXY").is_none()
    {
        return under_ssoxy(site, method, method_args);
    }
    match cli.command {
        Cmd::List => {
            for k in actor::CATALOG {
                println!(
                    "{}  {}  {}@{}\n    {}",
                    k.name,
                    k.license,
                    k.repo,
                    &k.commit[..12],
                    k.about
                );
            }
        }
        Cmd::Run { actor, input, .. } => {
            let input = match input.strip_prefix('@') {
                Some(file) => {
                    std::fs::read_to_string(file).with_context(|| format!("reading {file}"))?
                }
                None => input,
            };
            let input = serde_json::from_str(&input).context("the input is not JSON")?;
            let actor = actor::fetch(&actor)?;
            let input = schema::prepare(&actor.input_schema()?, input)?;
            let items = Sandbox::new(Session::from_env()?).run(&actor, input)?;
            println!("{}", serde_json::to_string_pretty(&items)?);
        }
        Cmd::Mcp { actors, .. } => {
            let actors = actors
                .iter()
                .map(|a| actor::fetch(a))
                .collect::<Result<Vec<_>>>()?;
            let sandbox = Sandbox::new(Session::from_env()?);
            tokio::runtime::Runtime::new()?.block_on(mcp::serve(actors, sandbox))?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Runs this same command line under `ssoxy-<method> run <site>`, which hands the session over as
/// `SSOXY_PROXY` and `SSOXY_CA`.
fn under_ssoxy(site: &str, method: &str, method_args: &[String]) -> Result<ExitCode> {
    let me = std::env::current_exe()?;
    let name = format!("ssoxy-{method}{}", std::env::consts::EXE_SUFFIX);
    let sibling = me.with_file_name(&name);
    let program = if sibling.is_file() {
        sibling
    } else {
        name.into()
    };
    let status = std::process::Command::new(&program)
        .arg("run")
        .arg(site)
        .args(method_args)
        .args([
            "--env",
            "SSOXY_PROXY={proxy}",
            "--env",
            "SSOXY_CA={ca}",
            "--",
        ])
        .arg(&me)
        .args(std::env::args_os().skip(1))
        .status()
        .with_context(|| format!("running {}", program.display()))?;
    Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_is_consistent() {
        Cli::command().debug_assert();
    }
}
