//! What the dashboard shows, read from ssoxy's own files: the config file, `log.jsonl`, the allow
//! list in the config, and what the extension's host says of itself. No drawing and no keys in here
//! (ADR 0051). A [`Snapshot`] is built by [`Loader::load`] on a worker thread once a second and
//! replaces the one on screen; nothing in it holds a cookie.
use crate::fmt::{clean, clip};
use crate::tabs::{catalog, extension, health, services, settings, sites};
use serde_json::Value;
use ssoxy_core::log::{self, Timestamp};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

/// Where the dashboard reads, and what it asks the machine. Plain functions for the two questions
/// that touch other processes, so a test answers them without any.
#[derive(Clone)]
pub struct Env {
    /// The config file.
    pub config: PathBuf,
    /// The data folder: the log, the locks, the shims.
    pub data: PathBuf,
    /// The `ssoxy` that runs the slow checks as `ssoxy <command> --json` in a hidden child. None in
    /// a test, which never starts one.
    pub exe: Option<PathBuf>,
    /// Whether process `pid` is running as this user.
    pub alive: fn(u32) -> bool,
    /// When process `pid` started, if it can be told: with it, a process that was given a dead
    /// command's id later is not taken for that command.
    pub started: fn(u32) -> Option<Timestamp>,
    /// The ssoxy extensions connected now, as their hosts say.
    pub extension: fn() -> Vec<services::Ext>,
    /// What `setup` can see of each browser: its host manifests and extension copy.
    pub browsers: fn() -> Vec<ssoxy_extension::BrowserStatus>,
    /// The time.
    pub now: fn() -> Timestamp,
    /// An environment variable that is set, an empty one included, as `settings::expand` counts it
    /// (the Settings tab shows what overrides the file).
    pub var: fn(&str) -> Option<String>,
    /// ssoxy's command line parser: what a change to the config is checked against, with the same
    /// code the commands run (`settings::check`).
    pub cli: fn() -> clap::Command,
}

impl Env {
    /// This machine's: `SSOXY_CONFIG` and `SSOXY_HOME` move the files, as for every command.
    pub fn real(cli: fn() -> clap::Command) -> anyhow::Result<Env> {
        let paths = ssoxy_core::settings::Paths::get()?;
        Ok(Env {
            config: paths.config,
            data: paths.data,
            exe: std::env::current_exe().ok(),
            alive: ssoxy_core::browser::running_as_us,
            started: ssoxy_core::browser::process_started,
            extension: services::connected,
            browsers: ssoxy_extension::browsers,
            now: Timestamp::now,
            var: |k| ssoxy_core::settings::env_value(k),
            cli,
        })
    }

    pub fn paths(&self) -> ssoxy_core::settings::Paths {
        ssoxy_core::settings::Paths {
            config: self.config.clone(),
            data: self.data.clone(),
        }
    }

    pub fn log(&self) -> PathBuf {
        self.data.join(log::FILE)
    }
}

/// How many of the newest log lines keep their full text for the detail pane.
pub const DETAIL_LINES: usize = 5000;

/// One line of the log, as the dashboard keeps it: the fields every tab reads, cleaned and cut,
/// and, for the newest lines, the whole line with anything secret-looking taken out.
#[derive(Clone, Debug, Default)]
pub struct Event {
    pub at: Option<Timestamp>,
    /// `run`, `mcp`, `web`, `tool`, `action`, `allow`, `setup`, ...
    pub kind: String,
    /// The command's words or the tool's name; for an action, `site action`.
    pub what: String,
    /// The site's host: the page's, or the one the command used your session for.
    pub host: String,
    /// The MCP client's name, when it gave one.
    pub client: String,
    /// `done`, `failed`, `needs_user`, `declined`, `exited`, `running` or `acting`.
    pub outcome: String,
    /// The error code of a failure.
    pub error: String,
    pub took_ms: Option<u64>,
    pub pid: Option<u32>,
    /// The line as pretty JSON, with secret-looking fields taken out ([`scrub`]); empty past the
    /// newest [`DETAIL_LINES`].
    pub text: String,
    /// kind, what, host, client, outcome and error in lowercase, for the filter.
    pub hay: String,
}

impl Event {
    /// Whether it ended in something that wants a look: not `done`, and not a line that only says
    /// something has begun.
    pub fn is_problem(&self) -> bool {
        !matches!(self.outcome.as_str(), "" | "done" | "running" | "acting")
    }
}

/// Field names whose value never reaches the screen, whatever it holds: the log has none of these,
/// so one that shows up came from a hand edit or another program.
const SECRET_KEYS: &[&str] = &[
    "cookie",
    "token",
    "secret",
    "password",
    "passwd",
    "authorization",
    "auth",
    "credential",
    "session",
    "bearer",
    "apikey",
    "api_key",
    "api-key",
    "sid",
];

fn secret_key(key: &str) -> bool {
    let key = key.to_lowercase();
    SECRET_KEYS.iter().any(|s| key.contains(s))
}

/// `value` as the detail pane may show it: a secret-looking field is `…`, an address loses its
/// query, a string is cut and has its control characters escaped. The log is written that way; this
/// is for a line that was not.
pub fn scrub(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    let v = if secret_key(k) {
                        Value::String("…".into())
                    } else {
                        scrub(v)
                    };
                    (clean(k), v)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(scrub).collect()),
        Value::String(s) => Value::String(clip(&clean(&log::redact_urls(s)), 300)),
        other => other.clone(),
    }
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// The host a line is about: the site a command used your session for, the hosts `allow` changed,
/// or the page of an action or a tool call.
fn host_of(v: &Value) -> String {
    let event = text(v, "event");
    // An action's `host` was its client's name, before it became `client`.
    let own = text(v, "host").filter(|_| event != Some("action"));
    let listed = v
        .get("hosts")
        .and_then(Value::as_array)
        .map(|h| {
            h.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .filter(|h| !h.is_empty());
    let page = text(v, "url")
        .and_then(|u| url::Url::parse(u).ok())
        .and_then(|u| u.host_str().map(str::to_owned));
    own.map(str::to_owned)
        .or(listed)
        .or(page)
        .unwrap_or_default()
}

impl Event {
    /// The event of `line`, with its full text when `detail`.
    pub fn of(v: &Value, detail: bool) -> Event {
        let s = |key: &str| clean(text(v, key).unwrap_or_default());
        let kind = s("event");
        let what = match kind.as_str() {
            "tool" => s("tool"),
            "action" => format!("{} {}", s("site"), s("action")).trim().to_owned(),
            _ => s("command"),
        };
        let client = match (kind.as_str(), text(v, "client")) {
            (_, Some(c)) => clean(c),
            ("action", None) => clean(text(v, "host").unwrap_or_default()),
            _ => String::new(),
        };
        let mut event = Event {
            at: text(v, "at").and_then(|t| t.parse().ok()),
            what: clip(&what, 80),
            host: clip(&clean(&host_of(v)), 80),
            client: clip(&client, 40),
            outcome: s("outcome"),
            error: s("error"),
            took_ms: v.get("duration_ms").and_then(Value::as_u64),
            pid: v
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|p| u32::try_from(p).ok()),
            text: if detail {
                serde_json::to_string_pretty(&scrub(v)).unwrap_or_default()
            } else {
                String::new()
            },
            hay: String::new(),
            kind,
        };
        event.hay = format!(
            "{} {} {} {} {} {}",
            event.kind, event.what, event.host, event.client, event.outcome, event.error
        )
        .to_lowercase();
        event
    }
}

/// Everything the tabs show, as of `at`.
#[derive(Clone, Default)]
pub struct Snapshot {
    pub at: Option<Timestamp>,
    /// The log's lines, newest first, the newest [`DETAIL_LINES`] with their text.
    pub events: Arc<Vec<Event>>,
    /// Lines of the log that could not be read.
    pub unreadable: usize,
    pub services: services::Data,
    pub sites: sites::Data,
    pub settings: settings::Data,
    pub extension: extension::Data,
    pub catalog: catalog::Data,
    /// What the quick checks of the Health tab found: those that read a file, not a child.
    pub checks: Vec<health::Check>,
}

/// Builds snapshots, remembering the log it read while the file stays as it is.
#[derive(Default)]
pub struct Loader {
    stamp: Option<[Option<(u64, SystemTime)>; 2]>,
    events: Arc<Vec<Event>>,
    unreadable: usize,
    /// The extension is asked every few loads: it is a round trip to another process.
    ext: Vec<services::Ext>,
    ext_age: usize,
    /// Never asks the extension.
    quiet: bool,
    /// The catalog, read again when a file of the user's folder changes.
    catalog: Option<(catalog::Stamp, Arc<catalog::Entries>)>,
}

fn stamp(path: &std::path::Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

impl Loader {
    /// One that leaves asking the extension to the periodic loader: for the reads that follow a
    /// change the person made.
    pub fn quiet() -> Loader {
        Loader {
            quiet: true,
            ext_age: 1,
            ..Loader::default()
        }
    }

    pub fn load(&mut self, env: &Env, now: Timestamp) -> Snapshot {
        let path = env.log();
        let now_stamp = [stamp(&log::older(&path)), stamp(&path)];
        if self.stamp != Some(now_stamp) {
            let all = log::view::read(
                &path,
                &log::view::Filter {
                    limit: 0,
                    ..Default::default()
                },
            );
            let total = all.entries.len();
            // Newest first, and only the newest keep their text.
            self.events = Arc::new(
                all.entries
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(i, v)| Event::of(v, total - i <= DETAIL_LINES))
                    .collect(),
            );
            self.unreadable = all.unreadable;
            self.stamp = Some(now_stamp);
        }
        if self.ext_age == 0 && !self.quiet {
            self.ext = (env.extension)();
        }
        self.ext_age = (self.ext_age + 1) % 5;
        let files = catalog::stamp(&catalog::dir(env));
        if self.catalog.as_ref().is_none_or(|(was, _)| *was != files) {
            self.catalog = Some((files, Arc::new(catalog::read(env))));
        }
        let entries = self
            .catalog
            .as_ref()
            .map(|(_, e)| e.clone())
            .unwrap_or_default();
        let config = ssoxy_core::settings::Config::load(&env.config);
        let sites = sites::load(env, now, &self.events, &config);
        let mut services = services::load(env, now, &self.events, &sites, &self.ext);
        // With the log off the lines of what is running are old: don't show them as current.
        services.log_off = config.as_ref().is_ok_and(|c| !c.log_enabled());
        if services.log_off {
            services.running.clear();
        }
        Snapshot {
            at: Some(now),
            unreadable: self.unreadable,
            services,
            checks: health::quick(env, &sites, &self.events, self.unreadable),
            settings: settings::load(env, &config),
            extension: extension::load(env),
            catalog: catalog::load(entries, &sites.allow, &self.events),
            sites,
            events: self.events.clone(),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A temp folder holding `config` as the config file, which is also the data folder, and an
    /// [`Env`] over it that starts no process: every pid is alive, no extension is connected.
    pub fn env_in(config: &str) -> (tempfile::TempDir, Env) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.jsonc");
        std::fs::write(&file, config).unwrap();
        let env = Env {
            config: file,
            data: dir.path().to_owned(),
            exe: None,
            alive: |_| true,
            // The moment the fixture's running commands began.
            started: |_| "2026-12-10T11:30:00Z".parse().ok(),
            extension: Vec::new,
            browsers: sample_browsers,
            // The time of the fixture's log.
            now: || "2026-12-10T12:00:00Z".parse().unwrap(),
            var: |_| None,
            cli: tests_cli,
        };
        (dir, env)
    }

    /// ssoxy's parser as far as the config reaches: `run` and `mcp` with the flags a site holds.
    pub fn tests_cli() -> clap::Command {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(subcommand)]
            command: Sub,
        }
        #[derive(clap::Subcommand)]
        enum Sub {
            Run {
                #[command(flatten)]
                run: ssoxy_core::config::RunArgs,
                #[arg(long, value_enum)]
                method: Option<ssoxy_core::settings::Method>,
                #[arg(long, value_enum)]
                browser: Option<ssoxy_core::config::Browser>,
                #[arg(long)]
                profile: Option<String>,
                #[arg(long)]
                attach: bool,
            },
            Mcp(ssoxy_core::bridge::McpArgs),
        }
        <Cli as clap::CommandFactory>::command()
    }

    /// Four browsers: Chrome with the user's host (which Brave also reads), Edge not installed,
    /// Brave installed with none, Chromium installed with none.
    fn sample_browsers() -> Vec<ssoxy_extension::BrowserStatus> {
        use ssoxy_extension::{BrowserStatus, HostBrowser, HostManifest};
        let status = |browser, present, manifests| BrowserStatus {
            browser,
            present,
            manifests,
            copy: None,
        };
        vec![
            status(
                HostBrowser::Chrome,
                true,
                vec![HostManifest {
                    system: false,
                    path: "/home/me/.config/google-chrome/NativeMessagingHosts/ssoxy.json".into(),
                    program: Some("/home/me/ssoxy".into()),
                    program_exists: true,
                    shared_with: vec![HostBrowser::Brave],
                    note: None,
                }],
            ),
            status(HostBrowser::Edge, false, Vec::new()),
            status(HostBrowser::Brave, true, Vec::new()),
            status(HostBrowser::Chromium, true, Vec::new()),
        ]
    }

    /// A browser whose manifest, program and copy are said with a terminal's control characters
    /// in them: what the extension tab draws of them must be escaped.
    pub fn hostile_browsers() -> Vec<ssoxy_extension::BrowserStatus> {
        use ssoxy_extension::{BrowserStatus, HostBrowser, HostManifest};
        const BAD: &str = "\u{1b}[2J\u{202e}\u{7}";
        vec![BrowserStatus {
            browser: HostBrowser::Chrome,
            present: true,
            manifests: vec![HostManifest {
                system: false,
                path: format!("/home/{BAD}/ssoxy.json").into(),
                program: Some(format!("/opt/{BAD}/ssoxy").into()),
                program_exists: true,
                shared_with: vec![HostBrowser::Brave],
                note: None,
            }],
            copy: Some(format!("unpacked {BAD}")),
        }]
    }

    /// A log with a command that ended, one that is running, a blocked host and a line with a
    /// cookie-looking field and a token in an address.
    pub const LOG: &str = concat!(
        r#"{"event":"run","at":"2026-12-10T11:50:00Z","command":"run","host":"grafana.example.com","outcome":"done","exit":0,"duration_ms":4200}"#,
        "\n",
        r#"{"event":"run","at":"2026-12-10T11:55:00Z","command":"run","host":"nope.example","outcome":"needs_user","error":"site_not_allowed","exit":1,"duration_ms":30}"#,
        "\n",
        r#"{"event":"tool","at":"2026-12-10T11:58:00Z","tool":"search","client":"claude-code","host":"www.example.com","outcome":"done","duration_ms":900}"#,
        "\n",
        r#"{"event":"web","at":"2026-12-10T11:58:30Z","command":"web fetch","host":"www.example.com","outcome":"failed","error":"timeout","exit":70,"duration_ms":15000,"cookie":"SID=hunter2-cookie-value","detail":"see https://www.example.com/p?token=SECRETQUERY"}"#,
        "\n",
        r#"{"event":"mcp","at":"2026-12-10T11:30:00Z","command":"mcp","host":"mcp.example.com","outcome":"running","pid":4242}"#,
        "\n",
        r#"{"event":"run","at":"2026-12-10T11:40:00Z","command":"run","host":"old.example.com","outcome":"running","pid":4343}"#,
        "\n",
        r#"{"event":"run","at":"2026-12-10T11:40:00Z","command":"run","host":"old.example.com","outcome":"exited","exit":3,"duration_ms":60000}"#,
        "\n",
        r#"{"event":"action","at":"2026-12-10T11:59:00Z","site":"gog","action":"claim_free_games","item":"A game","host":"claude-code","url":"https://www.gog.com/x?code=SECRET","outcome":"done"}"#,
        "\n",
    );

    #[test]
    fn a_line_keeps_what_the_tabs_read_and_loses_what_is_secret() {
        let lines: Vec<Value> = LOG
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let fetch = Event::of(&lines[3], true);
        assert_eq!(fetch.kind, "web");
        assert_eq!(fetch.what, "web fetch");
        assert_eq!(fetch.host, "www.example.com");
        assert!(fetch.is_problem());
        for gone in ["hunter2", "SECRETQUERY"] {
            assert!(!fetch.text.contains(gone), "{}", fetch.text);
        }
        assert!(fetch.text.contains("\"cookie\": \"…\""), "{}", fetch.text);
        assert!(fetch.text.contains("?…"), "{}", fetch.text);
        let action = Event::of(&lines[7], false);
        assert_eq!(action.what, "gog claim_free_games");
        assert_eq!(action.client, "claude-code");
        assert_eq!(action.host, "www.gog.com");
        assert!(action.text.is_empty());
        assert!(!Event::of(&lines[4], false).is_problem());
    }

    #[test]
    fn with_the_log_off_nothing_is_said_to_be_running() {
        let now: Timestamp = "2026-12-10T12:00:00Z".parse().unwrap();
        let running = |config: &str| {
            let (dir, env) = env_in(config);
            std::fs::write(dir.path().join("log.jsonl"), LOG).unwrap();
            let snap = Loader::quiet().load(&env, now);
            (snap.services.log_off, snap.services.running.len())
        };
        // On by default: the fixture's one command that has not ended is running.
        assert_eq!(running("{}"), (false, 1));
        assert_eq!(running(r#"{"log": {"enabled": true}}"#), (false, 1));
        // Off: their lines are not news, and the tab says the log is off.
        assert_eq!(running(r#"{"log": {"enabled": false}}"#), (true, 0));
    }

    #[test]
    fn control_characters_in_a_field_are_escaped() {
        let v: Value = serde_json::json!({"event":"run","command":"a\u{1b}[2Jb","host":"h\u{7}"});
        let e = Event::of(&v, true);
        assert!(!e.what.contains('\u{1b}') && !e.host.contains('\u{7}'));
        assert!(!e.text.contains('\u{1b}'), "{}", e.text);
    }

    /// Not run by default: how long a full log (past 4 MiB, the size at which it is set aside)
    /// takes to read and to filter. `cargo test -p ssoxy-tui --release big_log -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn big_log_timing() {
        let (dir, env) = env_in("{}");
        let line = r#"{"event":"tool","at":"2026-12-10T11:58:00Z","tool":"search","client":"claude-code","host":"www.example.com","outcome":"done","duration_ms":900}"#;
        let n = 8 * 1024 * 1024 / (line.len() + 1);
        std::fs::write(dir.path().join("log.jsonl"), format!("{line}\n").repeat(n)).unwrap();
        let now: Timestamp = "2026-12-10T12:00:00Z".parse().unwrap();
        let mut loader = Loader::default();
        let t = std::time::Instant::now();
        let snap = loader.load(&env, now);
        let first = t.elapsed();
        let t = std::time::Instant::now();
        loader.load(&env, now);
        let again = t.elapsed();
        println!(
            "{n} lines: first read {first:?}, unchanged {again:?}, {} events",
            snap.events.len()
        );
    }
}
