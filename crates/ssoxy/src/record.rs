//! What a command writes to the local log when it ends (ADR 0044): one line, named after its first
//! word, with its words, the host it used your session for, how it ended and how long it took. A
//! command that only reads ssoxy's own state (`schema`, `log`, `allow list`, `shim list`,
//! `mcp config`, `web catalog list`) or only answers the agent's host (`hook`) writes none. Nothing it was given besides a host: no query,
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
    /// Whether it is `allow add` or `remove`, which log the hosts `allow` accepted.
    allows: bool,
}

/// How long a command lives before it says it is running: a short one (most shim calls) writes
/// only its ending, as every command did before the dashboard (ADR 0051 amends ADR 0044).
const RUNNING_AFTER: std::time::Duration = std::time::Duration::from_secs(1);

/// How often a command that lives long looks for its line to be gone from the log.
const RUNNING_CHECK: std::time::Duration = std::time::Duration::from_secs(600);

/// Says that a command that keeps running (`run`, `mcp`) has begun, with this process's
/// id, for the dashboard's list of what is in use now (ADR 0051): a `running` line, written once
/// the command has lived [`RUNNING_AFTER`] and again when the log was set aside under it, so that
/// a command that runs for weeks stays on the list. Call it where the command starts its work,
/// after the gates that stop it at once. The thread dies with the process.
///
/// A worker of the relay (ADR 0084) writes none: the relay, which lives as long as the host's
/// session, writes the one `running` line of the process the host started. The worker's waits
/// carry the same `pid` and `at`, so that line is the one the dashboard keeps.
pub fn running() {
    if log::began_as().is_none() || ssoxy_core::reload::is_worker() {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(RUNNING_AFTER);
        let Ok(paths) = Paths::get() else { return };
        let path = log::path(&paths);
        let write = || {
            let written = log::say_now(&path);
            if let Err(e) = &written {
                ssoxy_core::eprintln!("ssoxy: could not write the log: {e:#}");
            }
            written.is_ok()
        };
        let size = || std::fs::metadata(&path).map_or(0, |m| m.len());
        if !write() {
            return;
        }
        let mut last = size();
        loop {
            std::thread::sleep(RUNNING_CHECK);
            // A log that is smaller than it was has been set aside, with the line in `.1`: the
            // next rotation would drop it.
            if size() < last && !write() {
                return;
            }
            last = size();
        }
    });
}

/// The host of the site's URL.
fn host_of(url: &Url) -> Option<String> {
    url.host_str().map(str::to_owned)
}

/// Notes `cli` before it runs, unless it only reads ssoxy's own state. A worker of the relay
/// (ADR 0084) notes the command too, for its waits (ADR 0059), but ends no line: the relay, which
/// the host started, writes that.
pub fn begin(cli: &Cli) -> Option<Note> {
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
        Command::Allow(ssoxy_core::allow::Cmd::Add { .. }) => ("allow add".to_owned(), None),
        Command::Allow(ssoxy_core::allow::Cmd::Remove { .. }) => ("allow remove".to_owned(), None),
        Command::Setup(_) => ("setup".to_owned(), None),
        Command::Uninstall(_) => ("uninstall".to_owned(), None),
        Command::Shim(c) => (
            match c {
                ssoxy_core::shim::Cmd::Add(_) => "shim add",
                ssoxy_core::shim::Cmd::Sync { .. } => "shim sync",
                ssoxy_core::shim::Cmd::Remove { .. } => "shim remove",
                ssoxy_core::shim::Cmd::List { .. } => return None,
            }
            .to_owned(),
            None,
        ),
        // The host's own hook: it runs before every page fetch and must stay quick and silent.
        // The dashboard reads ssoxy's own state; what it changes it writes as `tui` lines itself.
        // A step of the fetch that started it, which has its own line.
        Command::PdfText => return None,
        Command::Schema(_) | Command::Log(_) | Command::Hook(_) | Command::Tui => return None,
    };
    // A worker's lines are the relay's: the same `at`, so that the dashboard takes them for one
    // process, and the relay's end line closes them all.
    let at = ssoxy_core::reload::relay_at().unwrap_or_else(Timestamp::now);
    log::began(at, &command, host.clone());
    if ssoxy_core::reload::is_worker() {
        return None;
    }
    Some(Note {
        at,
        began: Instant::now(),
        allows: command.starts_with("allow "),
        command,
        host,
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
            hosts: if self.allows {
                ssoxy_core::allow::take_accepted()
            } else {
                Vec::new()
            },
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
