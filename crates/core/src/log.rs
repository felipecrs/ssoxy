//! The local log (ADR 0042, ADR 0044): one file in ssoxy's data folder, `log.jsonl`, with one JSON
//! object per line. Every line has an `event` that says what kind it is and an `at` timestamp; the
//! other fields belong to the event. `action` is the audit log of what `ssoxy web` did on a site
//! for you; a command writes a line named after it (`run`, `web`, `allow`, ...), and an MCP tool
//! call a `tool` line. The folder is `SSOXY_HOME`, or ssoxy's folder in the OS's local data
//! folder, as for the shims.
//!
//! The log holds no cookies and no secret of any kind, and no page content: addresses lose their
//! query ([`redact_url`]) before they are written. A line is written whole, with one write, before
//! the work it records goes on, and past [`MAX_BYTES`] the file becomes `log.jsonl.1`, so the
//! newest lines are always kept.
use crate::settings::Paths;
use anyhow::{Context, Result};
pub use jiff::Timestamp;
use serde::Serialize;
use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub mod view;

/// The log's file name in the data folder.
pub const FILE: &str = "log.jsonl";

/// The size past which the log is set aside as `log.jsonl.1`, which replaces the one before it:
/// the log keeps between this and twice this, the newest lines.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Where the log is for `paths`.
pub fn path(paths: &Paths) -> PathBuf {
    paths.data.join(FILE)
}

/// The older half of the log at `path`: what it was before the last rotation.
pub fn older(path: &Path) -> PathBuf {
    sibling(path, ".1")
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The event whose lines are state, not just record: an action's daily limit counts them
/// (ADR 0042), so the off switch leaves them on.
const ALWAYS: &str = "action";

/// Whether the log is on (`log.enabled` in the config file, which [`start`] reads): on until it
/// is told otherwise.
static OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Sets the log on or off for this process. Off, every event is dropped but `action`'s.
pub fn enable(on: bool) {
    OFF.store(!on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether the log is on.
pub fn enabled() -> bool {
    !OFF.load(std::sync::atomic::Ordering::Relaxed)
}

/// Reads `log` from the config file once, as a command starts: turns the log off if it says so,
/// and applies the retention. A config that can't be read leaves the defaults; the command reports
/// it itself.
pub fn start() {
    let config = Paths::get().and_then(|paths| {
        let config = crate::settings::Config::load(&paths.config)?;
        Ok((path(&paths), config))
    });
    let Ok((path, config)) = config else { return };
    enable(config.log_enabled());
    if let Some(days) = config.log_keep_days() {
        prune(&path, days, Timestamp::now());
    }
}

/// Appends one line to the log at `path`: the JSON object `fields` serialize to, with `event`
/// first. `fields` must serialize as an object. Nothing is written while the log is off, but for
/// the lines the daily limit of an action counts.
pub fn append(path: &Path, event: &str, fields: &impl Serialize) -> Result<()> {
    append_if(enabled(), path, event, fields)
}

/// [`append`] with the switch given, so a test needn't flip the one the process has.
fn append_if(on: bool, path: &Path, event: &str, fields: &impl Serialize) -> Result<()> {
    if !on && event != ALWAYS {
        return Ok(());
    }
    append_capped(path, event, fields, MAX_BYTES)
}

fn append_capped(path: &Path, event: &str, fields: &impl Serialize, max: u64) -> Result<()> {
    if !may_write(path) {
        return Ok(());
    }
    // Written by hand so that `event` is first whatever the order of a JSON object's keys is.
    let body = serde_json::to_string(fields)?;
    let Some(rest) = body.strip_prefix('{') else {
        anyhow::bail!("a log line is a JSON object");
    };
    let mut line = format!(r#"{{"event":{}"#, serde_json::to_string(event)?);
    if rest != "}" {
        line.push(',');
    }
    line.push_str(rest);
    line.push('\n');
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    rotate(path, max);
    let mut file = std::fs::OpenOptions::new();
    file.create(true).append(true);
    // What the user did, and where: for the user alone.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    file.open(path)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .with_context(|| format!("writing {}", path.display()))
}

/// Whether this process may create or write the log at `path`. Not as root, on Unix: a root run
/// (`sudo ssoxy setup --system`) is the machine's, not the user's, and a folder or file it made in
/// the user's own data folder would belong to root and lock the user out of it. A data folder that
/// already is root's (a root-only install) is root's to write.
#[cfg(unix)]
fn may_write(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    let dir = path.parent().and_then(|d| std::fs::metadata(d).ok());
    root_may_write(euid, dir.map(|m| m.uid()))
}

#[cfg(not(unix))]
fn may_write(_: &Path) -> bool {
    true
}

/// [`may_write`]'s rule: anyone but root may; root only into a folder that already belongs to it.
#[cfg_attr(not(unix), allow(dead_code))]
fn root_may_write(euid: u32, dir_owner: Option<u32>) -> bool {
    euid != 0 || dir_owner == Some(0)
}

/// Sets the log aside as `log.jsonl.1` when it has passed `max`. It runs before the line is
/// written, which then goes to a fresh file, and a process that opened the old one first writes
/// into `.1`, which is kept: no line is lost. Under a lock, and looking again once it is held, so
/// that two processes don't set aside the same file twice (the second would replace `.1` with the
/// fresh file). When it can't, the log just grows: a failed rotation is never a failed line.
fn rotate(path: &Path, max: u64) {
    let big = || std::fs::metadata(path).is_ok_and(|m| m.len() >= max);
    if !big() {
        return;
    }
    if let Some(_lock) = lock(path)
        && big()
    {
        let _ = std::fs::rename(path, older(path));
    }
}

/// The lock that rotation and pruning hold, so that two processes don't both set the log aside.
fn lock(path: &Path) -> Option<std::fs::File> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(sibling(path, ".lock"))
        .ok()?;
    lock.lock().ok().map(|()| lock)
}

/// Applies a retention of `keep_days`: a line is kept at least that long, and goes within three
/// times that. It costs a `stat` and a read of the first line, once per process, and rewrites
/// nothing: the log is set aside when its first line is older than the retention, and the file set
/// aside is deleted once its last line is. Lines written meanwhile are never touched.
///
/// A line's `at` is when its command began, not when it was written, so a command that ran longer
/// than the retention can put an old line first in a fresh log. The log is therefore never set
/// aside over a file that is still young: that would destroy lines inside the retention (and an
/// action's lines, which its daily limit counts). It waits until the file set aside has aged out.
pub fn prune(path: &Path, keep_days: u32, now: Timestamp) {
    if !may_write(path) {
        return;
    }
    let cutoff = now.as_second() - i64::from(keep_days) * 86_400;
    let first_old = || first_at(path).is_some_and(|at| at.as_second() < cutoff);
    let older_old = || {
        let modified = std::fs::metadata(older(path)).and_then(|m| m.modified());
        modified.is_ok_and(|m| Timestamp::try_from(m).is_ok_and(|m| m.as_second() < cutoff))
    };
    if !first_old() && !older_old() {
        return;
    }
    let Some(_lock) = lock(path) else { return };
    if older_old() {
        let _ = std::fs::remove_file(older(path));
    }
    if first_old() && !older(path).exists() {
        let _ = std::fs::rename(path, older(path));
    }
}

/// The `at` of the first line of the log at `path`.
fn first_at(path: &Path) -> Option<Timestamp> {
    use std::io::{BufRead, BufReader};
    let mut line = String::new();
    BufReader::new(std::fs::File::open(path).ok()?)
        .take(8192)
        .read_line(&mut line)
        .ok()?;
    serde_json::from_str::<Value>(&line)
        .ok()?
        .get("at")?
        .as_str()?
        .parse()
        .ok()
}

/// The `event` of a log line, when it is a JSON object that has one.
pub fn event(line: &str) -> Option<String> {
    let Value::Object(o) = serde_json::from_str(line).ok()? else {
        return None;
    };
    Some(o.get("event")?.as_str()?.to_owned())
}

/// `url` as the log keeps it: the scheme, host and path, with the query and fragment cut (`?…`
/// says there was a query) and no user name or password. A query is where a page puts its tokens
/// and the codes it mails; the path stays, because it says which page it was. What isn't an
/// address becomes nothing.
pub fn redact_url(url: &str) -> String {
    let Ok(mut u) = url::Url::parse(url) else {
        return String::new();
    };
    let query = u.query().is_some_and(|q| !q.is_empty());
    let _ = (u.set_username(""), u.set_password(None));
    u.set_query(None);
    u.set_fragment(None);
    let mut out: String = u.into();
    if query {
        out.push_str("?…");
    }
    out
}

/// `text` with the address in each word that holds one run through [`redact_url`]: a note about
/// what a page said may quote where it was.
pub fn redact_urls(text: &str) -> String {
    text.split_inclusive(char::is_whitespace)
        .map(|word| {
            let Some(colon) = word.find("://") else {
                return word.to_owned();
            };
            // Past the whole character before the scheme, which may be more than one byte.
            let start = word[..colon]
                .char_indices()
                .rfind(|(_, c)| !c.is_ascii_alphabetic())
                .map_or(0, |(i, c)| i + c.len_utf8());
            let after = &word[colon..];
            let end = (after.find(|c: char| c.is_whitespace() || "`\"'<>".contains(c)))
                .map_or(word.len(), |n| colon + n);
            // Punctuation after an address belongs to the sentence.
            let end = word[..end]
                .trim_end_matches(['.', ',', ';', ':', ')', ']'])
                .len();
            let url = match redact_url(&word[start..end]) {
                url if url.is_empty() => "…".to_owned(),
                url => url,
            };
            format!("{}{url}{}", &word[..start], &word[end..])
        })
        .collect()
}

/// `text` cut to `max` characters: a note about what a page said is not a copy of it.
pub fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// How a command or a tool call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// It did all of its job (exit code 0).
    Done,
    /// A site wants you first (a check, a sign-in, or a host you haven't allowed).
    NeedsUser,
    /// You said no, or nobody could be asked.
    Declined,
    /// ssoxy, or a site or the browser it reads through, failed; or the arguments were wrong.
    Failed,
    /// It ended with a code other than 0 and no error of ssoxy's: a command's own code, or a
    /// partial answer's 1.
    Exited,
    /// It has begun and keeps running: the line of [`Running`], which the line of its end follows.
    Running,
    /// It waits for you (to sign in, to allow a site): the line of [`Running`] with a `waiting`
    /// field, which the next line of the same process ends.
    Waiting,
}

impl Outcome {
    /// How a command ended, from its exit code and the code of its failure, if it had one.
    pub fn of(exit: u8, error: Option<&str>) -> Outcome {
        match (error, exit) {
            (Some("needs_user" | "site_not_allowed"), _) => Outcome::NeedsUser,
            (Some("declined"), _) => Outcome::Declined,
            (Some(_), _) => Outcome::Failed,
            (None, 0) => Outcome::Done,
            (None, _) => Outcome::Exited,
        }
    }
}

/// The `command`-shaped event of a command that ended: written once, when it ends, named after
/// its first word (`run`, `mcp`, `web`, `allow`, `setup`, ...). `at` is when it began.
#[derive(Debug, Serialize)]
pub struct Command<'a> {
    pub at: Timestamp,
    /// Its words: `web search`, `allow add`.
    pub command: &'a str,
    /// The site's host it used your session for, when it has one site.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The hosts it added to or took from `allow`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    pub outcome: Outcome,
    /// The [`crate::code::Code`] of the failure, such as `site_not_allowed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'a str>,
    /// The exit code.
    pub exit: u8,
    pub duration_ms: u64,
}

impl Command<'_> {
    /// Writes the line, named after the command's first word.
    pub fn write(&self, path: &Path) -> Result<()> {
        let name = self.command.split(' ').next().unwrap_or(self.command);
        append(path, name, self)
    }
}

/// What a command waits for you to do (ADR 0059).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitFor {
    /// Allow the site, in the extension (ADR 0049) or on ssoxy's card (ADR 0095).
    Allow,
    /// Sign in to the site, so that ssoxy can read the session (ADR 0057).
    SignIn,
}

/// The line a process writes about itself while it runs, so that what is in use right now can be
/// told from what ended: the same words and `at` as the line it writes when it ends, and the
/// process's id. A command that keeps running (`run`, `mcp`) writes it once it has begun
/// (`outcome: "running"`). A command that waits for you (`outcome: "waiting"`, `waiting` says for
/// what) writes it with the host that waits, and a `running` one again when the wait is over. A
/// process that is gone and wrote no end line was killed.
#[derive(Debug, Serialize)]
pub struct Running<'a> {
    pub at: Timestamp,
    pub command: &'a str,
    /// The site's host: the one the command uses your session for, and for a wait the one it waits
    /// on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub outcome: Outcome,
    pub pid: u32,
    /// What it waits for, on a `waiting` line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<WaitFor>,
    /// When the wait began, on a `waiting` line: `at` is when the command did, which may be hours
    /// before (a `mcp` that serves for a day).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
}

impl Running<'_> {
    /// Writes the line, named after the command's first word.
    pub fn write(&self, path: &Path) -> Result<()> {
        let name = self.command.split(' ').next().unwrap_or(self.command);
        append(path, name, self)
    }
}

/// What the command this process runs says of itself.
#[derive(Debug)]
pub struct Began {
    pub at: Timestamp,
    pub command: String,
    pub host: Option<String>,
}

/// A wait for you that is not over.
struct Open {
    id: u64,
    for_: WaitFor,
    host: String,
    since: Timestamp,
}

/// Where a process writes the lines about itself, and the waits that are open.
struct Sink {
    began: Began,
    path: PathBuf,
    open: std::sync::Mutex<Vec<Open>>,
}

/// The binary's: one for the process ([`began`]).
static PROCESS: std::sync::OnceLock<Sink> = std::sync::OnceLock::new();

thread_local! {
    /// The sink a test chose for its thread ([`record_waits_to`]), which comes before the process's.
    static HERE: std::cell::Cell<Option<&'static Sink>> = const { std::cell::Cell::new(None) };
}

fn sink() -> Option<&'static Sink> {
    HERE.get().or_else(|| PROCESS.get())
}

/// Records what the command of this process is, as it begins (the binary does, once). Without it
/// a process writes no line about itself: a test, or a library that uses ssoxy's crates.
pub fn began(at: Timestamp, command: &str, host: Option<String>) {
    let Ok(paths) = Paths::get() else { return };
    let _ = PROCESS.set(Sink {
        began: Began {
            at,
            command: command.to_owned(),
            host,
        },
        path: path(&paths),
        open: Default::default(),
    });
}

/// What [`began`] recorded.
pub fn began_as() -> Option<&'static Began> {
    PROCESS.get().map(|s| &s.began)
}

/// For a test of code that waits for you: this thread writes its waits to `path`, as the command
/// `command`. The thread keeps the setting for as long as it lives, which is the test's.
pub fn record_waits_to(path: PathBuf, command: &str) {
    let sink = Box::leak(Box::new(Sink {
        began: Began {
            at: Timestamp::now(),
            command: command.to_owned(),
            host: None,
        },
        path,
        open: Default::default(),
    }));
    HERE.set(Some(sink));
}

impl Sink {
    /// Writes the line that says what this process is doing now, to `path`: the newest wait still
    /// open, or running. A wait's own lines ignore a failure to write: the log is a record, and not
    /// worth ending a wait for.
    fn say(&self, path: &Path) -> Result<()> {
        let began = &self.began;
        let open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        match open.last() {
            Some(w) => Running {
                at: began.at,
                command: &began.command,
                host: Some(w.host.clone()),
                outcome: Outcome::Waiting,
                pid: crate::reload::reported_pid(),
                waiting: Some(w.for_),
                since: Some(w.since),
            },
            None => Running {
                at: began.at,
                command: &began.command,
                host: began.host.clone(),
                outcome: Outcome::Running,
                pid: crate::reload::reported_pid(),
                waiting: None,
                since: None,
            },
        }
        .write(path)
    }
}

/// A wait for you, held for as long as it lasts ([`wait`]).
#[must_use = "the wait ends when this is dropped"]
pub struct Wait(Option<(u64, &'static Sink)>);

/// Says that this process waits for you to `for_` on `host`, in the log, for the dashboard's strip
/// of what waits for you (ADR 0059): a `waiting` line now, and, when the returned value is dropped,
/// the process's own `running` line, or the line of the wait that is still open (a `mcp` call
/// for each page). Only a host is written: never a page, a query or a cookie.
pub fn wait(for_: WaitFor, host: &str) -> Wait {
    let Some(sink) = sink() else {
        return Wait(None);
    };
    let id = {
        let mut open = sink.open.lock().unwrap_or_else(|e| e.into_inner());
        let id = open.last().map_or(0, |w| w.id + 1);
        open.push(Open {
            id,
            for_,
            host: host.to_owned(),
            since: Timestamp::now(),
        });
        id
    };
    let _ = sink.say(&sink.path);
    Wait(Some((id, sink)))
}

impl Drop for Wait {
    fn drop(&mut self) {
        let Some((id, sink)) = self.0.take() else {
            return;
        };
        sink.open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|w| w.id != id);
        let _ = sink.say(&sink.path);
    }
}

/// Writes the line that says what this process is doing now, for a command that keeps running
/// ([`Running`]): `running`, or the wait it is in. The line has to follow the wait, not undo it: a
/// `running` line written while the process waits for you would end the wait.
pub fn say_now(path: &Path) -> Result<()> {
    match PROCESS.get() {
        Some(sink) => sink.say(path),
        None => Ok(()),
    }
}

/// The `unread` event (ADR 0094): a page `ssoxy web` did not read, since the user hasn't allowed its
/// site in the extension and no read without their session answered. The list of what to allow.
#[derive(Debug, Serialize)]
struct Unread<'a> {
    at: Timestamp,
    command: &'a str,
    host: &'a str,
    /// Why the read without a session didn't answer, in ssoxy's own words.
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<&'a str>,
}

/// Writes an [`Unread`] line. Only a host and ssoxy's own words are written.
pub fn unread(host: &str, why: Option<&str>) {
    let Some(sink) = sink() else {
        return;
    };
    let line = Unread {
        at: Timestamp::now(),
        command: &sink.began.command,
        host,
        why,
    };
    // A record only: not worth failing the call that has its own failure to report.
    let _ = append(&sink.path, "unread", &line);
}

/// The `check` event (ADR 0109): a site's bot check reached the user, who has to answer it.
#[derive(Debug, Serialize)]
struct Check<'a> {
    at: Timestamp,
    command: &'a str,
    host: &'a str,
}

/// Writes a [`Check`] line. Only a host is written.
pub fn check(host: &str) {
    let Some(sink) = sink() else {
        return;
    };
    let line = Check {
        at: Timestamp::now(),
        command: &sink.began.command,
        host,
    };
    let _ = append(&sink.path, "check", &line);
}

/// The `tool` event: one call of an MCP tool of `ssoxy mcp`, written when it ends.
#[derive(Debug, Serialize)]
pub struct Tool<'a> {
    pub at: Timestamp,
    pub tool: &'a str,
    /// The call's MCP task, when it became one: what the host names it by (ADR 0023).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<&'a str>,
    /// The MCP host's name, when it gave one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<&'a str>,
    /// The host of the page it was asked for, when the call names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The catalog id of the site it was asked about, when the call names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<&'a str>,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'a str>,
    /// What loaded the call's pages (`quiet`, `browser`), as the answer's `via.tiers` says: a
    /// word of ssoxy's own, never a page or a query.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<String>,
    pub duration_ms: u64,
}

impl Tool<'_> {
    pub fn write(&self, path: &Path) -> Result<()> {
        append(path, "tool", self)
    }
}

/// The `dropped` event of the MCP server: a task whose result the host has not read, and may never
/// (ADR 0023). `at` is when it happened.
#[derive(Debug, Serialize)]
pub struct Dropped<'a> {
    pub at: Timestamp,
    pub tool: &'a str,
    pub task: &'a str,
    /// As on a `tool` line, which a task that did not end has none of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<&'a str>,
    /// What happened to it, in ssoxy's own words.
    pub why: &'a str,
}

impl Dropped<'_> {
    pub fn write(&self, path: &Path) -> Result<()> {
        append(path, "dropped", self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_a_line_until_the_next_line_of_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        record_waits_to(file.clone(), "mcp");
        let lines = || -> Vec<serde_json::Value> {
            std::fs::read_to_string(&file)
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        };
        let first = wait(WaitFor::Allow, "wiki.example.com");
        // A second call waits too: the newest wait is the one the line says.
        let second = wait(WaitFor::SignIn, "grafana.example.com");
        drop(second);
        // The first is still open: its line is written again, and the process is not `running`.
        let l = lines();
        assert_eq!(l.len(), 3, "{l:?}");
        let last = l.last().unwrap();
        assert_eq!(last["event"], "mcp");
        assert_eq!(last["command"], "mcp");
        assert_eq!(last["host"], "wiki.example.com");
        assert_eq!(last["outcome"], "waiting");
        assert_eq!(last["waiting"], "allow");
        assert_eq!(last["pid"], std::process::id());
        assert_eq!(l[1]["waiting"], "sign_in");
        // The wait has its own start, apart from the command's: the first one began before the
        // second, and both after the command.
        let at =
            |v: &serde_json::Value, k: &str| v[k].as_str().unwrap().parse::<Timestamp>().unwrap();
        assert!(at(last, "since") >= at(last, "at"));
        assert!(at(&l[1], "since") >= at(last, "since"));
        drop(first);
        let l = lines();
        let last = l.last().unwrap();
        assert_eq!(l.len(), 4);
        assert_eq!(last["outcome"], "running");
        assert!(last.get("waiting").is_none(), "{last}");
        assert!(last.get("since").is_none(), "{last}");
        assert!(
            last.get("host").is_none(),
            "the command's own host, which it has none of"
        );
        unread("shop.example.com", Some("a captcha or bot check"));
        let last = lines().pop().unwrap();
        assert_eq!(last["event"], "unread");
        assert_eq!(last["command"], "mcp");
        assert_eq!(last["host"], "shop.example.com");
        assert_eq!(last["why"], "a captcha or bot check");
    }

    #[test]
    fn a_process_that_did_not_begin_as_a_command_writes_no_wait() {
        // No `began` in this test binary: `wait` has nothing to say and nowhere to say it.
        assert!(PROCESS.get().is_none());
        drop(wait(WaitFor::Allow, "a.example.com"));
    }

    #[test]
    fn a_line_names_its_event_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested").join(FILE);
        append(
            &file,
            "action",
            &serde_json::json!({"at": "t", "site": "shop"}),
        )
        .unwrap();
        append(&file, "other", &serde_json::json!({"at": "u"})).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let mut lines = text.lines();
        let first = lines.next().unwrap();
        assert!(first.starts_with(r#"{"event":"action","#), "{first}");
        assert_eq!(event(first).as_deref(), Some("action"));
        assert_eq!(event(lines.next().unwrap()).as_deref(), Some("other"));
        assert_eq!(event("{broken"), None);
        assert!(append(&file, "x", &serde_json::json!([1])).is_err());
        // Readable by the user only, on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn past_the_cap_the_log_is_set_aside_and_no_line_is_lost() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let line = |n: usize| serde_json::json!({"at": "t", "n": n});
        // A line is 29 bytes: a cap of 85 holds three, so the fourth starts a new file.
        for n in 0..4 {
            append_capped(&file, "x", &line(n), 85).unwrap();
        }
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        assert_eq!(read(&file).lines().count(), 1, "{}", read(&file));
        assert_eq!(read(&older(&file)).lines().count(), 3);
        // The next rotation replaces the old half: only the newest lines are kept.
        for n in 4..9 {
            append_capped(&file, "x", &line(n), 85).unwrap();
        }
        let both = format!("{}{}", read(&older(&file)), read(&file));
        let kept: Vec<u64> = both
            .lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["n"]
                    .as_u64()
                    .unwrap()
            })
            .collect();
        assert_eq!(kept.last(), Some(&8), "the line just written is there");
        assert!(
            kept.windows(2).all(|w| w[0] + 1 == w[1]),
            "{kept:?}: no gap"
        );
        assert!(!kept.contains(&0), "{kept:?}: the oldest went");
        // A log that can't be set aside (the old half is a folder) still takes the line.
        let stuck = dir.path().join("stuck").join(FILE);
        std::fs::create_dir_all(older(&stuck)).unwrap();
        std::fs::write(&stuck, "x".repeat(200)).unwrap();
        append_capped(&stuck, "x", &line(1), 85).unwrap();
        assert!(read(&stuck).ends_with("\"n\":1}\n"));
    }

    fn put(path: &Path, at: &str) {
        let line = serde_json::json!({"event": "run", "at": at});
        std::fs::write(path, format!("{line}\n{line}\n")).unwrap();
    }

    fn age(path: &Path, at: &str) {
        let t: Timestamp = at.parse().unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(std::time::SystemTime::try_from(t).unwrap())
            .unwrap();
    }

    #[test]
    fn retention_sets_aside_a_log_whose_first_line_is_old_and_drops_an_old_set_aside_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let now: Timestamp = "2026-12-10T12:00:00Z".parse().unwrap();
        let exists = |p: &Path| p.exists();
        // Nothing is old: nothing happens.
        put(&file, "2026-12-05T00:00:00Z");
        prune(&file, 30, now);
        assert!(exists(&file) && !exists(&older(&file)));
        // The first line is past 30 days: the log is set aside whole, so that no line is rewritten.
        put(&file, "2026-11-01T00:00:00Z");
        prune(&file, 30, now);
        assert!(!exists(&file) && exists(&older(&file)));
        // The set-aside file stays while its last write is within the retention...
        age(&older(&file), "2026-11-20T00:00:00Z");
        prune(&file, 30, now);
        assert!(exists(&older(&file)));
        // ...and goes once that is older than it.
        age(&older(&file), "2026-11-09T00:00:00Z");
        prune(&file, 30, now);
        assert!(!exists(&older(&file)));
        // A first line that can't be read, or has no time, sets nothing aside.
        std::fs::write(&file, "{broken\n").unwrap();
        prune(&file, 1, now);
        assert!(exists(&file) && !exists(&older(&file)));
        // A shorter retention reaches the same file the longer one left.
        put(&file, "2026-12-05T00:00:00Z");
        prune(&file, 3, now);
        assert!(!exists(&file));
    }

    #[test]
    fn off_drops_every_event_but_the_one_a_limit_counts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let line = serde_json::json!({"at": "t"});
        for (on, event) in [
            (false, "run"),
            (false, "tool"),
            (false, "action"),
            (true, "run"),
        ] {
            append_if(on, &file, event, &line).unwrap();
        }
        let text = std::fs::read_to_string(&file).unwrap();
        let events: Vec<String> = text.lines().filter_map(event).collect();
        assert_eq!(events, ["action", "run"]);
    }

    #[test]
    fn retention_never_sets_the_log_aside_over_a_file_that_is_still_young() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let now: Timestamp = "2026-12-10T12:00:00Z".parse().unwrap();
        // The log starts with a line of a command that began 40 days ago and ended just now,
        // while the file set aside holds yesterday's lines.
        put(&file, "2026-10-31T00:00:00Z");
        put(&older(&file), "2026-12-09T00:00:00Z");
        age(&older(&file), "2026-12-09T12:00:00Z");
        let (log, set_aside) = (
            std::fs::read_to_string(&file).unwrap(),
            std::fs::read_to_string(older(&file)).unwrap(),
        );
        prune(&file, 30, now);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), log);
        assert_eq!(std::fs::read_to_string(older(&file)).unwrap(), set_aside);
        // Once the file set aside has aged out, it goes and the log takes its place.
        age(&older(&file), "2026-11-01T00:00:00Z");
        prune(&file, 30, now);
        assert!(!file.exists());
        assert_eq!(std::fs::read_to_string(older(&file)).unwrap(), log);
    }

    #[test]
    fn root_writes_no_log_in_a_folder_that_is_not_its_own() {
        // A user writes anywhere they could; root, in the user's folder or in one that isn't there
        // yet, would leave a folder or file the user can't use.
        assert!(root_may_write(1000, Some(1000)));
        assert!(root_may_write(1000, None));
        assert!(!root_may_write(0, Some(1000)));
        assert!(!root_may_write(0, None));
        // A data folder root already owns is root's to write in.
        assert!(root_may_write(0, Some(0)));
    }

    #[test]
    fn an_address_loses_its_query_fragment_and_password() {
        let r = redact_url;
        assert_eq!(r("https://shop.test/a/b"), "https://shop.test/a/b");
        assert_eq!(
            r("https://shop.test/a?token=s3cret&x=1#frag"),
            "https://shop.test/a?…"
        );
        assert_eq!(
            r("https://user:pw@h.example:8443/p?q"),
            "https://h.example:8443/p?…"
        );
        assert_eq!(r("https://h.example/p?"), "https://h.example/p");
        assert_eq!(r("not an address"), "");
        assert_eq!(r(""), "");
        assert_eq!(
            redact_urls(
                "mark `sign-in` on https://a.example/p?t=SECRET, then <https://b.example/x#y>."
            ),
            "mark `sign-in` on https://a.example/p?…, then <https://b.example/x>."
        );
        assert_eq!(redact_urls("no address here"), "no address here");
        // A character of more than one byte right before the scheme.
        assert_eq!(
            redact_urls("see “https://a.example/x?t=1 now"),
            "see “https://a.example/x?… now"
        );
        assert_eq!(redact_urls("é://"), "é…");
        assert_eq!(clip("abcdef", 3), "abc…");
        assert_eq!(clip("abc", 3), "abc");
        assert_eq!(clip("ééé", 2), "éé…");
    }

    #[test]
    fn an_outcome_comes_from_the_exit_code_and_the_error() {
        assert_eq!(Outcome::of(0, None), Outcome::Done);
        assert_eq!(Outcome::of(3, None), Outcome::Exited);
        assert_eq!(Outcome::of(1, Some("needs_user")), Outcome::NeedsUser);
        assert_eq!(Outcome::of(1, Some("site_not_allowed")), Outcome::NeedsUser);
        assert_eq!(Outcome::of(1, Some("declined")), Outcome::Declined);
        assert_eq!(Outcome::of(70, Some("http_status")), Outcome::Failed);
    }

    #[test]
    fn a_command_line_is_named_after_its_first_word() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let at = "2026-12-10T10:00:00Z".parse().unwrap();
        Command {
            at,
            command: "allow add",
            host: None,
            hosts: vec!["a.example".into()],
            outcome: Outcome::Done,
            error: None,
            exit: 0,
            duration_ms: 12,
        }
        .write(&file)
        .unwrap();
        Tool {
            at,
            tool: "fetch",
            task: None,
            client: Some("claude-code"),
            host: Some("www.example.com".into()),
            site: None,
            outcome: Outcome::NeedsUser,
            error: Some("needs_user"),
            tiers: vec!["quiet".into()],
            duration_ms: 3,
        }
        .write(&file)
        .unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            r#"{"event":"allow","at":"2026-12-10T10:00:00Z","command":"allow add","hosts":["a.example"],"outcome":"done","exit":0,"duration_ms":12}"#
        );
        assert_eq!(
            lines[1],
            r#"{"event":"tool","at":"2026-12-10T10:00:00Z","tool":"fetch","client":"claude-code","host":"www.example.com","outcome":"needs_user","error":"needs_user","tiers":["quiet"],"duration_ms":3}"#
        );
    }

    #[test]
    fn the_log_sits_in_the_data_folder() {
        let paths = Paths {
            config: PathBuf::from("c.jsonc"),
            data: PathBuf::from("data"),
        };
        assert_eq!(path(&paths), PathBuf::from("data").join("log.jsonl"));
    }
}
