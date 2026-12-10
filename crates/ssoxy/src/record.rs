//! What a command writes to the local log when it ends (ADR 0043): one line, named after its first
//! word, with its words, the host it used your session for, how it ended and how long it took. A
//! command that only reads ssoxy's own state (`schema`, `log`, `allow list`, `shim list`,
//! `mcp config`, `web catalog list`) writes none. Nothing it was given besides a host: no query,
//! no URL path, no argument of a child command, no cookie.
use crate::{Cli, Command, McpCmd, McpSub};
use anyhow::Result;
use ssoxy_core::code::Code;
use ssoxy_core::log::Timestamp;
use ssoxy_core::log::{self, Outcome};
use ssoxy_core::settings::Paths;
use ssoxy_webtools::failure::Failure;
use std::time::Instant;
use url::Url;

/// A command that has begun and will be logged when it ends.
pub struct Note {
    at: Timestamp,
    began: Instant,
    command: String,
    host: Option<String>,
    hosts: Vec<String>,
}

/// The host of the site's URL.
fn host_of(url: &Url) -> Option<String> {
    url.host_str().map(str::to_owned)
}

/// A host as `allow` was given it: its host when it is a URL, else as written (`*.example.com`).
fn written(arg: &str) -> String {
    match Url::parse(arg).ok().as_ref().and_then(Url::host_str) {
        Some(host) => host.to_owned(),
        None => arg.to_owned(),
    }
}

/// Notes `cli` before it runs, unless it only reads ssoxy's own state.
pub fn begin(cli: &Cli) -> Option<Note> {
    let mut hosts = Vec::new();
    let (command, host) = match &cli.command {
        Command::Run(c) => ("run".to_owned(), host_of(&c.run.target)),
        Command::Mcp(McpCmd {
            sub: Some(McpSub::Config(_)),
            ..
        }) => return None,
        Command::Mcp(m) => ("mcp".to_owned(), m.mcp.site().ok().and_then(host_of)),
        Command::Cookies(c) => ("cookies".to_owned(), host_of(&c.site)),
        Command::Request(r) => ("request".to_owned(), host_of(&r.request.url)),
        Command::Web(w) => match w.words() {
            "web catalog list" => return None,
            words => (words.to_owned(), w.host()),
        },
        Command::Allow(ssoxy_core::allow::Cmd::List { .. }) => return None,
        Command::Allow(ssoxy_core::allow::Cmd::Add { hosts: h }) => {
            hosts = h.iter().map(|h| written(h)).collect();
            ("allow add".to_owned(), None)
        }
        Command::Allow(ssoxy_core::allow::Cmd::Remove { hosts: h }) => {
            hosts = h.iter().map(|h| written(h)).collect();
            ("allow remove".to_owned(), None)
        }
        Command::Setup(_) => ("setup".to_owned(), None),
        Command::Uninstall(_) => ("uninstall".to_owned(), None),
        Command::Shim(ssoxy_core::shim::Cmd::List { .. }) => return None,
        Command::Shim(c) => (
            match c {
                ssoxy_core::shim::Cmd::Add(_) => "shim add",
                ssoxy_core::shim::Cmd::Sync { .. } => "shim sync",
                _ => "shim remove",
            }
            .to_owned(),
            None,
        ),
        Command::Schema(_) | Command::Log(_) => return None,
    };
    Some(Note {
        at: Timestamp::now(),
        began: Instant::now(),
        command,
        host,
        hosts,
    })
}

impl Note {
    /// Writes the line for the command's `result`. A log that can't be written is said on stderr
    /// and is no failure of the command.
    pub fn end(self, result: &Result<u8>) {
        let failure = result.as_ref().err().map(Failure::of);
        let error = failure.as_ref().map(|f| f.code);
        let exit = match (result, error) {
            (Ok(code), _) => *code,
            (Err(_), Some(code)) => code.exit_code(),
            (Err(_), None) => Code::Other.exit_code(),
        };
        let error = error.map(Code::as_str);
        let line = log::Command {
            at: self.at,
            command: &self.command,
            host: self.host,
            hosts: self.hosts,
            outcome: Outcome::of(exit, error),
            error,
            exit,
            duration_ms: self.began.elapsed().as_millis() as u64,
        };
        let written = Paths::get().and_then(|paths| line.write(&log::path(&paths)));
        if let Err(e) = written {
            ssoxy_core::eprintln!("ssoxy: could not write the log: {e:#}");
        }
    }
}
