//! A stdio MCP server that takes up what changed under it, with no restart by its host (ADR 0084).
//!
//! An MCP host starts `ssoxy mcp` once and keeps it for days. It reads
//! the config file when it starts, and runs the program file it started from. [`supervise`] makes
//! the process the host started a thin relay and runs the real server, the *worker*, as its child
//! with the same arguments. The relay holds the host's stdin and stdout and never gives them up,
//! so a swap cannot lose or repeat a message. When the config file or the program on disk
//! changes, it starts a second worker beside the first, lets it answer the host's `initialize`
//! again (replayed), and only when that worked and the first has nothing in flight asks the first
//! to step down ([`HANDOVER`]) and routes the host to the second. A file that does not parse, or a
//! worker that does not start, leaves the first one running and says so.
use crate::settings::{Config, Paths};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::time::Instant;

/// Set in a worker's environment, so that it does not supervise in turn: `first` for the one the
/// relay started with (it leaves out what the relay already said about the config's unknown
/// keys), `1` for a later one.
pub const WORKER_ENV: &str = "SSOXY_WORKER";
/// The relay's process id, in a worker's environment: the log names the worker's lines under it
/// (ADR 0059), so the dashboard lists one process for the server the host started, not two.
pub const RELAY_ENV: &str = "SSOXY_RELAY_PID";
/// When the relay's command began (its `at` in the log), in a worker's environment. The worker's
/// lines carry it, so that they are one process with the relay's for the dashboard: it takes lines
/// with the same pid and `at` for one entry, and a line whose `at` is long after the process
/// started for another process's.
pub const RELAY_AT_ENV: &str = "SSOXY_RELAY_AT";
/// `0`, `false`, `no` or `off` turns the relay off for one host's entry, as `"reload": false` does
/// for the file.
pub const OFF_ENV: &str = "SSOXY_RELOAD";
/// The request the relay sends a worker to ask whether it can be replaced now. The answer's
/// `handover` ([`answer`]) says whether it has nothing the new one would lose: a plan waiting for
/// the user's answer, a task, a call in flight. After a `true` the relay closes the worker's stdin
/// and the worker ends as it does when its host is done.
pub const HANDOVER: &str = "ssoxy/handover";
/// The ids the relay gives its own requests, and those it shows the host for a worker's: no
/// host's and no worker's, which are numbers or their own strings.
const PRIVATE: &str = "ssoxy:";
const ASK_ID: &str = "ssoxy:handover";
const PING_ID: &str = "ssoxy:ping";

/// How often the relay looks at the files: calm, and a change is taken up a few seconds later.
const POLL: Duration = Duration::from_secs(2);
/// How long a new worker may take to answer the replayed `initialize`.
const START: Duration = Duration::from_secs(30);
/// How long a worker may take to answer [`HANDOVER`].
const ASKING: Duration = Duration::from_secs(5);
/// How long a new worker waits ready for the running one to be free before the relay says what it
/// waits for, once.
const WAITING: Duration = Duration::from_secs(30);
/// How long a worker that agreed may take to end once its stdin is closed, before it is killed.
const LEAVING: Duration = Duration::from_secs(10);
/// How long a worker that was told to stop gets to end, before it is killed. As `run`'s: it must
/// end before the host's SIGKILL reaches the relay.
const STOP_GRACE: Duration = Duration::from_millis(900);
/// A new worker that does not start is tried this many times in all, then not again until the files
/// change: a program that was just written may be held by a scanner for a moment. The wait before
/// the second try is [`RETRY`], and it doubles for each one after.
const TRIES: u8 = 3;
const RETRY: Duration = Duration::from_secs(10);

/// What a worker's answer to [`HANDOVER`] holds: `handover`, whether it has nothing to lose, and
/// when it has, `busy`: what, in words that follow "has" (the relay says it when a swap waits long).
pub fn answer(busy: Option<&str>) -> Value {
    match busy {
        None => json!({ "handover": true }),
        Some(what) => json!({ "handover": false, "busy": what }),
    }
}

/// When the relay's command began, for a worker ([`RELAY_AT_ENV`]).
pub fn relay_at() -> Option<crate::log::Timestamp> {
    if !is_worker() {
        return None;
    }
    std::env::var(RELAY_AT_ENV).ok()?.parse().ok()
}

/// The process id the log names for this one: the relay's, for a worker ([`RELAY_ENV`]).
pub fn reported_pid() -> u32 {
    let relay = std::env::var(RELAY_ENV).ok();
    relay
        .filter(|_| is_worker())
        .and_then(|pid| pid.parse().ok())
        .unwrap_or_else(std::process::id)
}

/// Whether this process is a worker of a relay.
pub fn is_worker() -> bool {
    std::env::var_os(WORKER_ENV).is_some()
}

/// Whether this worker is the first of its relay, whose start the relay reported on.
pub fn said_warnings() -> bool {
    std::env::var(WORKER_ENV).is_ok_and(|v| v == "first")
}

/// Whether this process should be the relay: it is not a worker, nothing turned it off, and its
/// stdin is a pipe a host holds, not a terminal a person types into. The file is read for its
/// `reload`, and one that cannot be read leaves it on: the worker says what is wrong with it.
pub fn wanted() -> bool {
    let off = std::env::var(OFF_ENV)
        .is_ok_and(|v| ["0", "false", "no", "off"].contains(&v.to_ascii_lowercase().as_str()));
    !is_worker()
        && !off
        && !std::io::stdin().is_terminal()
        && Paths::get()
            .and_then(|p| Config::load(&p.config))
            .map_or(true, |c| c.reload_on())
}

/// What a look at the files found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Print {
    /// The config file as a server reads it at its start, and the user's catalog folder.
    pub config: u64,
    /// The program file a restart would run.
    pub exe: u64,
}

impl Print {
    /// What changed from `old`, for a message.
    fn what(self, old: Print) -> &'static str {
        match (self.config != old.config, self.exe != old.exe) {
            (true, true) => "config and ssoxy",
            (false, true) => "ssoxy",
            _ => "config",
        }
    }
}

/// One look at what a server reads when it starts.
#[derive(Clone, Debug, Default)]
pub struct Look {
    pub print: Print,
    /// Why the config file cannot be read: a server started with it would fail.
    pub broken: Option<String>,
    /// The file says `"reload": false`: no swap.
    pub off: bool,
}

/// What the relay looks at to tell that its worker should be replaced.
pub trait Watch {
    fn look(&self) -> Look;
}

/// The real files: the config file, the user's catalog folder beside it when the server reads
/// one, and the program.
pub struct Files {
    pub config: Option<PathBuf>,
    pub catalog: bool,
    /// The program this process runs, as it started.
    pub exe: PathBuf,
}

impl Files {
    /// For the server the relay stands for: `catalog` when it loads the user's own site files.
    pub fn new(catalog: bool) -> Result<Self> {
        Ok(Files {
            config: Paths::get().ok().map(|p| p.config),
            catalog,
            exe: std::env::current_exe().context("finding ssoxy's own path")?,
        })
    }
}

fn hash(v: &impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

impl Watch for Files {
    fn look(&self) -> Look {
        let mut look = Look::default();
        let mut config = 0;
        if let Some(path) = &self.config {
            match Config::load(path) {
                Ok(c) => {
                    // What a call reads each time (`web.settings`) is no reason to swap, and nor
                    // are the file's comments and layout.
                    let mut raw = c.raw().unwrap_or(Value::Null);
                    if let Some(file) = raw.as_object_mut() {
                        if let Some(web) = file.get_mut("web").and_then(Value::as_object_mut) {
                            web.remove("settings");
                        }
                        if file
                            .get("web")
                            .and_then(Value::as_object)
                            .is_some_and(|w| w.is_empty())
                        {
                            file.remove("web");
                        }
                    }
                    config = hash(&raw.to_string());
                    look.off = !c.reload_on();
                }
                Err(e) => {
                    config = hash(&std::fs::read(path).unwrap_or_default());
                    look.broken = Some(Config::unreadable(path, &e));
                }
            }
            if self.catalog {
                config = hash(&(config, catalog(&path.with_file_name("catalog"))));
            }
        }
        look.print = Print {
            config,
            exe: exe(&self.exe),
        };
        look
    }
}

/// The site files of a folder: each one's name, size and time.
fn catalog(dir: &Path) -> Vec<(std::ffi::OsString, u64, Option<std::time::SystemTime>)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonc"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((e.file_name(), meta.len(), meta.modified().ok()))
        })
        .collect();
    files.sort();
    files
}

/// The file a restart would run, by where it really is, its size and its time: an install in
/// place changes the last two, a new version under mise or Homebrew the first.
fn exe(running: &Path) -> u64 {
    let file = crate::shim::selected_exe(running);
    let meta = std::fs::metadata(&file).ok();
    hash(&(
        file.canonicalize().ok(),
        meta.map(|m| (m.len(), m.modified().ok())),
    ))
}

/// What a worker wrote on stdout, a line at a time, and last its exit code.
pub enum Event {
    Line(String),
    Exit(u8),
}

pub type Events = mpsc::UnboundedReceiver<Event>;

/// A running server, as the relay holds it.
pub struct Worker {
    /// Lines for its stdin. Dropping the sender closes the worker's stdin.
    pub stdin: Option<mpsc::UnboundedSender<String>>,
    /// Ends it.
    pub kill: Box<dyn FnMut() + Send>,
    pub pid: Option<u32>,
}

impl Worker {
    fn send(&self, line: String) {
        if let Some(stdin) = &self.stdin {
            let _ = stdin.send(line);
        }
    }
}

/// Starts workers.
pub trait Launch {
    /// A new worker. `first` is the one the relay starts with, which runs the program the relay
    /// runs; a later one runs the file a restart would.
    fn launch(&self, first: bool) -> std::io::Result<(Worker, Events)>;
}

/// Workers that are child processes: this program again, with the arguments the host gave.
pub struct Process {
    pub exe: PathBuf,
    pub args: Vec<std::ffi::OsString>,
}

impl Launch for Process {
    fn launch(&self, first: bool) -> std::io::Result<(Worker, Events)> {
        use std::process::Stdio;
        let exe = match first {
            true => self.exe.clone(),
            false => crate::shim::selected_exe(&self.exe),
        };
        let mut cmd = tokio::process::Command::new(exe);
        cmd.args(&self.args)
            .env(WORKER_ENV, if first { "first" } else { "1" })
            .env(RELAY_ENV, std::process::id().to_string())
            .envs(crate::log::began_as().map(|b| (RELAY_AT_ENV, b.at.to_string())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        {
            // The kernel ends the worker when this process does, as `run` does for its command.
            let parent = std::process::id() as libc::pid_t;
            // SAFETY: prctl(2) and getppid(2) are async-signal-safe and nothing here allocates.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent {
                        return Err(std::io::ErrorKind::Other.into());
                    }
                    Ok(())
                });
            }
        }
        let mut child = cmd.spawn()?;
        #[cfg(windows)]
        let job = crate::run::kill_on_exit(&child);
        let pid = child.id();
        let mut stdin = child.stdin.take().expect("piped");
        let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
        let (to_stdin, mut from_relay) = mpsc::unbounded_channel::<String>();
        let (tx, events) = mpsc::unbounded_channel();
        let (kill_tx, mut kill_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            while let Some(line) = from_relay.recv().await {
                let line = format!("{line}\n");
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            let mut killed = false;
            loop {
                tokio::select! {
                    line = lines.next_line() => match line {
                        Ok(Some(line)) => { let _ = tx.send(Event::Line(line)); }
                        _ => break,
                    },
                    _ = &mut kill_rx, if !killed => {
                        killed = true;
                        let _ = child.start_kill();
                    }
                    // A process the worker started may hold its stdout, so the end of the pipe may
                    // never come. What the worker wrote is in it already.
                    _ = child.wait() => {
                        let rest = async {
                            while let Ok(Some(line)) = lines.next_line().await {
                                let _ = tx.send(Event::Line(line));
                            }
                        };
                        let _ = tokio::time::timeout(Duration::from_secs(1), rest).await;
                        break;
                    }
                }
            }
            let code = match child.wait().await {
                Ok(status) => crate::run::exit_code(status),
                Err(_) => 1,
            };
            #[cfg(windows)]
            job.release();
            let _ = tx.send(Event::Exit(code));
        });
        let mut kill_tx = Some(kill_tx);
        let worker = Worker {
            stdin: Some(to_stdin),
            kill: Box::new(move || {
                if let Some(kill) = kill_tx.take() {
                    let _ = kill.send(());
                }
            }),
            pid,
        };
        Ok((worker, events))
    }
}

/// The parts of a JSON-RPC message the relay reads. It passes messages on as they came, but for
/// the id of a worker's request to the host.
#[derive(Deserialize)]
struct Head {
    id: Option<Value>,
    method: Option<String>,
}

fn head(line: &str) -> Option<Head> {
    serde_json::from_str(line).ok()
}

/// The id a `notifications/cancelled` takes back: nobody answers that request.
fn cancelled(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line).ok()?;
    v.pointer("/params/requestId").map(Value::to_string)
}

/// `line` with the id at `pointer` replaced.
fn renamed(line: &str, pointer: &str, id: Value) -> String {
    let mut v: Value = serde_json::from_str(line).unwrap_or_default();
    match v.pointer_mut(pointer) {
        Some(old) => *old = id,
        None => return line.to_owned(),
    }
    v.to_string()
}

/// A request that stays open for the life of a stream: the relay does not wait for it, and sends
/// it again to the next worker.
fn is_long(method: &str) -> bool {
    method == "subscriptions/listen"
}

/// What the host said to begin the session, which the next worker is told again.
#[derive(Default)]
struct Handshake {
    init: Option<(String, Value)>,
    initialized: Option<String>,
    /// The running worker said it tells the host when its tools change.
    listed: bool,
}

/// Whether an answer to `initialize` says the server tells the host when its tools change.
fn announces_tools(line: &str) -> bool {
    let answer = serde_json::from_str::<Value>(line).ok();
    answer
        .is_some_and(|v| v.pointer("/result/capabilities/tools/listChanged") == Some(&json!(true)))
}

impl Handshake {
    /// Whether no session is half begun, so a second worker can be told it whole.
    fn settled(&self) -> bool {
        self.init.is_none() || self.initialized.is_some()
    }
}

/// A new worker on its way to taking over.
struct Next {
    worker: Worker,
    events: Events,
    /// What it was started for.
    print: Print,
    /// The id of its answer to the replayed `initialize` (or to the ping).
    proof: Value,
    since: Instant,
    /// It answered, and was told the rest of the handshake.
    ready: bool,
    /// When it became ready, and what the running worker last said it was busy with: for the one
    /// line the relay says when the swap waits past [`WAITING`].
    ready_at: Option<Instant>,
    busy: Option<String>,
    told: bool,
    /// It said it tells the host when its tools change.
    listed: bool,
}

/// The question to the running worker until it ends: what the host says meanwhile waits.
struct Ask {
    since: Instant,
    queue: Vec<String>,
    /// When the worker agreed, and its stdin was closed.
    agreed: Option<Instant>,
}

/// What awaits an answer, for the relay to tell when nothing is in flight.
#[derive(Default)]
struct Flight {
    /// The host's requests to the worker: the line, and whether it is a long one.
    host: HashMap<String, (String, bool)>,
    /// The running worker's requests to the host: the id the host knows each by, and its own.
    worker: HashMap<String, Value>,
    /// How many requests the workers have made. Each worker numbers its own from 0, so the host
    /// is shown this count instead: a late answer to one worker's question fits no other's.
    asked: u64,
}

impl Flight {
    fn idle(&self) -> bool {
        self.worker.is_empty() && self.host.values().all(|(_, long)| *long)
    }
}

/// The signals that stop the relay, by number.
pub type Stop = mpsc::UnboundedReceiver<i32>;

/// How the relay reports: `say` for a line on stderr (and the desktop when `tell`), `record` for
/// the local log, with what was swapped, whether it worked and how long it took.
pub struct Report<'a> {
    pub say: &'a (dyn Fn(&str, bool) + Sync),
    pub record: &'a (dyn Fn(&str, bool, Duration) + Sync),
}

struct Relay<'a, L, W> {
    launch: &'a L,
    watch: &'a W,
    report: Report<'a>,
    host_out: mpsc::UnboundedSender<String>,
    cur: Worker,
    cur_events: Events,
    seen: Print,
    /// The print a worker failed to start with [`TRIES`] times, or a config that cannot be read:
    /// not tried again until the files change.
    failed: Option<Print>,
    /// A start that failed and is tried again.
    retry: Option<Retry>,
    /// The print the last look found, which a second look must find too before the relay acts: a
    /// file still being written is not read.
    settling: Option<Print>,
    next: Option<Next>,
    ask: Option<Ask>,
    hs: Handshake,
    flight: Flight,
    host_open: bool,
}

/// A start for `print` that failed `tries` times, and the time of the next one.
#[derive(Clone, Copy)]
struct Retry {
    print: Print,
    tries: u8,
    at: Instant,
}

/// What the end of the running worker means.
enum Ended {
    /// The relay ends too, with this code.
    End(u8),
    /// The next worker took its place.
    Swapped,
}

impl<L: Launch, W: Watch> Relay<'_, L, W> {
    fn host_said(&mut self, line: String) {
        if let Some(h) = head(&line) {
            match (h.method.as_deref(), h.id) {
                (Some("initialize"), Some(id)) => {
                    // A second `initialize` starts the session again: what was replayed is stale.
                    self.hs = Handshake {
                        init: Some((line.clone(), id.clone())),
                        initialized: None,
                        listed: false,
                    };
                    self.drop_next();
                    self.flight
                        .host
                        .insert(id.to_string(), (line.clone(), false));
                }
                (Some("notifications/cancelled"), None) => {
                    if let Some(id) = cancelled(&line) {
                        self.flight.host.remove(&id);
                    }
                }
                (Some("notifications/initialized"), None) => {
                    self.hs.initialized = Some(line.clone());
                }
                (Some(m), Some(id)) => {
                    self.flight
                        .host
                        .insert(id.to_string(), (line.clone(), is_long(m)));
                }
                (None, Some(id)) => {
                    // An answer is for the running worker's question or for nobody: one taken back
                    // or left by an ended worker is dropped, and none waits for the next worker.
                    let asked = id.as_str().and_then(|id| self.flight.worker.remove(id));
                    if let Some(own) = asked {
                        self.cur.send(renamed(&line, "/id", own));
                    }
                    return;
                }
                _ => {}
            }
        }
        match self.ask.as_mut() {
            Some(ask) => ask.queue.push(line),
            None => self.cur.send(line),
        }
    }

    fn worker_said(&mut self, mut line: String) {
        if let Some(h) = head(&line) {
            match (h.method.as_deref(), h.id) {
                (_, Some(Value::String(id))) if id.starts_with(PRIVATE) => {
                    if id == ASK_ID {
                        self.answered(&line);
                    }
                    return;
                }
                (Some("notifications/cancelled"), None) => {
                    let taken = cancelled(&line).and_then(|id| {
                        let mut open = self.flight.worker.iter();
                        open.find(|(_, own)| own.to_string() == id)
                            .map(|(shown, _)| shown.clone())
                    });
                    if let Some(shown) = taken {
                        self.flight.worker.remove(&shown);
                        line = renamed(&line, "/params/requestId", json!(shown));
                    }
                }
                (Some(_), Some(id)) => {
                    self.flight.asked += 1;
                    let shown = format!("{PRIVATE}{}", self.flight.asked);
                    line = renamed(&line, "/id", json!(shown));
                    self.flight.worker.insert(shown, id);
                }
                (None, Some(id)) => {
                    if self.hs.init.as_ref().is_some_and(|(_, init)| *init == id) {
                        self.hs.listed = announces_tools(&line);
                    }
                    self.flight.host.remove(&id.to_string());
                }
                _ => {}
            }
        }
        if self.host_out.send(line).is_err() {
            // Nobody reads stdout any more: the host is gone.
            self.host_done();
        }
    }

    /// The worker's answer to [`HANDOVER`].
    fn answered(&mut self, line: &str) {
        let result = serde_json::from_str::<Value>(line).ok();
        let yes = (result.as_ref())
            .and_then(|v| v.pointer("/result/handover")?.as_bool())
            .unwrap_or(false);
        let busy = (result.as_ref())
            .and_then(|v| v.pointer("/result/busy")?.as_str())
            .map(|b| crate::log::clip(b, 80));
        if let Some(next) = self.next.as_mut() {
            next.busy = busy;
        }
        let ready = self.next.as_ref().is_some_and(|n| n.ready);
        if !self.ask.as_ref().is_some_and(|a| a.agreed.is_none()) {
            return;
        }
        if yes && ready {
            if let Some(ask) = self.ask.as_mut() {
                ask.agreed = Some(Instant::now());
            }
            self.cur.stdin = None;
        } else {
            self.decline();
        }
    }

    /// The worker has something to lose, or did not answer: it goes on, with what waited.
    fn decline(&mut self) {
        if let Some(ask) = self.ask.take() {
            ask.queue.into_iter().for_each(|l| self.cur.send(l));
        }
    }

    /// The host is done (its stdin ended, or nobody reads its stdout): the worker ends as it does
    /// for a host, and so does the relay.
    fn host_done(&mut self) {
        self.host_open = false;
        if self.ask.as_ref().is_some_and(|a| a.agreed.is_some()) {
            // The swap is under way: the next worker gets what waited, then its stdin closes.
            return;
        }
        self.drop_next();
        self.decline();
        self.cur.stdin = None;
    }

    fn drop_next(&mut self) {
        if let Some(mut next) = self.next.take() {
            (next.worker.kill)();
        }
    }

    fn cur_ended(&mut self, code: u8) -> Ended {
        let agreed = self.ask.as_ref().is_some_and(|a| a.agreed.is_some());
        if agreed && self.next.as_ref().is_some_and(|n| n.ready) {
            self.cut_over();
            return Ended::Swapped;
        }
        if agreed {
            // The first worker was told to go and nothing took over: the lines that waited are
            // lost, and the host sees the server fail, as it would for a crash.
            let msg = "the new server ended while it took over from the old one, so the server \
                       ends: start it again from your host";
            (self.report.say)(msg, true);
            self.drop_next();
            return Ended::End(crate::code::EXIT_FAILED);
        }
        self.drop_next();
        Ended::End(code)
    }

    fn cut_over(&mut self) {
        let (Some(next), Some(ask)) = (self.next.take(), self.ask.take()) else {
            return;
        };
        let what = next.print.what(self.seen);
        let began = ask.since;
        // The tools may differ now, which a host that was told to listen for it reads again.
        if self.hs.listed && next.listed {
            let changed = json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"});
            let _ = self.host_out.send(changed.to_string());
        }
        self.hs.listed = next.listed;
        self.cur = next.worker;
        self.cur_events = next.events;
        self.seen = next.print;
        self.settling = None;
        // What the ended worker asked has no one to take an answer.
        self.flight.worker.clear();
        // The host's long requests were open on the worker that ended: its next one is asked again.
        let long: Vec<String> = (self.flight.host.values())
            .filter(|(_, long)| *long)
            .map(|(line, _)| line.clone())
            .collect();
        long.into_iter().for_each(|l| self.cur.send(l));
        ask.queue.into_iter().for_each(|l| self.cur.send(l));
        if !self.host_open {
            self.cur.stdin = None;
        }
        (self.report.say)(
            &format!("reloaded: the server runs the new {what} now"),
            false,
        );
        (self.report.record)(what, true, began.elapsed());
    }

    /// The next worker said something.
    fn next_said(&mut self, event: Option<Event>) {
        let Some(next) = self.next.as_mut() else {
            return;
        };
        let why = match event {
            // What it says before it answers, or after, is for no one.
            Some(Event::Line(line)) => {
                let answer = head(&line)
                    .is_some_and(|h| h.method.is_none() && h.id.as_ref() == Some(&next.proof));
                if next.ready || !answer {
                    return;
                }
                let value = serde_json::from_str::<Value>(&line).ok();
                if value.is_some_and(|v| v.get("error").is_some()) {
                    "it refused the replayed initialize".to_owned()
                } else {
                    if let Some(initialized) = &self.hs.initialized {
                        next.worker.send(initialized.clone());
                    }
                    next.listed = announces_tools(&line);
                    next.ready = true;
                    next.ready_at = Some(Instant::now());
                    self.try_ask();
                    return;
                }
            }
            Some(Event::Exit(code)) => format!("it ended with code {code}"),
            None => "it ended".to_owned(),
        };
        self.fail_next(&why);
    }

    fn fail_next(&mut self, why: &str) {
        let Some(mut next) = self.next.take() else {
            return;
        };
        (next.worker.kill)();
        // Past the first worker's agreement it is no start to try again: `cur_ended` ends the relay.
        if self.ask.as_ref().is_some_and(|a| a.agreed.is_some()) {
            return;
        }
        self.start_failed(next.print, why, next.since.elapsed());
    }

    /// The start for `print` failed: it is tried again, [`TRIES`] times in all, and then not until
    /// the files change. Said once when it first fails and once when it is given up, and logged
    /// once, so that a program a scanner holds for a minute does not fill the log.
    fn start_failed(&mut self, print: Print, why: &str, took: Duration) {
        let what = print.what(self.seen);
        let tries = self
            .retry
            .filter(|r| r.print == print)
            .map_or(0, |r| r.tries)
            + 1;
        if tries < TRIES {
            let at = Instant::now() + RETRY * 2u32.pow(u32::from(tries) - 1);
            self.retry = Some(Retry { print, tries, at });
            if tries == 1 {
                let msg = format!(
                    "the new {what} did not start ({why}), so the running server stays as it is: \
                     ssoxy tries again in {} seconds, up to {TRIES} times in all",
                    RETRY.as_secs()
                );
                (self.report.say)(&msg, true);
            }
            return;
        }
        self.retry = None;
        self.failed = Some(print);
        let msg = format!(
            "the new {what} did not start in {TRIES} tries ({why}), so the running server stays \
             as it is: change the file again, or restart the server, to try again"
        );
        (self.report.say)(&msg, true);
        (self.report.record)(what, false, took);
    }

    fn start_next(&mut self, print: Print) {
        let what = print.what(self.seen);
        let (worker, events) = match self.launch.launch(false) {
            Ok(w) => w,
            Err(e) => {
                self.start_failed(print, &format!("could not be run: {e}"), Duration::ZERO);
                return;
            }
        };
        (self.report.say)(
            &format!("the {what} changed: starting a new server with it"),
            false,
        );
        // The host's `initialize` once more, with its id, then `initialized`; with no session to
        // tell, a ping, which proves only that it runs.
        let proof = match &self.hs.init {
            Some((line, id)) => {
                worker.send(line.clone());
                id.clone()
            }
            None => {
                let ping = json!({"jsonrpc": "2.0", "id": PING_ID, "method": "ping"});
                worker.send(ping.to_string());
                json!(PING_ID)
            }
        };
        self.next = Some(Next {
            worker,
            events,
            print,
            proof,
            since: Instant::now(),
            ready: false,
            ready_at: None,
            busy: None,
            told: false,
            listed: false,
        });
    }

    /// Asks the running worker to step down, once the next one is ready and nothing is in flight.
    fn try_ask(&mut self) {
        let ready = self.next.as_ref().is_some_and(|n| n.ready);
        if self.ask.is_some() || !ready || !self.host_open || !self.flight.idle() {
            return;
        }
        // A session with no `initialize` (MCP 2026-07-28) refuses a request without this `_meta`,
        // and one that had it takes it too.
        let meta = json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {}});
        let ask = json!({"jsonrpc": "2.0", "id": ASK_ID, "method": HANDOVER,
            "params": {"_meta": meta}});
        self.cur.send(ask.to_string());
        self.ask = Some(Ask {
            since: Instant::now(),
            queue: Vec::new(),
            agreed: None,
        });
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let ask = self.ask.as_ref().map(|a| (a.agreed, a.since));
        match ask {
            Some((None, since)) if now - since > ASKING => self.decline(),
            Some((Some(at), _)) if now - at > LEAVING => (self.cur.kill)(),
            _ => {}
        }
        let waiting = self.next.as_mut().and_then(|n| {
            let long = n.ready_at.is_some_and(|at| now - at > WAITING);
            (long && !n.told).then(|| {
                n.told = true;
                (n.print, n.busy.clone())
            })
        });
        if let Some((print, busy)) = waiting {
            let what = print.what(self.seen);
            let busy = busy.as_deref().unwrap_or("a request in flight");
            let msg = format!(
                "the new {what} is ready, but the running server still has {busy}: ssoxy swaps \
                 when that is over"
            );
            (self.report.say)(&msg, false);
        }
        let slow = self
            .next
            .as_ref()
            .is_some_and(|n| !n.ready && now - n.since > START);
        if slow {
            self.fail_next("it did not answer in time");
        }
        if self.ask.is_some() {
            return;
        }
        let look = self.watch.look();
        if look.off || look.print == self.seen {
            // Nothing to take up: what was being started is for a state that is gone.
            self.settling = None;
            self.failed = None;
            self.retry = None;
            self.drop_next();
            return;
        }
        if self.failed == Some(look.print) {
            return;
        }
        // A different change starts the tries again.
        if self.retry.is_some_and(|r| r.print != look.print) {
            self.retry = None;
        }
        if self.retry.is_some_and(|r| now < r.at) {
            return;
        }
        if self.settling != Some(look.print) {
            self.settling = Some(look.print);
            return;
        }
        if let Some(why) = look.broken {
            self.failed = Some(look.print);
            let msg = format!(
                "{why}: the running server keeps what it started with until the file can be read"
            );
            (self.report.say)(&msg, true);
            (self.report.record)(look.print.what(self.seen), false, Duration::ZERO);
            return;
        }
        if self.next.as_ref().is_some_and(|n| n.print != look.print) {
            // Changed again while it started: that start is for a state that is gone.
            self.drop_next();
        }
        if self.next.is_none() && self.hs.settled() {
            self.start_next(look.print);
        }
        self.try_ask();
    }

    /// A signal stopped the relay: it goes to the worker, which gets [`STOP_GRACE`].
    async fn stopped(&mut self, sig: i32) -> u8 {
        self.drop_next();
        #[cfg(unix)]
        if let Some(pid) = self.cur.pid {
            // SAFETY: kill(2) takes no pointers; the pid is the relay's own child, not reaped yet.
            unsafe { libc::kill(pid as libc::pid_t, sig) };
        }
        let end = Instant::now() + STOP_GRACE;
        while let Ok(event) = tokio::time::timeout_at(end, self.cur_events.recv()).await {
            match event {
                Some(Event::Line(line)) => self.worker_said(line),
                Some(Event::Exit(code)) => return code,
                None => break,
            }
        }
        (self.cur.kill)();
        128u8.wrapping_add(sig as u8)
    }
}

/// The relay between a host and a server that swaps the server. `host_in` and `host_out` are the
/// host's stdin and stdout; `Ok` is the code the server ended with.
pub async fn run<L: Launch, W: Watch>(
    launch: &L,
    watch: &W,
    host_in: impl AsyncRead + Unpin,
    host_out: mpsc::UnboundedSender<String>,
    mut stop: Stop,
    report: Report<'_>,
) -> Result<u8> {
    let (cur, cur_events) = launch.launch(true).context("starting the server")?;
    let mut relay = Relay {
        launch,
        watch,
        report,
        host_out,
        cur,
        cur_events,
        seen: watch.look().print,
        failed: None,
        retry: None,
        settling: None,
        next: None,
        ask: None,
        hs: Handshake::default(),
        flight: Flight::default(),
        host_open: true,
    };
    let mut lines = BufReader::new(host_in).lines();
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let next_event = async {
            match relay.next.as_mut() {
                Some(next) => next.events.recv().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            line = lines.next_line(), if relay.host_open => {
                match line.context("reading stdin")? {
                    Some(line) if line.trim().is_empty() => {}
                    Some(line) => relay.host_said(line),
                    None => relay.host_done(),
                }
            }
            event = relay.cur_events.recv() => match event {
                Some(Event::Line(line)) => relay.worker_said(line),
                Some(Event::Exit(code)) => {
                    if let Ended::End(code) = relay.cur_ended(code) {
                        return Ok(code);
                    }
                }
                None => {
                    if let Ended::End(code) = relay.cur_ended(1) {
                        return Ok(code);
                    }
                }
            },
            event = next_event => relay.next_said(event),
            _ = tick.tick() => relay.tick(),
            sig = stop.recv() => return Ok(relay.stopped(sig.unwrap_or(15)).await),
        }
    }
}

/// The signals that stop ssoxy, as numbers, for [`run`]: SIGINT, SIGTERM and SIGHUP (which
/// `mcp` ends cleanly on, so a relay that died of it would take the worker's cleanup with it),
/// or Ctrl-C.
fn stop_signals() -> Result<Stop> {
    let mut shutdown = crate::run::Shutdown::listen()?;
    #[cfg(unix)]
    let mut hangup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
        .context("listening for SIGHUP")?;
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            #[cfg(unix)]
            let sig = tokio::select! {
                sig = shutdown.recv() => sig,
                _ = hangup.recv() => libc::SIGHUP,
            };
            #[cfg(windows)]
            let sig = {
                shutdown.recv().await;
                2
            };
            if tx.send(sig).is_err() {
                break;
            }
        }
    });
    Ok(rx)
}

/// Runs the relay for the process the host started: this program again as the worker, with the
/// arguments it was given, between the host's stdin and stdout. `tell` is how the desktop hears of
/// a swap that did not happen. Returns the code the server ended with.
pub fn supervise(files: Files, tell: impl Fn(&str) + Sync + 'static) -> Result<u8> {
    let rt = crate::run::runtime()?;
    let done = rt.block_on(async {
        let (out, mut lines) = mpsc::unbounded_channel::<String>();
        let writer = tokio::spawn(async move {
            let mut stdout = tokio::io::stdout();
            while let Some(line) = lines.recv().await {
                let line = format!("{line}\n");
                if stdout.write_all(line.as_bytes()).await.is_err() || stdout.flush().await.is_err()
                {
                    break;
                }
            }
        });
        let launch = Process {
            exe: files.exe.clone(),
            args: std::env::args_os().skip(1).collect(),
        };
        let say = move |msg: &str, desktop: bool| {
            crate::eprintln!("ssoxy: {msg}");
            if desktop {
                tell(msg);
            }
        };
        let record = |what: &str, ok: bool, took: Duration| {
            let Ok(paths) = Paths::get() else { return };
            let command = format!("reload {what}");
            let line = crate::log::Command {
                at: crate::log::Timestamp::now(),
                command: &command,
                host: None,
                hosts: Vec::new(),
                outcome: if ok {
                    crate::log::Outcome::Done
                } else {
                    crate::log::Outcome::Failed
                },
                error: (!ok).then_some("other"),
                exit: u8::from(!ok),
                duration_ms: took.as_millis() as u64,
            };
            if let Err(e) = line.write(&crate::log::path(&paths)) {
                crate::eprintln!("ssoxy: could not write the log: {e:#}");
            }
        };
        let report = Report {
            say: &say,
            record: &record,
        };
        let code = run(
            &launch,
            &files,
            tokio::io::stdin(),
            out,
            stop_signals()?,
            report,
        )
        .await;
        // What the worker said last still goes out.
        let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
        code
    });
    // The read of stdin holds a thread until the host writes or closes it.
    rt.shutdown_background();
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncWriteExt, DuplexStream};
    use tokio::sync::Notify;

    /// How a fake worker behaves.
    #[derive(Clone)]
    struct Mood {
        name: &'static str,
        /// What it answers to the question whether it can be replaced.
        idle: Arc<AtomicBool>,
        /// It ends at once with 70, as a server with a config it cannot start with does.
        fails: bool,
        /// It answers `initialize` with an error.
        refuses: bool,
        /// It holds its answer to the question until this is told.
        holds: Option<Arc<Notify>>,
        /// It holds its answer to a call until this is told.
        slow: Option<Arc<Notify>>,
        /// It says it tells the host when its tools change.
        lists: bool,
        /// During a call it asks the host something, under this id.
        asks: Option<Value>,
        /// It takes that question back, as an elicitation that times out does.
        withdraws: bool,
        /// It asks the host something just before it agrees to step down.
        asks_leaving: bool,
        /// It ends with 70 when this is told.
        dies: Option<Arc<Notify>>,
        /// After its stdin closes, it ends only when this is told.
        lingers: Option<Arc<Notify>>,
    }

    fn mood(name: &'static str) -> Mood {
        Mood {
            name,
            idle: Arc::new(AtomicBool::new(true)),
            fails: false,
            refuses: false,
            holds: None,
            slow: None,
            lists: false,
            asks: None,
            withdraws: false,
            asks_leaving: false,
            dies: None,
            lingers: None,
        }
    }

    fn question(id: &Value) -> String {
        json!({"jsonrpc": "2.0", "id": id, "method": "elicitation/create"}).to_string()
    }

    /// Workers that answer `initialize`, `ping` and `tools/call` (naming themselves) and the
    /// question, and end when their stdin closes.
    struct Fakes {
        moods: Mutex<VecDeque<Mood>>,
        /// Every line a worker was sent, by worker.
        seen: Arc<Mutex<Vec<(&'static str, String)>>>,
        launched: AtomicUsize,
        killed: Arc<Mutex<Vec<&'static str>>>,
    }

    impl Fakes {
        fn new(moods: impl IntoIterator<Item = Mood>) -> Arc<Self> {
            Arc::new(Fakes {
                moods: Mutex::new(moods.into_iter().collect()),
                seen: Arc::default(),
                launched: AtomicUsize::new(0),
                killed: Arc::default(),
            })
        }

        fn lines(&self, name: &str) -> Vec<Value> {
            let seen = self.seen.lock().unwrap();
            let own = seen.iter().filter(|(n, _)| *n == name);
            own.map(|(_, l)| serde_json::from_str(l).unwrap()).collect()
        }
    }

    impl Launch for Arc<Fakes> {
        fn launch(&self, _first: bool) -> std::io::Result<(Worker, Events)> {
            let mood = (self.moods.lock().unwrap().pop_front())
                .ok_or_else(|| std::io::Error::other("no worker left"))?;
            self.launched.fetch_add(1, Ordering::SeqCst);
            let (to_stdin, mut from_relay) = mpsc::unbounded_channel::<String>();
            let (tx, events) = mpsc::unbounded_channel();
            let seen = self.seen.clone();
            let end = tx.clone();
            let m = mood.clone();
            tokio::spawn(async move {
                if m.fails {
                    let _ = tx.send(Event::Exit(70));
                    return;
                }
                loop {
                    let line = match &m.dies {
                        Some(dies) => tokio::select! {
                            line = from_relay.recv() => line,
                            () = dies.notified() => {
                                let _ = tx.send(Event::Exit(70));
                                return;
                            }
                        },
                        None => from_relay.recv().await,
                    };
                    let Some(line) = line else { break };
                    seen.lock().unwrap().push((m.name, line.clone()));
                    let v: Value = serde_json::from_str(&line).unwrap();
                    let id = v.get("id").cloned();
                    let reply = |result: Value| {
                        json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
                    };
                    let said = match v["method"].as_str() {
                        Some("initialize") if m.refuses => Some(
                            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -1}}).to_string(),
                        ),
                        Some("initialize") => {
                            let tools = json!({"listChanged": m.lists});
                            Some(reply(
                                json!({"serverInfo": {"name": m.name}, "capabilities": {"tools": tools}}),
                            ))
                        }
                        Some("tools/call") => {
                            if let Some(slow) = &m.slow {
                                slow.notified().await;
                            }
                            if let Some(id) = &m.asks {
                                let _ = tx.send(Event::Line(question(id)));
                                if m.withdraws {
                                    let back = json!({"jsonrpc": "2.0",
                                        "method": "notifications/cancelled",
                                        "params": {"requestId": id}});
                                    let _ = tx.send(Event::Line(back.to_string()));
                                }
                            }
                            Some(reply(json!({"worker": m.name})))
                        }
                        Some("ping") => Some(reply(json!({}))),
                        Some(HANDOVER) => {
                            if let Some(holds) = &m.holds {
                                holds.notified().await;
                            }
                            if m.asks_leaving {
                                let _ = tx.send(Event::Line(question(&json!(0))));
                            }
                            Some(reply(answer(
                                (!m.idle.load(Ordering::SeqCst))
                                    .then_some("a task the host has not read"),
                            )))
                        }
                        _ => None,
                    };
                    if let Some(said) = said {
                        let _ = tx.send(Event::Line(said));
                    }
                }
                if let Some(lingers) = &m.lingers {
                    lingers.notified().await;
                }
                let _ = tx.send(Event::Exit(0));
            });
            let killed = self.killed.clone();
            let name = mood.name;
            let kill = Box::new(move || {
                killed.lock().unwrap().push(name);
                let _ = end.send(Event::Exit(137));
            });
            Ok((
                Worker {
                    stdin: Some(to_stdin),
                    kill,
                    pid: None,
                },
                events,
            ))
        }
    }

    /// What a look at the files finds, as a test sets it.
    #[derive(Default)]
    struct Files(Mutex<Look>);

    impl Files {
        fn set(&self, config: u64) {
            self.0.lock().unwrap().print.config = config;
        }
    }

    impl Watch for Arc<Files> {
        fn look(&self) -> Look {
            self.0.lock().unwrap().clone()
        }
    }

    /// A relay between a test as the host and fake workers.
    struct Rig {
        host: DuplexStream,
        out: mpsc::UnboundedReceiver<String>,
        stop: mpsc::UnboundedSender<i32>,
        fakes: Arc<Fakes>,
        files: Arc<Files>,
        said: Arc<Mutex<Vec<(String, bool)>>>,
        recorded: Arc<Mutex<Vec<(String, bool)>>>,
        relay: tokio::task::JoinHandle<Result<u8>>,
    }

    fn rig(moods: impl IntoIterator<Item = Mood>) -> Rig {
        let fakes = Fakes::new(moods);
        let files = Arc::new(Files::default());
        let (host, host_in) = tokio::io::duplex(64 * 1024);
        let (host_out, out) = mpsc::unbounded_channel();
        let (stop, signals) = mpsc::unbounded_channel();
        let said = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let relay = {
            let (fakes, files, said, recorded) =
                (fakes.clone(), files.clone(), said.clone(), recorded.clone());
            tokio::spawn(async move {
                let say =
                    |m: &str, desktop: bool| said.lock().unwrap().push((m.to_owned(), desktop));
                let record = |w: &str, ok: bool, _: Duration| {
                    recorded.lock().unwrap().push((w.to_owned(), ok))
                };
                let report = Report {
                    say: &say,
                    record: &record,
                };
                run(&fakes, &files, host_in, host_out, signals, report).await
            })
        };
        Rig {
            host,
            out,
            stop,
            fakes,
            files,
            said,
            recorded,
            relay,
        }
    }

    impl Rig {
        async fn say(&mut self, line: Value) {
            self.host
                .write_all(format!("{line}\n").as_bytes())
                .await
                .unwrap();
        }

        /// The next line the host is sent.
        async fn heard(&mut self) -> Value {
            let line = tokio::time::timeout(Duration::from_secs(60), self.out.recv())
                .await
                .expect("the relay said nothing")
                .expect("the relay ended");
            serde_json::from_str(&line).unwrap()
        }

        /// A request and its answer, with nothing else in between.
        async fn call(&mut self, id: u64) -> Value {
            self.say(json!({"jsonrpc": "2.0", "id": id, "method": "tools/call"}))
                .await;
            let answer = self.heard().await;
            assert_eq!(answer["id"], json!(id), "{answer}");
            answer
        }

        async fn begin(&mut self) {
            let params = json!({"protocolVersion": "2025-06-18", "capabilities": {}});
            self.say(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": params}))
                .await;
            assert_eq!(self.heard().await["result"]["serverInfo"]["name"], "one");
            self.say(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
                .await;
        }

        /// Time for the relay to look at the files `n` times, and act on it.
        async fn looks(&self, n: u32) {
            tokio::time::sleep(POLL * n).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_changed_file_swaps_the_worker_and_the_session_goes_on() {
        let lists = |name| Mood {
            lists: true,
            ..mood(name)
        };
        let mut r = rig([lists("one"), lists("two")]);
        r.begin().await;
        assert_eq!(r.call(1).await["result"]["worker"], "one");
        r.files.set(1);
        r.looks(4).await;
        // Both said they tell the host when their tools change: it is told, before anything else.
        assert_eq!(
            r.heard().await["method"],
            "notifications/tools/list_changed"
        );
        assert_eq!(r.call(2).await["result"]["worker"], "two");
        // The second worker was told the session again, once, with the host's own id.
        let methods: Vec<Value> = r
            .fakes
            .lines("two")
            .iter()
            .map(|l| l["method"].clone())
            .collect();
        assert_eq!(
            methods,
            ["initialize", "notifications/initialized", "tools/call"]
        );
        assert_eq!(r.fakes.lines("two")[0]["id"], 0);
        // The first was asked once and not sent anything after.
        let first = r.fakes.lines("one");
        assert_eq!(first.last().unwrap()["method"], HANDOVER);
        // The host saw one answer to `initialize` and nothing of the relay's own.
        assert!(r.out.try_recv().is_err());
        assert_eq!(*r.recorded.lock().unwrap(), [("config".to_owned(), true)]);
    }

    fn fails(name: &'static str) -> Mood {
        Mood {
            fails: true,
            ..mood(name)
        }
    }

    /// A program a scanner holds for a moment starts at the second try.
    #[tokio::test(start_paused = true)]
    async fn a_worker_that_cannot_start_is_tried_again() {
        let mut r = rig([mood("one"), fails("two"), mood("three")]);
        r.begin().await;
        r.files.set(1);
        r.looks(4).await;
        // It failed, and the running one answers while the new one waits for its next try.
        assert_eq!(r.call(1).await["result"]["worker"], "one");
        assert_eq!(r.fakes.launched.load(Ordering::SeqCst), 2);
        r.looks(8).await;
        assert_eq!(r.call(2).await["result"]["worker"], "three");
        let said = r.said.lock().unwrap().clone();
        let again = |m: &str| m.contains("tries again");
        assert_eq!(said.iter().filter(|(m, _)| again(m)).count(), 1, "{said:?}");
        assert!(
            said.iter().any(|(_, desktop)| *desktop),
            "the desktop is told"
        );
        assert_eq!(*r.recorded.lock().unwrap(), [("config".to_owned(), true)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_worker_that_never_starts_is_given_up_after_a_few_tries_and_said_twice() {
        let mut r = rig([
            mood("one"),
            fails("two"),
            fails("two"),
            fails("two"),
            mood("three"),
        ]);
        r.begin().await;
        r.files.set(1);
        r.looks(40).await;
        assert_eq!(r.call(1).await["result"]["worker"], "one");
        assert_eq!(r.fakes.launched.load(Ordering::SeqCst), 4, "three tries");
        r.looks(40).await;
        assert_eq!(r.fakes.launched.load(Ordering::SeqCst), 4, "then no more");
        let said = r.said.lock().unwrap().clone();
        let said: Vec<&str> = (said.iter().filter(|(_, desktop)| *desktop))
            .map(|(m, _)| m.as_str())
            .collect();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[0].contains("tries again") && said[1].contains("in 3 tries"));
        // One line in the log for the three tries.
        assert_eq!(*r.recorded.lock().unwrap(), [("config".to_owned(), false)]);
        // The file changes again: that is tried.
        r.files.set(2);
        r.looks(4).await;
        assert_eq!(r.call(2).await["result"]["worker"], "three");
    }

    /// The first worker was told to go and the second ended before it took over: there is no
    /// server left to give the host, so the relay ends with the code of a failure.
    #[tokio::test(start_paused = true)]
    async fn a_second_worker_that_dies_after_the_first_agreed_ends_the_relay_with_70() {
        let (dies, lingers) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let one = Mood {
            lingers: Some(lingers.clone()),
            ..mood("one")
        };
        let two = Mood {
            dies: Some(dies.clone()),
            ..mood("two")
        };
        let mut r = rig([one, two]);
        r.begin().await;
        r.files.set(1);
        // The first agreed and left its stdin, and has not ended yet.
        r.looks(4).await;
        assert_eq!(r.fakes.launched.load(Ordering::SeqCst), 2);
        dies.notify_one();
        tokio::time::sleep(Duration::from_millis(10)).await;
        lingers.notify_one();
        assert_eq!(r.relay.await.unwrap().unwrap(), 70);
        let said = r.said.lock().unwrap().clone();
        assert!(
            said.iter()
                .any(|(m, d)| m.contains("ended while it took over") && *d)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_worker_that_refuses_the_replayed_initialize_stays_unused() {
        let mut r = rig([
            mood("one"),
            Mood {
                refuses: true,
                ..mood("two")
            },
        ]);
        r.begin().await;
        r.files.set(1);
        r.looks(6).await;
        assert_eq!(r.call(1).await["result"]["worker"], "one");
        assert_eq!(r.fakes.killed.lock().unwrap().as_slice(), ["two"]);
        assert!(
            r.said
                .lock()
                .unwrap()
                .iter()
                .any(|(m, _)| m.contains("refused"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_worker_is_replaced_once_it_is_idle() {
        let one = mood("one");
        one.idle.store(false, Ordering::SeqCst);
        let mut r = rig([one.clone(), mood("two")]);
        r.begin().await;
        r.files.set(1);
        r.looks(6).await;
        assert_eq!(
            r.call(1).await["result"]["worker"],
            "one",
            "it holds a plan, say"
        );
        // Not said at once: a call is a short wait.
        assert!(
            r.said
                .lock()
                .unwrap()
                .iter()
                .all(|(m, _)| !m.contains("still has"))
        );
        // Said once when the swap has waited long, with what the worker is busy with.
        r.looks(20).await;
        let said = r.said.lock().unwrap().clone();
        let told: Vec<_> = said
            .iter()
            .filter(|(m, _)| m.contains("still has"))
            .collect();
        assert_eq!(told.len(), 1, "{said:?}");
        assert!(
            told[0].0.contains("still has a task the host has not read"),
            "{told:?}"
        );
        one.idle.store(true, Ordering::SeqCst);
        r.looks(4).await;
        assert_eq!(r.call(2).await["result"]["worker"], "two");
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_host_says_while_the_worker_is_asked_waits_and_goes_to_the_next_once() {
        let holds = Arc::new(Notify::new());
        let one = Mood {
            holds: Some(holds.clone()),
            ..mood("one")
        };
        let mut r = rig([one, mood("two")]);
        r.begin().await;
        r.files.set(1);
        // The worker is asked, and does not answer yet.
        r.looks(4).await;
        r.say(json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call"}))
            .await;
        r.say(json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 99}})).await;
        holds.notify_one();
        assert_eq!(r.heard().await["result"]["worker"], "two");
        let seen = r.fakes.lines("one");
        assert!(
            seen.iter().all(|l| l["id"] != 7),
            "the first worker never got it: {seen:?}"
        );
        let methods: Vec<Value> = r
            .fakes
            .lines("two")
            .iter()
            .map(|l| l["method"].clone())
            .collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "notifications/initialized",
                "tools/call",
                "notifications/cancelled"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_in_flight_keeps_the_swap_waiting_and_is_answered_by_the_worker_that_got_it() {
        let slow = Arc::new(Notify::new());
        let mut r = rig([
            Mood {
                slow: Some(slow.clone()),
                ..mood("one")
            },
            mood("two"),
        ]);
        r.begin().await;
        r.say(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call"}))
            .await;
        r.files.set(1);
        // The next worker is made ready, but the running one is not asked while it has the call.
        r.looks(8).await;
        assert!(r.fakes.lines("one").iter().all(|l| l["method"] != HANDOVER));
        slow.notify_one();
        let answer = r.heard().await;
        assert_eq!(
            (&answer["id"], &answer["result"]["worker"]),
            (&json!(5), &json!("one"))
        );
        r.looks(4).await;
        assert_eq!(r.call(6).await["result"]["worker"], "two");
    }

    /// The host never answers a question the server took back: it is not in flight.
    #[tokio::test(start_paused = true)]
    async fn a_question_the_worker_took_back_does_not_keep_the_swap_waiting() {
        let one = Mood {
            asks: Some(json!(0)),
            withdraws: true,
            ..mood("one")
        };
        let mut r = rig([one, mood("two")]);
        r.begin().await;
        r.say(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call"}))
            .await;
        assert_eq!(r.heard().await["method"], "elicitation/create");
        assert_eq!(r.heard().await["method"], "notifications/cancelled");
        assert_eq!(r.heard().await["result"]["worker"], "one");
        r.files.set(1);
        r.looks(4).await;
        assert_eq!(r.call(6).await["result"]["worker"], "two");
    }

    /// Each worker numbers its questions from 0: a late yes to one that was taken back must not
    /// answer the next worker's.
    #[tokio::test(start_paused = true)]
    async fn a_late_answer_does_not_reach_the_next_worker_s_question() {
        for own in [json!(0), json!("q")] {
            let asks = |name| Mood {
                asks: Some(own.clone()),
                ..mood(name)
            };
            let one = Mood {
                withdraws: true,
                ..asks("one")
            };
            let mut r = rig([one, asks("two")]);
            r.begin().await;
            r.say(json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call"}))
                .await;
            let old = r.heard().await["id"].clone();
            // Taken back under the id the host knows.
            assert_eq!(r.heard().await["params"]["requestId"], old);
            r.heard().await;
            r.files.set(1);
            r.looks(4).await;
            r.say(json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call"}))
                .await;
            let new = r.heard().await["id"].clone();
            assert_ne!(new, old);
            r.heard().await;
            r.say(json!({"jsonrpc": "2.0", "id": old, "result": "late"}))
                .await;
            r.say(json!({"jsonrpc": "2.0", "id": new, "result": "no"}))
                .await;
            r.looks(1).await;
            let mut answers = r.fakes.lines("two");
            answers.retain(|l| l.get("method").is_none());
            assert_eq!(
                answers,
                [json!({"jsonrpc": "2.0", "id": own, "result": "no"})]
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_question_asked_while_the_worker_steps_down_ends_with_it() {
        let one = Mood {
            asks_leaving: true,
            ..mood("one")
        };
        let mut r = rig([one, mood("two"), mood("three")]);
        r.begin().await;
        r.files.set(1);
        r.looks(4).await;
        let asked = r.heard().await["id"].clone();
        // It does not count as in flight for the next swap.
        r.files.set(2);
        r.looks(4).await;
        assert_eq!(r.call(1).await["result"]["worker"], "three");
        r.say(json!({"jsonrpc": "2.0", "id": asked, "result": "late"}))
            .await;
        r.looks(1).await;
        assert!(r.fakes.lines("three").iter().all(|l| l["result"] != "late"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_that_cannot_be_read_is_said_once_and_the_worker_stays() {
        let mut r = rig([mood("one"), mood("two")]);
        r.begin().await;
        r.files.0.lock().unwrap().broken = Some("config.jsonc: trailing comma".into());
        r.files.set(1);
        r.looks(8).await;
        assert_eq!(r.call(1).await["result"]["worker"], "one");
        assert_eq!(r.fakes.launched.load(Ordering::SeqCst), 1);
        let said = r.said.lock().unwrap().clone();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].0.contains("trailing comma") && said[0].1);
        // Fixed: the change is taken up.
        r.files.0.lock().unwrap().broken = None;
        r.files.set(2);
        r.looks(4).await;
        assert_eq!(r.call(2).await["result"]["worker"], "two");
    }

    #[tokio::test(start_paused = true)]
    async fn reload_false_in_the_file_stops_the_swaps_and_a_file_set_back_cancels_one() {
        let mut r = rig([mood("one"), mood("two")]);
        r.begin().await;
        r.files.0.lock().unwrap().off = true;
        r.files.set(1);
        r.looks(8).await;
        assert_eq!(r.call(1).await["result"]["worker"], "one");
        assert_eq!(r.fakes.launched.load(Ordering::SeqCst), 1);
        r.files.0.lock().unwrap().off = false;
        r.files.set(2);
        // Set back to what runs before it settled: nothing starts.
        r.looks(1).await;
        r.files.set(0);
        r.looks(8).await;
        assert_eq!(r.fakes.launched.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_half_begun_waits_and_one_never_begun_is_swapped_with_a_ping() {
        let mut r = rig([mood("one"), mood("two")]);
        // `initialize` sent, `initialized` not yet.
        r.say(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize"}))
            .await;
        r.heard().await;
        r.files.set(1);
        r.looks(6).await;
        assert_eq!(r.fakes.launched.load(Ordering::SeqCst), 1);
        r.say(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await;
        r.looks(4).await;
        assert_eq!(r.call(1).await["result"]["worker"], "two");

        // A host that never said `initialize` (a stateless one): a ping proves the new worker.
        let mut r = rig([mood("one"), mood("two")]);
        assert_eq!(r.call(1).await["result"]["worker"], "one");
        r.files.set(1);
        r.looks(4).await;
        assert_eq!(r.call(2).await["result"]["worker"], "two");
        assert_eq!(r.fakes.lines("two")[0]["method"], "ping");
    }

    #[tokio::test(start_paused = true)]
    async fn the_host_closing_stdin_ends_the_worker_and_the_relay_with_its_code() {
        let mut r = rig([mood("one")]);
        r.begin().await;
        r.host.shutdown().await.unwrap();
        assert_eq!(r.relay.await.unwrap().unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_signal_ends_the_relay_and_kills_a_worker_that_does_not_end() {
        let mut r = rig([mood("one")]);
        r.begin().await;
        r.stop.send(15).unwrap();
        assert_eq!(r.relay.await.unwrap().unwrap(), 143);
        assert_eq!(r.fakes.killed.lock().unwrap().as_slice(), ["one"]);
    }

    /// The words go to a desktop card and a log a host keeps: where the file is wrong, never what
    /// a value in it was, which may be an API key under `web.settings`.
    #[test]
    fn a_file_that_cannot_be_read_is_said_without_what_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.jsonc");
        let files = super::Files {
            config: Some(config.clone()),
            catalog: false,
            exe: dir.path().join("ssoxy"),
        };
        let wrong = [
            r#"{"web": {"settings": "AIzaSECRET"}}"#,
            "{\n  \"method\": \"AIzaSECRET\"\n}",
            r#"{"lang": 5, "allow": "AIzaSECRET"}"#,
            r#"{"web": {"settings": {"x": {"key": "AIzaSECRET"#,
            r#"{"web": {"settings": {"x": {"key": "AIzaSECRET"}}} "AIzaSECRET": 1}"#,
        ];
        for text in wrong {
            std::fs::write(&config, text).unwrap();
            let said = files
                .look()
                .broken
                .unwrap_or_else(|| panic!("read: {text}"));
            assert!(!said.contains("AIza"), "{said}");
            assert!(said.starts_with(&config.display().to_string()), "{said}");
        }
        // Where it breaks is said.
        std::fs::write(&config, "{\n  \"allow\": [\n").unwrap();
        let said = files.look().broken.unwrap();
        assert!(said.contains("line 2"), "{said}");
        std::fs::write(&config, "{\n  \"method\": \"AIzaSECRET\"\n}").unwrap();
        let said = files.look().broken.unwrap();
        assert!(said.contains("not one ssoxy takes"), "{said}");
        // A file that cannot be opened is said so, and not as a wrong value.
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir(&config).unwrap();
        let said = files.look().broken.unwrap();
        assert!(said.contains("cannot read the file"), "{said}");
        assert!(!said.contains("not one ssoxy takes"), "{said}");
    }

    #[test]
    fn the_print_tells_what_changed() {
        let old = Print { config: 1, exe: 1 };
        assert_eq!(Print { config: 2, exe: 1 }.what(old), "config");
        assert_eq!(Print { config: 1, exe: 2 }.what(old), "ssoxy");
        assert_eq!(Print { config: 2, exe: 2 }.what(old), "config and ssoxy");
    }

    /// The real look at the files: what is a change, and what is not.
    #[test]
    fn a_change_that_matters_changes_the_print() {
        let dir = tempfile::tempdir().unwrap();
        let (config, exe) = (dir.path().join("config.jsonc"), dir.path().join("ssoxy"));
        std::fs::write(&exe, "one").unwrap();
        let files = super::Files {
            config: Some(config.clone()),
            catalog: true,
            exe: exe.clone(),
        };
        let write = |text: &str| std::fs::write(&config, text).unwrap();
        let look = || files.look();

        write(r#"{"allow": ["a.example"]}"#);
        let base = look();
        assert!(base.broken.is_none() && !base.off);
        // Comments, layout and a value a call reads each time are no change.
        write("// my hosts\n{\n  \"allow\": [\"a.example\"],\n}\n");
        assert_eq!(look().print, base.print);
        write(r#"{"allow": ["a.example"], "web": {"settings": {"x": {"key": "k"}}}}"#);
        assert_eq!(look().print, base.print);
        // A value a server reads when it starts is.
        write(r#"{"allow": ["a.example", "b.example"]}"#);
        let changed = look();
        assert_ne!(changed.print.config, base.print.config);
        assert_eq!(changed.print.exe, base.print.exe);
        // A file that does not parse says why, and `reload` says no.
        write(r#"{"allow": ["a.example""#);
        assert!(look().broken.is_some());
        write(r#"{"reload": false}"#);
        assert!(look().off);
        // The user's catalog is read at the start too.
        write("{}");
        let before = look().print;
        std::fs::create_dir(dir.path().join("catalog")).unwrap();
        std::fs::write(dir.path().join("catalog").join("mine.jsonc"), "{}").unwrap();
        assert_ne!(look().print.config, before.config);
        // The program replaced in place.
        std::fs::write(&exe, "version two").unwrap();
        assert_ne!(look().print.exe, before.exe);
    }

    /// A worker that ends while a process it started still holds its stdout has ended all the same:
    /// the host's requests wait for the exit.
    #[tokio::test]
    async fn a_worker_s_exit_does_not_wait_for_what_holds_its_stdout() {
        // Says a line, leaves behind a process that reads its stdin and keeps its stdout, and ends.
        let (exe, script) = if cfg!(windows) {
            ("cmd", ["/c", "echo said& start /b sort"])
        } else {
            ("sh", ["-c", "echo said; exec 3<&0; cat <&3 2>/dev/null &"])
        };
        let process = Process {
            exe: exe.into(),
            args: script.map(Into::into).to_vec(),
        };
        let (worker, mut events) = process.launch(true).unwrap();
        let heard = tokio::time::timeout(Duration::from_secs(10), async {
            let mut said = Vec::new();
            loop {
                match events.recv().await {
                    Some(Event::Line(line)) => said.push(line),
                    end => return (said, matches!(end, Some(Event::Exit(0)))),
                }
            }
        });
        let heard = heard.await.expect("no exit while its stdout is held");
        assert_eq!(heard, (vec!["said".to_owned()], true));
        // Closes its stdin, which ends the process left behind.
        drop(worker);
    }
}
