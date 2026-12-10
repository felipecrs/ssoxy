//! `ssoxy hook`: what the agent plugin's hooks run (ADR 0046). A host (Claude Code, GitHub Copilot,
//! VS Code, opencode) starts `ssoxy hook pre-tool-use --host <host>` before each tool call and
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
    /// The page to fetch: a call to fetch more than one is none of the hook's.
    url: Option<Url>,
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
    /// (docs/adr/0046), so this is the filter.
    fn parse(input: &str) -> Option<Call> {
        let v: Value = serde_json::from_str(input).ok()?;
        let tool = ["tool_name", "toolName"]
            .iter()
            .find_map(|k| v.get(k)?.as_str())?;
        let kind = match tool.to_ascii_lowercase().as_str() {
            "webfetch" | "web_fetch" | "fetch_webpage" => Kind::Fetch,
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
        // `urls` is VS Code's: one page is the hook's, several are not.
        let url = match (args.get("url"), args.get("urls")) {
            (Some(Value::String(u)), _) => Some(u.as_str()),
            (_, Some(Value::Array(urls))) if urls.len() == 1 => urls[0].as_str(),
            _ => None,
        };
        let url = url
            .filter(|u| u.len() <= 2048)
            .and_then(|u| Url::parse(u).ok());
        if kind == Kind::Fetch && url.is_none() {
            return None;
        }
        Some(Call {
            tool: tool.to_owned(),
            session: session.to_owned(),
            kind,
            url,
            query: args["query"].as_str().unwrap_or_default().to_owned(),
        })
    }

    /// What the guard remembers the call by: not the URL itself, which may carry a token.
    fn key(&self) -> String {
        let mut h = DefaultHasher::new();
        (
            &self.session,
            self.kind == Kind::Fetch,
            &self.query,
            self.url.as_ref().map(Url::as_str),
        )
            .hash(&mut h);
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
            extension: config.method.is_none_or(|m| m.0 == Method::Extension),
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
                let url = call.url.as_ref().filter(|u| self.fetch && self.knows(u))?;
                let host = url.host_str().unwrap_or_default();
                format!(
                    "ssoxy loads {host} in your own browser, with your session, and {tool} can't. \
                     Run {run}, or call the `fetch` tool of the ssoxy MCP server if this session \
                     has it. If ssoxy can't read the page, call {tool} again with the same URL: \
                     it will go through.",
                    tool = call.tool,
                    run = command("fetch", url.as_str()),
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
                "{reason} If it asks which browser, pick one of {} with `--browser <name>`, or set                  `browser` in the ssoxy config file.",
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
        None => Some(
            ssoxy_extension::connected()
                .iter()
                .map(|c| format!("{:?}", c.browser).to_lowercase())
                .collect::<Vec<_>>(),
        )
        .filter(|names| !names.is_empty()),
    }
}

/// The hook's answer for the call in `input`, when it is to stop it.
pub fn pre_tool_use(host: Host, input: &str) -> Option<String> {
    let call = Call::parse(input)?;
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
        Call::parse(&input.to_string())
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
                (c.kind, c.url.unwrap().as_str()),
                (Kind::Fetch, "https://a.test/x")
            );
        }
        assert!(call(json!({ "tool_name": "Bash", "tool_input": { "command": "ls" } })).is_none());
        // More than one page, or none: not the hook's.
        let many = json!({ "tool_name": "fetch_webpage", "tool_input": { "urls": ["https://a.test/", "https://b.test/"] } });
        assert!(call(many).is_none());
        assert!(call(json!({ "tool_name": "WebFetch", "tool_input": {} })).is_none());
        assert!(Call::parse("not json").is_none());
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
    }
}
