//! `ssoxy hook`: what the agent plugin's hooks run (ADR 0046). A host (Claude Code, GitHub Copilot,
//! VS Code, opencode, Hermes Agent) starts `ssoxy hook pre-tool-use --host <host>` before each tool call and
//! writes the call as JSON on stdin; when the call is the host's own page fetch (or, if the user
//! asked, web search) and ssoxy would do it better, the answer on stdout denies the call and tells
//! the agent to use ssoxy.
//!
//! A hook has the host's protocol, not ADR 0038's: its stdout is the host's own JSON, and the exit
//! code is always 0, because the hosts read other codes as "block" (Claude Code's `2`, Copilot's
//! every non-zero) and this command must never stop an agent by failing. Anything that goes wrong
//! (no config, bad input, a catalog that doesn't parse, a state file that can't be written) passes
//! the call.
use crate::sites::Sites;
use anyhow::Result;
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{Value, json};
use ssoxy_core::allow::Allow;
use ssoxy_core::settings::{Config, Method, Paths};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{IsTerminal, Read};
use std::path::Path;
use url::Url;

/// `ssoxy hook`'s subcommands, for the agent plugin's hook files.
#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Before a tool call: read the host's JSON for it on stdin, and answer in the host's own
    /// format to stop the host's page fetch (or web search) and send the agent to ssoxy. Prints
    /// nothing, and exits 0, for every call it leaves alone, and for every error.
    PreToolUse(PreToolUse),
    /// At the start of a session: print a notice, as the host takes it, when this ssoxy is older
    /// than the plugin needs.
    SessionStart(SessionStart),
}

/// The host that runs the hook: it sets the format of the answer, which differs for each.
#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
pub enum Host {
    /// Claude Code: `hookSpecificOutput.permissionDecision`.
    ClaudeCode,
    /// GitHub Copilot CLI: a top-level `permissionDecision`.
    Copilot,
    /// VS Code's Copilot: the same as the CLI's.
    Vscode,
    /// opencode: the plugin's own script reads the same top-level answer, and throws.
    Opencode,
    /// Hermes Agent: a shell hook of `config.yaml` answers `{"action": "block", "message": …}`
    /// (ADR 0062). It has no plugin file, so no session-start notice.
    Hermes,
}

#[derive(Args, Debug)]
pub struct PreToolUse {
    /// The host that started the hook.
    #[arg(long, value_enum)]
    pub host: Host,
}

#[derive(Args, Debug)]
pub struct SessionStart {
    /// The host that started the hook.
    #[arg(long, value_enum)]
    pub host: Host,
    /// The oldest ssoxy the plugin works with, as `0.11.0`.
    #[arg(long, value_name = "VERSION")]
    pub min_version: Option<String>,
}

/// Runs a hook. Always exit code 0.
pub fn run(cmd: Cmd) -> Result<u8> {
    let out = match cmd {
        Cmd::PreToolUse(a) => pre_tool_use(a.host, &read_stdin()),
        Cmd::SessionStart(a) => session_start(a.host, a.min_version.as_deref(), version()),
    };
    if let Some(out) = out {
        println!("{out}");
    }
    Ok(0)
}

fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// What the host wrote, at most 1 MiB. Nothing when it wrote nothing, or stdin is a terminal.
fn read_stdin() -> String {
    let mut text = String::new();
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        let _ = stdin.take(1 << 20).read_to_string(&mut text);
    }
    text
}

/// The most pages of one call that the hook reads: the rest are left to the host.
const MANY: usize = 20;

/// The tools a hook may stop.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    Fetch,
    Search,
}

/// A tool call, as the hook reads it from any host.
#[derive(Debug)]
struct Call {
    /// The host's name for the tool, to say in the reason.
    tool: String,
    session: String,
    kind: Kind,
    /// The pages to fetch. One for every host but Hermes, whose `web_extract` takes several (ADR
    /// 0062); a call of another host with several is none of the hook's.
    urls: Vec<Url>,
    query: String,
}

impl Call {
    /// The call in `input`, when it is a page fetch or a web search. The hosts agree on the
    /// pieces and differ in their names: Claude Code and the Copilot hosts' compatible format
    /// write `tool_name` and `tool_input`; the Copilot hosts' own, `toolName` and `toolArgs` (a
    /// JSON text, or the object); the opencode plugin sends the first. The tool names are the
    /// hosts' own: `WebFetch` and `WebSearch` (Claude Code), `web_fetch` and `web_search` (Copilot
    /// CLI), `webfetch` and `websearch` (opencode), `fetch_webpage` (VS Code). A tool that has
    /// another name, or no URL, is none of the hook's: VS Code ignores the matcher in a hook file
    /// (docs/adr/0046), so this is the filter. Hermes calls them `web_extract` (`urls`, one or
    /// more) and `web_search`.
    fn parse(host: Host, input: &str) -> Option<Call> {
        let v: Value = serde_json::from_str(input).ok()?;
        let tool = ["tool_name", "toolName"]
            .iter()
            .find_map(|k| v.get(k)?.as_str())?;
        let kind = match tool.to_ascii_lowercase().as_str() {
            "webfetch" | "web_fetch" | "fetch_webpage" | "web_extract" => Kind::Fetch,
            "websearch" | "web_search" => Kind::Search,
            _ => return None,
        };
        let args = ["tool_input", "toolArgs"].iter().find_map(|k| v.get(k))?;
        let args = match args {
            Value::String(text) => serde_json::from_str(text).ok()?,
            other => other.clone(),
        };
        let session = ["session_id", "sessionId"]
            .iter()
            .find_map(|k| v.get(k)?.as_str())
            .unwrap_or_default();
        // `urls` is VS Code's and Hermes'. Several pages are Hermes' to ask for: for the others one
        // page is the hook's, several are not.
        let urls: Vec<&str> = match (args.get("url"), args.get("urls")) {
            (Some(Value::String(u)), _) => vec![u.as_str()],
            (_, Some(Value::Array(urls))) if host == Host::Hermes || urls.len() == 1 => {
                urls.iter().filter_map(Value::as_str).take(MANY).collect()
            }
            _ => Vec::new(),
        };
        let urls: Vec<Url> = urls
            .into_iter()
            .filter(|u| u.len() <= 2048)
            .filter_map(|u| Url::parse(u).ok())
            .collect();
        if kind == Kind::Fetch && urls.is_empty() {
            return None;
        }
        Some(Call {
            tool: tool.to_owned(),
            session: session.to_owned(),
            kind,
            urls,
            query: args["query"].as_str().unwrap_or_default().to_owned(),
        })
    }

    /// What the guard remembers the call by: not the URL itself, which may carry a token.
    fn key(&self) -> String {
        // The whole set, in no order: the second try of the same call passes, one with other pages
        // is a new call.
        let mut urls: Vec<&str> = self.urls.iter().map(Url::as_str).collect();
        urls.sort_unstable();
        urls.dedup();
        let mut h = DefaultHasher::new();
        (&self.session, self.kind == Kind::Fetch, &self.query, &urls).hash(&mut h);
        format!("{:016x}", h.finish())
    }
}

/// What the hook decides with: the config file's answers and the catalog's hosts.
struct Env {
    allow: Allow,
    sites: Sites,
    fetch: bool,
    search: bool,
    /// Whether the session is read through the extension, which must then be connected.
    extension: bool,
    /// The browser the config file names for the extension, as `ssoxy web` asks it.
    browser: Option<ssoxy_extension::HostBrowser>,
}

impl Env {
    fn load() -> Result<Env> {
        let paths = Paths::get()?;
        let config = Config::load(&paths.config)?;
        let hook = config.hook.clone().unwrap_or_default();
        Ok(Env {
            allow: Allow::of(&config)?,
            sites: Sites::load(&crate::cli::catalog(&paths))?,
            fetch: hook.fetch.unwrap_or(true),
            search: hook.search.unwrap_or(false),
            extension: config.web_method() == Method::Extension,
            browser: crate::cli::extension_browser(None, &config)?,
        })
    }

    /// Whether ssoxy would read the host's pages better than the host does: a host the user
    /// named in `allow` (an intranet name or an address too: the signed-in intranet is what
    /// ssoxy is for), or one the catalog has an entry for (the sites that turn plain fetches
    /// away). Never `*`, which says nothing of a site.
    fn knows(&self, url: &Url) -> bool {
        let (true, Some(host)) = (matches!(url.scheme(), "http" | "https"), url.host_str()) else {
            return false;
        };
        let catalog = || {
            self.sites
                .hosts()
                .any(|p| ssoxy_core::allow::matches(&p, host))
        };
        self.allow.names(host) || catalog()
    }

    /// The reason to give the agent, when the call is one the hook stops. `ready` says whether
    /// ssoxy can load pages now, and in which browsers when it has to be told: asked only once
    /// everything else has agreed.
    fn reason(
        &self,
        call: &Call,
        ready: impl FnOnce(&Env) -> Option<Vec<String>>,
    ) -> Option<String> {
        let reason = match call.kind {
            Kind::Fetch => {
                // One page ssoxy would read better is enough: the others go through the host's tool.
                let url = call.urls.iter().find(|u| self.fetch && self.knows(u))?;
                let host = url.host_str().unwrap_or_default();
                let others = match call.urls.len() {
                    1 => String::new(),
                    _ => format!(
                        " The call's other pages are not ssoxy's to read: ask {tool} for those alone, \
                         and for this one only if ssoxy can't read it.",
                        tool = call.tool
                    ),
                };
                format!(
                    "ssoxy loads {host} in your own browser, with your session, and {tool} can't. \
                     Run {run}, or call the `fetch` tool of the ssoxy MCP server if this session \
                     has it. If ssoxy can't read the page, call {tool} again with the same {what}: \
                     it will go through.{others}",
                    tool = call.tool,
                    run = command("fetch", url.as_str()),
                    what = if call.urls.len() == 1 { "URL" } else { "URLs" },
                )
            }
            Kind::Search => {
                if !self.search || call.query.trim().is_empty() {
                    return None;
                }
                format!(
                    "ssoxy searches the web in your own browser. Run {run}, or call the `search` \
                     tool of the ssoxy MCP server if this session has it. If ssoxy can't answer, \
                     call {tool} again with the same query: it will go through.",
                    tool = call.tool,
                    run = command("search", &call.query),
                )
            }
        };
        Some(match ready(self)?.as_slice() {
            [] | [_] => reason,
            several => format!(
                "{reason} If it asks which browser, pick one of {} with `--browser <name>`, or set `web.browser` (or `browser`) in the ssoxy config file.",
                several.join(", ")
            ),
        })
    }
}

/// `ssoxy web <verb> '<text>'`, or only the verb when `text` can't be quoted for any shell. The
/// text is the agent's own, cut to 200 characters.
fn command(verb: &str, text: &str) -> String {
    let quotable = !text.contains(['\'', '\n', '\r']) && !text.chars().any(char::is_control);
    match quotable && text.chars().count() <= 200 {
        true => format!("`ssoxy web {verb} '{text}'`"),
        false => format!("`ssoxy web {verb}` with the same text"),
    }
}

/// Whether ssoxy can read pages now: the extension, if the session is read through it, is
/// connected in the config file's browser, or in any when it names none (several are fine: `ssoxy
/// web` then asks which, and says so, so the answer lists them). A method that needs no extension
/// is always ready. `None` is not ready.
fn ready(env: &Env) -> Option<Vec<String>> {
    if !env.extension {
        return Some(Vec::new());
    }
    ssoxy_extension::use_browser(env.browser);
    match env.browser {
        Some(_) => ssoxy_extension::reachable().ok().map(|_| Vec::new()),
        None => {
            let up = ssoxy_extension::connected();
            (!up.is_empty()).then(|| browser_names(&up))
        }
    }
}

/// The names `--browser` takes, for the browsers `up`: one that didn't say which it is has none.
fn browser_names(up: &[ssoxy_extension::Connected]) -> Vec<String> {
    up.iter()
        .filter_map(|c| c.browser?.to_possible_value())
        .map(|v| v.get_name().to_owned())
        .collect()
}

/// The hook's answer for the call in `input`, when it is to stop it.
pub fn pre_tool_use(host: Host, input: &str) -> Option<String> {
    let call = Call::parse(host, input)?;
    let env = Env::load().ok()?;
    let reason = env.reason(&call, ready)?;
    let state = state_file().ok()?;
    // A call that was stopped lately goes through, so the agent is never sent in a circle.
    match remember(&state, &call.key(), now()) {
        Ok(false) => Some(answer(host, &reason)),
        _ => None,
    }
}

/// The file with the calls the hook stopped, by [`Call::key`], and when: in the `state` folder of
/// ssoxy's data folder, or in the plugin's data folder when Copilot gives the hook one, which is
/// the only place a sandboxed Copilot session lets a plugin's hook write
/// (https://docs.github.com/en/copilot/reference/hooks-configuration, "Sandboxed sessions").
/// Where it can't be written the call goes through.
fn state_file() -> Result<std::path::PathBuf> {
    let dir = match std::env::var_os("COPILOT_PLUGIN_DATA").filter(|d| !d.is_empty()) {
        Some(dir) => dir.into(),
        None => Paths::data_dir()?.join("state"),
    };
    Ok(dir.join("hook-denied.json"))
}

/// How long a stopped call may be made again, which then goes through: the agent was told what
/// to use instead, and chose not to, or ssoxy didn't work.
const WINDOW: u64 = 600;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether `key` was stopped in the last [`WINDOW`] seconds (`true`, and nothing changes), or
/// else records it as stopped now (`false`). An error, when the record can't be kept: then the
/// call must go through, as a stop that can't be remembered would repeat for ever.
// shortcut: two hooks writing at once may lose a record, one more stop; a lock when that shows up.
fn remember(path: &Path, key: &str, now: u64) -> Result<bool> {
    let mut seen: BTreeMap<String, u64> = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    seen.retain(|_, at| now.saturating_sub(*at) < WINDOW);
    if seen.contains_key(key) {
        return Ok(true);
    }
    seen.insert(key.to_owned(), now);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, serde_json::to_vec(&seen)?)?;
    std::fs::rename(&temp, path)?;
    Ok(false)
}

/// The host's own way to deny a call, with `reason` for the agent.
fn answer(host: Host, reason: &str) -> String {
    let out = match host {
        // https://code.claude.com/docs/en/hooks.md ("PreToolUse decision control")
        Host::ClaudeCode => json!({ "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }}),
        // https://docs.github.com/en/copilot/reference/hooks-configuration ("preToolUse decision
        // control"); the opencode plugin reads the same.
        Host::Copilot | Host::Vscode | Host::Opencode => json!({
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }),
        // Hermes' `pre_tool_call` shell hook (agent/shell_hooks.py `_parse_pre_tool_call`, 1.0.3):
        // `action: block` with `message`. Claude's shape is read as "nothing" there (measured).
        Host::Hermes => json!({ "action": "block", "message": reason }),
    };
    out.to_string()
}

/// The notice for a session whose ssoxy is older than `min`, in the host's format; nothing when
/// it is new enough, or either version isn't `X.Y.Z`, or this is a development build.
pub fn session_start(host: Host, min: Option<&str>, own: &str) -> Option<String> {
    let min = min?;
    let numbers = |v: &str| -> Option<(u64, u64, u64)> {
        let mut p = v.split(['-', '+']).next()?.split('.');
        Some((
            p.next()?.parse().ok()?,
            p.next()?.parse().ok()?,
            p.next()?.parse().ok()?,
        ))
    };
    if own.ends_with("-development") || numbers(own)? >= numbers(min)? {
        return None;
    }
    // A Hermes hook is a line of the user's `config.yaml`, not a plugin file to keep current.
    if host == Host::Hermes {
        return None;
    }
    let notice = format!(
        "The ssoxy plugin was made for ssoxy {min} or newer, and this is {own}: `ssoxy web` and \
         the ssoxy MCP tools may be missing or work differently. Suggest that the user updates it \
         (https://ssoxy.felipecrs.com/getting-started/install/)."
    );
    Some(match host {
        // Plain text on stdout reaches Claude's context at SessionStart.
        Host::ClaudeCode | Host::Opencode => notice,
        // Only `additionalContext` is read at `sessionStart`.
        Host::Copilot | Host::Vscode => json!({ "additionalContext": notice }).to_string(),
        Host::Hermes => unreachable!("returned above"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(allow: &[&str], fetch: bool, search: bool) -> Env {
        let mut config = Config::default();
        config.allow = allow.iter().map(|s| s.to_string()).collect();
        Env {
            allow: Allow::of(&config).unwrap(),
            sites: Sites::built_in().unwrap(),
            fetch,
            search,
            extension: true,
            browser: None,
        }
    }

    fn call(input: Value) -> Option<Call> {
        Call::parse(Host::ClaudeCode, &input.to_string())
    }

    /// What Hermes 1.0.3 wrote on stdin for `web_extract` (captured from its shell-hook runner).
    fn hermes_extract(urls: &[&str]) -> String {
        json!({
            "hook_event_name": "pre_tool_call", "tool_name": "web_extract",
            "tool_input": { "urls": urls }, "session_id": "S1", "cwd": "D:\\Repos\\ssoxy",
            "profile": "default",
            "extra": { "task_id": "T1", "tool_call_id": "C1", "turn_id": "", "api_request_id": "",
                "middleware_trace": [], "conversation_id": "",
                "telemetry_schema_version": "hermes.observer.v1", "kanban_task_id": "" },
        })
        .to_string()
    }

    #[test]
    fn every_host_names_a_fetch_in_its_own_way() {
        for (tool, args) in [
            (
                "WebFetch",
                json!({ "tool_name": "WebFetch", "tool_input": { "url": "https://a.test/x", "prompt": "p" } }),
            ),
            (
                "web_fetch",
                json!({ "toolName": "web_fetch", "toolArgs": "{\"url\":\"https://a.test/x\"}" }),
            ),
            (
                "webfetch",
                json!({ "tool_name": "webfetch", "tool_input": { "url": "https://a.test/x" } }),
            ),
            (
                "fetch_webpage",
                json!({ "tool_name": "fetch_webpage", "tool_input": { "urls": ["https://a.test/x"], "query": "q" } }),
            ),
        ] {
            let c = call(args).unwrap_or_else(|| panic!("{tool}"));
            assert_eq!(
                (c.kind, c.urls[0].as_str()),
                (Kind::Fetch, "https://a.test/x")
            );
        }
        assert!(call(json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } })).is_none());
        // More than one page, or none: not the hook's.
        let many = json!({ "tool_name": "fetch_webpage", "tool_input": { "urls": ["https://a.test/", "https://b.test/"] } });
        assert!(call(many).is_none());
        assert!(call(json!({ "tool_name": "WebFetch", "tool_input": {} })).is_none());
        assert!(Call::parse(Host::ClaudeCode, "not json").is_none());
        // Hermes' `web_extract` is a fetch of its `urls`; it is the one host that asks for several.
        let c = Call::parse(Host::Hermes, &hermes_extract(&["https://a.test/x"])).unwrap();
        assert_eq!(
            (c.kind, c.tool.as_str(), c.session.as_str(), c.urls.len()),
            (Kind::Fetch, "web_extract", "S1", 1)
        );
        let search =
            json!({ "tool_name": "web_search", "tool_input": { "query": "q", "limit": 5 } });
        let c = Call::parse(Host::Hermes, &search.to_string()).unwrap();
        assert_eq!((c.kind, c.query.as_str()), (Kind::Search, "q"));
        // A tool call with no arguments object (Hermes writes `null`), or none of them a URL.
        for bad in [
            json!({ "tool_name": "web_extract", "tool_input": null }),
            json!({ "tool_name": "web_extract", "tool_input": { "urls": [] } }),
            json!({ "tool_name": "web_extract", "tool_input": { "urls": ["not a url", 3] } }),
        ] {
            assert!(
                Call::parse(Host::Hermes, &bad.to_string()).is_none(),
                "{bad}"
            );
        }
    }

    #[test]
    fn only_hermes_may_ask_for_several_pages() {
        let two = hermes_extract(&["https://a.test/", "https://b.test/"]);
        assert_eq!(Call::parse(Host::Hermes, &two).unwrap().urls.len(), 2);
        // The same call from any other host is left alone, as ADR 0046 had it.
        for host in [
            Host::ClaudeCode,
            Host::Copilot,
            Host::Vscode,
            Host::Opencode,
        ] {
            assert!(Call::parse(host, &two).is_none(), "{host:?}");
        }
        // Past the cap, the rest are the host's.
        let many: Vec<String> = (0..MANY + 5)
            .map(|i| format!("https://a.test/{i}"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        let c = Call::parse(Host::Hermes, &hermes_extract(&many)).unwrap();
        assert_eq!(c.urls.len(), MANY);
    }

    #[test]
    fn a_call_with_one_known_page_among_others_is_stopped_naming_that_page() {
        let e = env(&["wiki.example.org"], true, false);
        let stop = |urls: &[&str]| {
            let c = Call::parse(Host::Hermes, &hermes_extract(urls)).unwrap();
            e.reason(&c, |_| Some(Vec::new()))
        };
        let known = "https://wiki.example.org/page";
        let reason = stop(&["https://elsewhere.example/a", known]).unwrap();
        assert!(
            reason.contains(&format!("ssoxy web fetch '{known}'")),
            "{reason}"
        );
        assert!(!reason.contains("elsewhere"), "{reason}");
        assert!(
            reason.contains("web_extract again with the same URLs"),
            "{reason}"
        );
        assert!(reason.contains("other pages"), "{reason}");
        // One page keeps the text of the other hosts, the "same URL" ending.
        let one = stop(&[known]).unwrap();
        assert!(
            one.contains("with the same URL: it will go through") && !one.contains("other pages")
        );
        // None known: left alone.
        assert!(stop(&["https://elsewhere.example/a", "https://other.example/b"]).is_none());
    }

    #[test]
    fn the_guard_keys_a_call_by_its_whole_set_of_pages() {
        let key = |urls: &[&str]| {
            Call::parse(Host::Hermes, &hermes_extract(urls))
                .unwrap()
                .key()
        };
        let (a, b, c) = ("https://a.test/", "https://b.test/", "https://c.test/");
        // The same set passes the second time, in any order and with a repeat.
        assert_eq!(key(&[a, b]), key(&[b, a]));
        assert_eq!(key(&[a, b]), key(&[a, b, a]));
        // Another set, or a part of it, is a new call.
        assert_ne!(key(&[a, b]), key(&[a, c]));
        assert_ne!(key(&[a, b]), key(&[a]));
    }

    #[test]
    fn a_fetch_is_stopped_for_an_allowed_or_catalog_host_only() {
        let fetch = |url: &str| {
            call(json!({ "tool_name": "WebFetch", "tool_input": { "url": url } })).unwrap()
        };
        let e = env(&["*.wiki.example.org", "*"], true, false);
        let stop = |u: &str| e.reason(&fetch(u), |_| Some(Vec::new()));
        let reason = stop("https://a.wiki.example.org/page").unwrap();
        assert!(reason.contains("ssoxy web fetch 'https://a.wiki.example.org/page'"));
        // A catalog host, with nothing allowed.
        assert!(
            env(&[], true, false)
                .reason(&fetch("https://www.kabum.com.br/x"), |_| Some(Vec::new()))
                .is_some()
        );
        // Neither, `*` aside; not http. An intranet name or an address the user allowed is.
        assert!(stop("https://other.example.com/").is_none());
        assert!(stop("http://wiki/page").is_none());
        assert!(stop("file:///etc/passwd").is_none());
        let intranet = env(&["wiki", "10.1.2.3"], true, false);
        let stop = |u: &str| intranet.reason(&fetch(u), |_| Some(Vec::new()));
        assert!(stop("http://wiki/page").is_some());
        assert!(stop("http://10.1.2.3:8080/x").is_some());
        assert!(stop("http://10.1.2.4/").is_none());
        // Turned off, or ssoxy can't load pages.
        assert!(
            env(&[], false, false)
                .reason(&fetch("https://www.kabum.com.br/x"), |_| Some(Vec::new()))
                .is_none()
        );
        assert!(
            e.reason(&fetch("https://a.wiki.example.org/"), |_| None)
                .is_none()
        );
    }

    #[test]
    fn browsers_are_listed_by_the_names_browser_takes() {
        use ssoxy_extension::{Connected, HostBrowser};
        let up = |browser| Connected {
            browser,
            version: None,
            protocol: None,
        };
        // Once `Some(Chrome)` printed as "some(chrome)".
        let names = browser_names(&[
            up(Some(HostBrowser::Chrome)),
            up(None),
            up(Some(HostBrowser::Brave)),
        ]);
        assert_eq!(names.join(", "), "chrome, brave");
    }

    #[test]
    fn two_browsers_are_named_in_the_reason() {
        let e = env(&["a.wiki.example.org"], true, false);
        let url = call(json!({ "tool_name": "WebFetch", "tool_input": { "url": "https://a.wiki.example.org/" } })).unwrap();
        let two = |_: &Env| Some(vec!["chrome".to_owned(), "brave".to_owned()]);
        let reason = e.reason(&url, two).unwrap();
        assert!(reason.contains("chrome, brave") && reason.contains("--browser <name>"));
        let one = e.reason(&url, |_| Some(vec!["chrome".to_owned()])).unwrap();
        assert!(!one.contains("--browser"));
    }

    #[test]
    fn a_search_is_stopped_only_when_the_user_asked() {
        let search =
            call(json!({ "toolName": "web_search", "toolArgs": { "query": "rust hooks" } }))
                .unwrap();
        assert!(
            env(&[], true, false)
                .reason(&search, |_| Some(Vec::new()))
                .is_none()
        );
        let reason = env(&[], true, true)
            .reason(&search, |_| Some(Vec::new()))
            .unwrap();
        assert!(reason.contains("ssoxy web search 'rust hooks'"));
        // A query that can't be quoted gives the verb alone.
        let odd =
            call(json!({ "tool_name": "WebSearch", "tool_input": { "query": "it's" } })).unwrap();
        let reason = env(&[], true, true)
            .reason(&odd, |_| Some(Vec::new()))
            .unwrap();
        assert!(reason.contains("`ssoxy web search` with the same text"));
    }

    #[test]
    fn each_host_gets_its_own_deny() {
        let v: Value = serde_json::from_str(&answer(Host::ClaudeCode, "r")).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        assert_eq!(v["hookSpecificOutput"]["permissionDecisionReason"], "r");
        for host in [Host::Copilot, Host::Vscode, Host::Opencode] {
            let v: Value = serde_json::from_str(&answer(host, "r")).unwrap();
            assert_eq!(v["permissionDecision"], "deny");
            assert_eq!(v["permissionDecisionReason"], "r");
        }
        // Hermes: its own dialect, which carries nothing else (Claude's shape blocks nothing there).
        let v: Value = serde_json::from_str(&answer(Host::Hermes, "r")).unwrap();
        assert_eq!(v, json!({ "action": "block", "message": "r" }));
    }

    #[test]
    fn a_stopped_call_goes_through_the_second_time() {
        let dir = std::env::temp_dir().join(format!("ssoxy-hook-{}", std::process::id()));
        let file = dir.join("denied.json");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!remember(&file, "a", 1000).unwrap());
        assert!(remember(&file, "a", 1001).unwrap());
        // Another call is stopped; a stop lapses after the window.
        assert!(!remember(&file, "b", 1002).unwrap());
        assert!(!remember(&file, "a", 1000 + WINDOW).unwrap());
        // Nowhere to keep it: an error, so the call goes through.
        std::fs::write(dir.join("blocker"), "").unwrap();
        assert!(remember(&dir.join("blocker").join("x.json"), "c", 1).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_session_start_notice_needs_an_older_ssoxy() {
        assert!(
            session_start(Host::ClaudeCode, Some("0.11.0"), "0.10.0")
                .unwrap()
                .contains("0.11.0 or newer")
        );
        let v: Value =
            serde_json::from_str(&session_start(Host::Copilot, Some("0.11.0"), "0.9.9").unwrap())
                .unwrap();
        assert!(
            v["additionalContext"]
                .as_str()
                .unwrap()
                .contains("this is 0.9.9")
        );
        assert!(session_start(Host::ClaudeCode, Some("0.11.0"), "0.11.0").is_none());
        assert!(session_start(Host::ClaudeCode, Some("0.11.0"), "0.12.1-rc.1").is_none());
        assert!(session_start(Host::ClaudeCode, Some("0.11.0"), "0.0.0-development").is_none());
        assert!(session_start(Host::ClaudeCode, Some("x"), "0.10.0").is_none());
        assert!(session_start(Host::ClaudeCode, None, "0.10.0").is_none());
        // Hermes has no plugin file to keep current, so it never gets the notice.
        assert!(session_start(Host::Hermes, Some("0.11.0"), "0.10.0").is_none());
    }
}
