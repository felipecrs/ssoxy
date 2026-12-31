//! `status`, `request_access` and `read_log` (ADR 0093): what ssoxy may do, and the one way an
//! agent gets more: it names an address, and the user answers.
use super::{Server, glyph, run};
use crate::act::Acts;
use crate::failure::{Code, Failure};
use crate::sites::Backend;
use crate::tools::{ANSWER_WITHIN, ASK, PROGRESS, Pending, answer_by};
use anyhow::{Context as _, Result};
use rmcp::handler::server::tool::{InputResponses, RequestState, schema_for_output};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResponse, CallToolResult, ElicitResult, ErrorData, InputRequest, InputRequiredResult,
    ProtocolVersion,
};
use rmcp::service::RequestContext;
use rmcp::{RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ssoxy_core::allow::{Allow, NOT_IN_ALLOW, POLL};
use ssoxy_core::ask::Answer;
use ssoxy_core::limits::Limits;
use ssoxy_core::log::view::{self, Entries, Filter};
use ssoxy_core::settings::{Config, Method};
use ssoxy_extension::{Computer, Tell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::time::Instant;
use url::Url;

/// The key of the question in an `input_required` result.
const ALLOW: &str = "allow";
/// What an `action` line says in the page's words, or holds of the user's answer: `ssoxy log`
/// shows it, `read_log` leaves it out.
const PAGE_WORDS: [&str; 4] = ["item", "params", "detail", "cause"];
/// How many entries `read_log` gives when not told, and the most.
const ENTRIES: usize = 10;
const ENTRIES_MAX: usize = 100;
/// The most addresses one question takes: as many sites as the extension's popup lists
/// (`MAX` in wanted.js).
const ACCESS_MAX: usize = 20;
/// How far back `status` looks for refusals, and the most it lists.
const REFUSED_SINCE: &str = "24h";
const REFUSED_MAX: usize = 20;

/// What the control tools ask of the machine, so tests can stand in for it.
pub trait Machine: Send + Sync + 'static {
    /// The browsers whose ssoxy extension answers. Blocking.
    fn extensions(&self) -> Vec<ExtensionAt>;
    /// Why ssoxy can't ask the extension while one is connected: in another browser than the
    /// chosen one, or in several with none chosen. Blocking.
    fn unreachable(&self) -> Option<String> {
        None
    }
    /// [`ssoxy_extension::computer`]. Blocking.
    fn computer(&self) -> Option<Computer> {
        None
    }
    /// [`ssoxy_extension::may_read`]. Blocking.
    fn may_read(&self, url: &Url, tell: Tell) -> Result<Option<usize>>;
    /// [`ssoxy_extension::permitted`]: the same answer, listing nothing in the popup. Blocking.
    fn permitted(&self, url: &Url) -> Result<bool>;
    /// The user's answer in ssoxy's own dialog, which closes after `wait`; `None` when none can
    /// show. Blocking.
    fn dialog(&self, heading: &str, text: &str, wait: Duration) -> Option<Answer>;
    /// [`ssoxy_core::notify::tell`] that the user is needed: a line on stderr, and a desktop
    /// notification when they have those on.
    fn notify(&self, text: &str) {
        ssoxy_core::notify::tell("needs you", text);
    }
}

/// The real extension and dialogs.
pub struct Desktop;

impl Machine for Desktop {
    fn extensions(&self) -> Vec<ExtensionAt> {
        ssoxy_extension::connected()
            .into_iter()
            .map(|c| ExtensionAt {
                browser: c.browser.map(|b| b.kind().name().to_owned()),
                update_to: ssoxy_extension::protocol::update_to(c.version.as_deref()),
                version: c.version,
            })
            .collect()
    }

    fn computer(&self) -> Option<Computer> {
        ssoxy_extension::computer()
    }

    fn unreachable(&self) -> Option<String> {
        ssoxy_extension::reachable().err().map(|e| e.to_string())
    }

    fn may_read(&self, url: &Url, tell: Tell) -> Result<Option<usize>> {
        ssoxy_extension::may_read(url, tell)
    }

    fn permitted(&self, url: &Url) -> Result<bool> {
        ssoxy_extension::permitted(url)
    }

    fn dialog(&self, heading: &str, text: &str, wait: Duration) -> Option<Answer> {
        ssoxy_core::ask::question(&ssoxy_core::ask::Question {
            heading,
            text,
            yes: "Allow",
            no: "Don't allow",
            yes_by_default: false,
            warning: true,
            wait,
            done: || false,
        })
    }
}

/// What the control tools work with.
pub struct Control {
    /// ssoxy's config file, read at each call: the user can change it while the server runs.
    config: PathBuf,
    method: Method,
    machine: Arc<dyn Machine>,
    /// Whether somebody is there to click Allow in the extension.
    attended: bool,
    /// The hosts each open `input_required` question listed, by `requestState`: each is answered
    /// once.
    asked: Mutex<HashMap<String, (Vec<String>, Instant)>>,
    /// When the user was told to click Allow for each host.
    told: Mutex<HashMap<String, Instant>>,
}

impl Control {
    pub fn new(
        config: PathBuf,
        method: Method,
        machine: Arc<dyn Machine>,
        attended: bool,
    ) -> Control {
        Control {
            config,
            method,
            machine,
            attended,
            asked: Mutex::default(),
            told: Mutex::default(),
        }
    }

    fn allow(&self) -> Result<Allow> {
        Allow::of(&Config::load(&self.config)?)
    }

    /// The open questions, without those past their time.
    fn asked(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Vec<String>, Instant)>> {
        let mut asked = self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        asked.retain(|_, (_, at)| at.elapsed() < ANSWER_WITHIN);
        asked
    }

    /// Whether a question waits for the user's answer.
    pub(super) fn waiting(&self) -> bool {
        !self.asked().is_empty()
    }

    fn ask(&self, hosts: Vec<String>) -> String {
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw).expect("the OS random source");
        let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        self.asked().insert(id.clone(), (hosts, Instant::now()));
        id
    }

    /// Whether a host of `pending` is news to the user: one they weren't told of within the five
    /// minutes in which the extension doesn't bring the browser forward again (ADR 0103).
    fn news(&self, pending: &[(Url, String)]) -> bool {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        told.retain(|_, at| at.elapsed() < ANSWER_WITHIN);
        let mut news = false;
        for (_, host) in pending {
            news |= !told.contains_key(host);
            told.entry(host.clone()).or_insert_with(Instant::now);
        }
        news
    }

    /// The hosts asked about as `id`, and when, once.
    fn take(&self, id: &str) -> Option<(Vec<String>, Instant)> {
        self.asked().remove(id)
    }
}

/// An ssoxy extension that is connected.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ExtensionAt {
    /// The browser it runs in, when it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The oldest version this ssoxy works fully with, when the extension is older.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update_to: Option<&'static str>,
}

/// About the address `status` was asked about.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SiteStatus {
    pub host: String,
    /// In `allow`, which the API tools, `ssoxy run`, `request` and `mcp <url>` need.
    pub allowed: bool,
    /// Under `extension`, whether the extension may read the site. A page load in the user's
    /// browser goes by it, whether or not the host is in `allow`; with `render`, ssoxy's own browser
    /// loads pages, with the session for a host in `allow` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_allowed: Option<bool>,
    /// How many cookies the extension has for it. 0: probably not signed in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cookies: Option<usize>,
}

/// What `status` answers.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Status {
    /// ssoxy's version.
    pub version: &'static str,
    /// Where the session comes from: `extension`, `cookies` or `capture`.
    pub method: &'static str,
    /// Under `extension`, the connected extensions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extensions: Option<Vec<ExtensionAt>>,
    /// Under `extension`, what ssoxy sees of the computer the browser runs on: only what it could
    /// measure.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computer: Option<Computer>,
    /// The `allow` list: the hosts that may use the session.
    pub allow: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<SiteStatus>,
    /// What is in the way, each with its fix. Empty: ssoxy sees nothing wrong.
    pub problems: Vec<String>,
    /// What was refused in the last day, newest first: for telling the user what you couldn't
    /// read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refused: Vec<Refused>,
}

/// A call that was refused, the latest one of its kind.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Refused {
    /// When.
    pub at: String,
    /// The MCP tool or the command.
    pub call: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The catalog id of the site, when the call named one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<String>,
    /// Why: `site_not_allowed`, `needs_user` (a check or a sign-in) or `declined` (the user
    /// said no, or nobody could be asked).
    pub error: String,
    /// Whether `host` is in `allow` now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed: Option<bool>,
}

/// What `request_access` answers when the access is there.
#[derive(Debug, Serialize, JsonSchema)]
pub struct Access {
    /// The hosts asked for: each may use the session now.
    pub hosts: Vec<String>,
    /// Those this call added to `allow`: the others were there already.
    pub added: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct StatusArgs {
    /// An http or https address: also say whether ssoxy may use the session there, and what
    /// would make a call about it fail.
    pub url: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct AccessArgs {
    /// An address on each site, such as `https://app.example.com/`: every one you need, in one
    /// question. Access is for each exact host.
    #[schemars(length(min = 1, max = 20))]
    pub urls: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct LogArgs {
    /// Only entries since then: `30m`, `2h`, `7d`, a date or a timestamp.
    pub since: Option<String>,
    /// Only entries about this host.
    pub host: Option<String>,
    /// Only this kind of entry, such as `tool` (MCP calls), `request`, `run` or `allow`.
    pub event: Option<String>,
    /// The most entries: the latest ones that match.
    #[serde(default = "entries")]
    #[schemars(range(min = 1, max = 100))]
    pub limit: usize,
}

fn entries() -> usize {
    ENTRIES
}

fn invalid(message: &str, agent: &str) -> anyhow::Error {
    Failure::new(Code::InvalidInput, message)
        .agent(agent)
        .into()
}

/// An http or https address with a host.
fn address(url: &str) -> Result<(Url, String)> {
    let parsed = Url::parse(url)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"));
    parsed
        .and_then(|u| {
            let host = u.host_str()?.to_owned();
            Some((u, host))
        })
        .ok_or_else(|| {
            invalid(
                "not an http or https address",
                "Pass a whole address, such as https://example.com/.",
            )
        })
}

#[tool_router(router = control_router, vis = "pub(super)")]
impl<B: Acts + 'static> Server<B> {
    #[tool(
        description = "What ssoxy can do here: where the session comes from, whether its browser \
                       extension is connected, which hosts may use the session, what was refused in \
                       the last day, whether the computer is locked, idle or busy, and, for a `url`, \
                       what would make a call about it fail and how to fix it. Ask it after a failure you don't understand, and before you \
                       report what you couldn't read. Changes nothing.",
        annotations(
            title = "ssoxy status",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        ),
        output_schema = schema_for_output::<Status>(),
        // A pulse line.
        icons = glyph(r#"<path d="M3 12h4l2 6 4-12 2 6h6"/>"#)
    )]
    async fn status(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<StatusArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        run(cx, self.status_of(a.url.as_deref()), |_| false).await
    }

    #[tool(
        description = "Ask the user to let ssoxy use their signed-in session on sites. Public \
                       pages load without it, so ask only when a call failed with \
                       `site_not_allowed`, or you need what the user sees signed in or an API \
                       tool. Pass every site you need in one call: it is one question. The user \
                       decides, \
                       in the MCP host or ssoxy's own dialog; you can't grant it. Under the \
                       `extension` method it also waits for them to click Allow in the browser. \
                       Ask once: a no is final.",
        annotations(
            title = "Ask for access",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        ),
        output_schema = schema_for_output::<Access>(),
        // A key.
        icons = glyph(r#"<circle cx="8" cy="15" r="4"/><path d="M11 12l9-9M17 6l3 3"/>"#)
    )]
    async fn request_access(
        &self,
        cx: RequestContext<RoleServer>,
        RequestState(state): RequestState,
        InputResponses(responses): InputResponses,
        Parameters(a): Parameters<AccessArgs>,
    ) -> Result<CallToolResponse, ErrorData> {
        // The hosts a yes would add. None when there is nothing to ask: `access` answers that.
        let missing = (self.control.as_ref())
            .and_then(|c| Some(not_allowed(&c.allow().ok()?, &addresses(&a.urls).ok()?)))
            .unwrap_or_default();
        // A yes counts only for the hosts its question listed, and only once.
        let answered = state
            .and_then(|id| self.control.as_ref()?.take(&id))
            .filter(|(asked, _)| {
                !missing.is_empty() && missing.iter().all(|host| asked.contains(host))
            })
            .and_then(|(_, at)| {
                let v = responses?.remove(ALLOW)?;
                Some((serde_json::from_value::<ElicitResult>(v).ok()?, at))
            })
            .map(|(r, at)| {
                let r = super::from_a_person(r, at)?;
                super::allowed(&r).map(|a| a == crate::tools::Allow::Always)
            });
        // On 2026-07-28 a server asks by answering the call, before the call can turn into a
        // task, which asks nothing (ADR 0108).
        let stateless = cx
            .protocol_version()
            .is_some_and(|v| v >= ProtocolVersion::V_2026_07_28);
        if answered.is_none()
            && !missing.is_empty()
            && !missing.iter().any(|host| self.web.declined(host))
            && stateless
            && super::actions::can_ask(cx.client_capabilities().as_ref())
            && let Some(control) = &self.control
            && let Some(form) = super::allow_form(false)
        {
            let request = serde_json::json!({
                "method": "elicitation/create",
                "params": {
                    "mode": "form",
                    "message": format!("{} {}", heading(&missing), explain(&missing)),
                    "requestedSchema": form,
                },
            });
            let request: InputRequest = serde_json::from_value(request)
                .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
            let id = control.ask(missing);
            let asks = BTreeMap::from([(ALLOW.to_owned(), request)]);
            return Ok(InputRequiredResult::new(Some(asks), Some(id)).into());
        }
        let got = run(cx, self.access(&a.urls, answered), |_| false).await?;
        Ok(got.into())
    }

    #[tool(
        description = "Read ssoxy's local log: the latest commands and tool calls, which hosts \
                       used the session, and how each ended. It holds no queries, page content or \
                       cookies.",
        annotations(
            title = "Read the log",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        ),
        output_schema = schema_for_output::<Entries>(),
        // Lines.
        icons = glyph(r#"<path d="M5 6h14M5 10h14M5 14h10M5 18h7"/>"#)
    )]
    async fn read_log(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<LogArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let call = async {
            let since = a
                .since
                .as_deref()
                .map(|s| view::parse_since(s, jiff::Timestamp::now()))
                .transpose()
                .map_err(|e| invalid(&format!("{e:#}"), "Fix `since` and call again."))?;
            let filter = Filter {
                since,
                events: a.event.into_iter().collect(),
                host: a.host,
                client: None,
                limit: a.limit.clamp(1, ENTRIES_MAX),
            };
            let mut found = view::read(self.acting.log.path(), &filter);
            for entry in found.entries.iter_mut().filter_map(Value::as_object_mut) {
                for key in PAGE_WORDS {
                    entry.remove(key);
                }
            }
            Ok(found)
        };
        run(cx, call, |_| false).await
    }
}

/// The addresses of one question, one per host.
fn addresses(urls: &[String]) -> Result<Vec<(Url, String)>> {
    if urls.is_empty() || urls.len() > ACCESS_MAX {
        return Err(invalid(
            "ask for 1 to 20 sites at a time",
            "Pass `urls`, with at most 20 addresses.",
        ));
    }
    let mut found: Vec<(Url, String)> = Vec::new();
    for url in urls {
        let (url, host) = address(url)?;
        if !ssoxy_core::allow::askable(&host) {
            return Err(invalid(
                "access is asked for exact hosts",
                "Pass an address on each site. A pattern is the user's to add to `allow`.",
            ));
        }
        if !found.iter().any(|(_, h)| *h == host) {
            found.push((url, host));
        }
    }
    Ok(found)
}

/// The hosts among `sites` that `allow` doesn't let in.
fn not_allowed(allow: &Allow, sites: &[(Url, String)]) -> Vec<String> {
    (sites.iter())
        .filter(|(url, _)| allow.check(url).is_err())
        .map(|(_, host)| host.clone())
        .collect()
}

/// The question's first line, and what a yes does. ssoxy's words alone: nothing of the agent's
/// but the hosts, each of them named.
fn heading(hosts: &[String]) -> String {
    match hosts {
        [host] => format!("Let ssoxy use your signed-in session on {host}?"),
        _ => format!(
            "Let ssoxy use your signed-in session on these {} sites?",
            hosts.len()
        ),
    }
}

fn explain(hosts: &[String]) -> String {
    format!(
        "An AI agent asked. Allowing adds {} to `allow` in ssoxy's config: every agent and \
         command can then use your session there, until you take them out with `ssoxy allow \
         remove`.",
        hosts.join(", ")
    )
}

/// The control tools' work.
impl<B: Acts + 'static> Server<B> {
    fn control(&self) -> Result<&Arc<Control>> {
        self.control
            .as_ref()
            .context("ssoxy serves no control tools here")
    }

    async fn status_of(&self, url: Option<&str>) -> Result<Status> {
        let control = self.control()?.clone();
        let url = url.map(address).transpose()?;
        // A site that turns automated browsers away loads only through the extension.
        let user_only = url.as_ref().is_some_and(|(url, _)| {
            (self.web.sites().owner(url)).is_some_and(|s| s.browser == Backend::User)
        });
        let log = self.acting.log.path().to_owned();
        let own = self.web.own_browser();
        in_time(move || report(&control, &log, url, user_only, own)).await
    }

    /// `answered` is what came back for a question asked before this call: `None` when there was
    /// none, and `Some(None)` when it was closed with no answer.
    async fn access(&self, urls: &[String], answered: Option<Option<bool>>) -> Result<Access> {
        let control = self.control()?.clone();
        let sites = addresses(urls)?;
        let added = not_allowed(&control.allow()?, &sites);
        if !added.is_empty() {
            // A no holds for this run: asking until one mis-click would undo it.
            let refused: Vec<String> = (added.iter())
                .filter(|host| self.web.declined(host))
                .cloned()
                .collect();
            if !refused.is_empty() {
                return Err(said_no(&refused));
            }
            let said = match answered {
                Some(said) => said,
                None => self.ask_access(&control, &added).await?,
            };
            let Some(yes) = said else {
                return Err(unanswered(&added));
            };
            if !yes {
                self.web.decline(&added);
                return Err(said_no(&added));
            }
            for host in &added {
                self.web.allow_for_good(host).await?;
            }
        }
        if control.method == Method::Extension {
            (self.wait_for_clicks(&control, &sites).await)
                .context("every host asked for is in `allow`")?;
        }
        let hosts = sites.into_iter().map(|(_, host)| host).collect();
        Ok(Access { hosts, added })
    }

    /// The user's answer: through the MCP host when it can ask, else in ssoxy's dialog. `None`
    /// when none came in the call's time (ADR 0091), which is no "no". With neither way to ask,
    /// the failure says what the user can run.
    async fn ask_access(&self, control: &Arc<Control>, hosts: &[String]) -> Result<Option<bool>> {
        let (heading, text) = (heading(hosts), explain(hosts));
        let _pending = Pending::new(Code::SiteNotAllowed);
        if let Ok(ask) = ASK.try_with(Arc::clone) {
            let question = format!("{heading} {text}");
            let said = ask.allow(&question, false);
            let said = match answer_by() {
                Some(at) => tokio::time::timeout_at(at, said).await.ok().flatten(),
                None => said.await,
            };
            return Ok(said.map(|a| a == crate::tools::Allow::Always));
        }
        let machine = control.machine.clone();
        let wait = answer_by().map_or(ANSWER_WITHIN, |at| {
            at.saturating_duration_since(tokio::time::Instant::now())
        });
        let said = tokio::task::spawn_blocking(move || machine.dialog(&heading, &text, wait))
            .await
            .context("asking in a dialog")?;
        let said = said.ok_or_else(|| -> anyhow::Error {
            let (list, file) = (hosts.join(", "), control.config.display());
            let message =
                format!("{list} {NOT_IN_ALLOW} {file}, so ssoxy won't use your session there");
            Failure::new(Code::SiteNotAllowed, message)
                .host(&hosts[0])
                .agent("Ask the user (see `user`); don't change ssoxy's config yourself.")
                .user(format!(
                    "should ssoxy use your browser session for {list}? If so, run `ssoxy allow \
                     add {}`",
                    hosts.join(" ")
                ))
                .into()
        })?;
        Ok(match said {
            Answer::Yes => Some(true),
            Answer::No => Some(false),
            Answer::Unanswered => None,
        })
    }

    /// Waits for the clicks the extension needs, which only the user can give.
    async fn wait_for_clicks(&self, control: &Arc<Control>, sites: &[(Url, String)]) -> Result<()> {
        // A refused look lists its host in the popup, which reads the list when it opens: look at
        // every site before the look that opens it.
        let mut pending = Vec::new();
        for (url, host) in sites {
            if may_read(control, url, Tell::Badge).await?.is_none() {
                pending.push((url.clone(), host.clone()));
            }
        }
        let Some((first, host)) = pending.first().cloned() else {
            return Ok(());
        };
        let names = |pending: &[(Url, String)]| {
            let hosts: Vec<&str> = pending.iter().map(|(_, h)| h.as_str()).collect();
            hosts.join(", ")
        };
        let cant = |why: &str, pending: &[(Url, String)]| -> anyhow::Error {
            let list = names(pending);
            Failure::new(
                Code::SiteNotAllowed,
                format!("the ssoxy extension {why}: {list}"),
            )
            .host(&pending[0].1)
            .agent("Ask the user (see `user`), then call `request_access` again.")
            .user(format!(
                "click the ssoxy extension icon and click \"Allow\" for {list} under \
                 \"Requested by ssoxy\""
            ))
            .into()
        };
        // The popup opens by itself, with the browser brought forward for somebody who is there to
        // click (ADR 0103).
        let here = control.attended || ASK.try_with(|_| ()).is_ok();
        let tell = if here { Tell::Front } else { Tell::Popup };
        may_read(control, &first, tell).await?;
        // Once: an agent that calls again doesn't tell them again.
        if here && control.news(&pending) {
            // What brought the browser forward: nothing else may be on screen to say (ADR 0103).
            control.machine.notify(&format!(
                "Click Allow for {} in the ssoxy extension, in your browser.",
                names(&pending)
            ));
        }
        if !here {
            return Err(cant(
                "isn't allowed there, and nobody is here to click",
                &pending,
            ));
        }
        // The call answers before its host gives it up (ADR 0091).
        let full = tokio::time::Instant::now() + ANSWER_WITHIN;
        let deadline = answer_by().map_or(full, |at| full.min(at));
        let _pending = Pending::new(Code::SiteNotAllowed);
        let _wait = ssoxy_core::log::wait(ssoxy_core::log::WaitFor::Allow, &host);
        while tokio::time::Instant::now() < deadline {
            let _ = PROGRESS.try_with(|p| {
                p(&format!(
                    "Waiting for the user to click Allow for {} in the ssoxy extension",
                    names(&pending)
                ));
            });
            tokio::time::sleep(POLL).await;
            let mut left = Vec::new();
            for (url, host) in pending {
                if may_read(control, &url, Tell::Badge).await?.is_none() {
                    left.push((url, host));
                }
            }
            pending = left;
            if pending.is_empty() {
                return Ok(());
            }
        }
        let why = match deadline < full {
            true => "isn't allowed there yet",
            false => "wasn't allowed there in time",
        };
        Err(cant(why, &pending))
    }
}

/// The user said no to `hosts`, now or earlier in this run.
fn said_no(hosts: &[String]) -> anyhow::Error {
    let list = hosts.join(", ");
    let message = format!("the user didn't say yes to {list}, so nothing changed");
    Failure::new(Code::Declined, message)
        .host(&hosts[0])
        .agent("Don't ask for these again: use other sources, or go on without them.")
        .into()
}

/// Nobody answered in the call's time. The question is gone, and the next call asks again.
fn unanswered(hosts: &[String]) -> anyhow::Error {
    let list = hosts.join(", ");
    let message = format!("the user hasn't answered about {list} yet, so nothing changed");
    Failure::new(Code::SiteNotAllowed, message)
        .host(&hosts[0])
        .agent(
            "Tell the user (see `user`). Call `request_access` again once they can answer: it asks \
             them again. A session with nobody at it declines by itself.",
        )
        .user(format!(
            "should ssoxy use your browser session for {list}? Answer ssoxy's question when the \
             agent asks again, or run `ssoxy allow add {}`",
            hosts.join(" ")
        ))
        .into()
}

/// [`Machine::may_read`] off the async runtime.
async fn may_read(control: &Arc<Control>, url: &Url, tell: Tell) -> Result<Option<usize>> {
    let (machine, url) = (control.machine.clone(), url.clone());
    in_time(move || machine.may_read(&url, tell)).await
}

/// How long an exchange with the extension that starts as the call's time ends may still take.
const LAST_LOOK: Duration = Duration::from_secs(5);

/// `work` with the extension, off the async runtime. An exchange waits up to a minute by itself,
/// so it is given up on when the call's time ends (ADR 0091).
async fn in_time<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let work = tokio::task::spawn_blocking(work);
    let done = match answer_by() {
        Some(at) => {
            let left = at.saturating_duration_since(tokio::time::Instant::now());
            tokio::time::timeout(left.max(LAST_LOOK), work)
                .await
                .map_err(|_| {
                    let message = "the ssoxy extension didn't answer in time";
                    Failure::new(Code::ExtensionNotConnected, message).user(
                        "click the ssoxy extension's icon in your browser, which reconnects it",
                    )
                })?
        }
        None => work.await,
    };
    done.context("asking the extension")?
}

/// The refusals in the log at `path` since `REFUSED_SINCE`: the latest of each call, host and
/// reason, newest first.
fn refused(path: &Path, allow: &Allow) -> Result<Vec<Refused>> {
    let filter = Filter {
        since: Some(view::parse_since(REFUSED_SINCE, jiff::Timestamp::now())?),
        events: Vec::new(),
        host: None,
        client: None,
        limit: 0,
    };
    let mut found: Vec<Refused> = Vec::new();
    for entry in view::read(path, &filter).entries.iter().rev() {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
        if !matches!(
            entry.get("outcome").and_then(Value::as_str),
            Some("needs_user" | "declined")
        ) {
            continue;
        }
        let (Some(call), Some(error)) = (text("tool").or_else(|| text("command")), text("error"))
        else {
            continue;
        };
        let (host, site) = (text("host"), text("site"));
        let same =
            |r: &Refused| (&r.call, &r.host, &r.site, &r.error) == (&call, &host, &site, &error);
        if found.len() == REFUSED_MAX || found.iter().any(same) {
            continue;
        }
        found.push(Refused {
            at: text("at").unwrap_or_default(),
            allowed: host.as_deref().map(|h| allow.allows(h)),
            call,
            host,
            site,
            error,
        });
    }
    Ok(found)
}

/// `status`'s answer, with what the log at `log` says was refused. Blocking.
fn report(
    control: &Control,
    log: &Path,
    url: Option<(Url, String)>,
    user_only: bool,
    own_browser: bool,
) -> Result<Status> {
    let config = Config::load(&control.config)?;
    let (allow, limits) = (Allow::of(&config)?, Limits::of(&config));
    let extension = control.method == Method::Extension;
    let extensions = extension.then(|| control.machine.extensions());
    let mut problems = Vec::new();
    if let Some(up) = &extensions {
        if up.is_empty() {
            problems.push(
                "The ssoxy extension isn't connected: the user should start the browser, or run \
                 `ssoxy setup` for the steps. While the browser is only closed, what is public \
                 still loads, without their session: with `fetch` and the searches (not with \
                 `web.quiet` off, `web.render` or a proxy) and `download`."
                    .to_owned(),
            );
        }
        if !up.is_empty()
            && let Some(why) = control.machine.unreachable()
        {
            problems.push(format!(
                "ssoxy can't ask the extension it would read through: {}.",
                why.trim_end_matches('.')
            ));
        }
        // The extension is what is behind, and a store copy can't move before its review passes.
        for old in up.iter().filter_map(|e| e.update_to) {
            problems.push(format!(
                "The browser extension, not ssoxy {}, is older than {old}. A store copy updates by \
                 itself after the store's review; an unpacked one needs `ssoxy setup --unpacked` \
                 and a reload.",
                env!("CARGO_PKG_VERSION")
            ));
        }
    }
    // Only the host of a connected extension can say.
    let computer =
        (extensions.as_ref().filter(|e| !e.is_empty())).and_then(|_| control.machine.computer());
    if let Some(seen) = computer.filter(|c| c.away() || c.busy())
        && let Some(said) = seen.notable()
    {
        let fix = match seen.away() {
            true => {
                "Nobody seems to be at the computer: if a page doesn't load, tell the user and \
                 wait for them rather than trying again."
            }
            false => "Load fewer pages at once, or wait until the computer is less busy.",
        };
        problems.push(format!("What ssoxy sees: {said}. {fix}"));
    }
    let site = url.map(|(url, host)| {
        let allowed = allow.check(&url).is_ok();
        // A page load in the user's browser goes by the browser's own permission, in `allow` or not,
        // so the extension is asked about any address, and lists no refusal for it (ADR 0093).
        let mut asked = Ok((None, None));
        if extension && extensions.as_ref().is_some_and(|e| !e.is_empty()) {
            asked = control.machine.permitted(&url).and_then(|may| {
                let cookies = match may {
                    true => control.machine.may_read(&url, Tell::Badge)?,
                    false => None,
                };
                Ok((Some(may), cookies))
            });
        }
        let (extension_allowed, cookies) = *asked.as_ref().unwrap_or(&(None, None));
        if !allowed {
            let pages = match extension_allowed {
                Some(true) if !own_browser => {
                    "The extension may read it, so `fetch` loads it with the user's session \
                     already: ask with `request_access` only if you need one of those."
                }
                _ => {
                    "Public pages load without it, so ask with `request_access` only if you need \
                     one of those or the signed-in page."
                }
            };
            problems.push(format!(
                "{host} isn't in `allow`: the API tools, `ssoxy run`, `request` and `mcp <url>` \
                 refuse it. {pages}"
            ));
        }
        // A page load is a `GET`.
        if let Err(refused) = limits.check("GET", &url) {
            problems.push(refused.to_string());
        }
        if user_only && !extension {
            problems.push(format!(
                "{host} loads only in the user's own browser, which needs the `extension` method."
            ));
        }
        if let Err(e) = asked {
            problems.push(format!("{e:#}"));
        }
        if allowed && extension_allowed == Some(false) {
            problems.push(format!(
                "The extension isn't allowed on {host}, so pages load there without the session: \
                 `request_access` opens its popup for the user to click Allow."
            ));
        }
        if cookies == Some(0) {
            problems.push(format!(
                "The browser has no cookies for {host}: the user may need to sign in there."
            ));
        }
        SiteStatus {
            host,
            allowed,
            extension_allowed,
            cookies,
        }
    });
    Ok(Status {
        version: env!("CARGO_PKG_VERSION"),
        method: control.method.id(),
        extensions,
        computer,
        allow: allow.patterns().to_vec(),
        site,
        problems,
        refused: refused(log, &allow)?,
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::mcp::tests::TestHost;
    use crate::tools::actions::Acting;
    use crate::tools::{CALL, Call};
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A connected extension that allows once the user has clicked, which they do as soon as the
    /// popup opens if `clicks`; no dialog ever shows.
    #[derive(Default)]
    struct Browser {
        clicks: bool,
        clicked: AtomicBool,
        looks: Mutex<Vec<Tell>>,
        /// What its dialog answers; `None`: no dialog can show.
        dialog: Option<Answer>,
        said: Mutex<Vec<String>>,
        computer: Option<Computer>,
        /// No extension is connected: the browser is closed.
        gone: bool,
        /// The extension ssoxy would ask isn't the one connected.
        elsewhere: bool,
    }

    impl Machine for Browser {
        fn unreachable(&self) -> Option<String> {
            let why = "the ssoxy extension is connected in Edge, not in Chrome";
            self.elsewhere.then(|| why.to_owned())
        }

        fn extensions(&self) -> Vec<ExtensionAt> {
            if self.gone {
                return Vec::new();
            }
            vec![ExtensionAt {
                browser: Some("Chrome".to_owned()),
                version: None,
                update_to: None,
            }]
        }

        fn computer(&self) -> Option<Computer> {
            self.computer
        }

        fn may_read(&self, _: &Url, tell: Tell) -> Result<Option<usize>> {
            self.looks.lock().unwrap().push(tell);
            let found = self.clicked.load(Ordering::SeqCst).then_some(2);
            if tell != Tell::Badge && self.clicks {
                self.clicked.store(true, Ordering::SeqCst);
            }
            Ok(found)
        }

        fn permitted(&self, _: &Url) -> Result<bool> {
            Ok(self.clicked.load(Ordering::SeqCst))
        }

        fn dialog(&self, _: &str, _: &str, wait: Duration) -> Option<Answer> {
            assert!(wait <= ssoxy_core::allow::CALL_WITHIN, "{wait:?}");
            self.dialog
        }

        fn notify(&self, text: &str) {
            self.said.lock().unwrap().push(text.to_owned());
        }
    }

    /// Control tools for a test that only lists them.
    pub(in crate::mcp) fn unused() -> Control {
        let config = std::env::temp_dir().join("ssoxy-unused-config.jsonc");
        Control::new(config, Method::Cookies, Arc::new(Browser::default()), false)
    }

    struct Setup {
        host: TestHost,
        /// What was written into `allow`.
        saved: Arc<Mutex<Vec<String>>>,
        _dir: tempfile::TempDir,
    }

    /// A server whose config allows `a.test`, for a 2026-07-28 host with `capabilities`.
    fn setup(method: Method, browser: Arc<Browser>, capabilities: Value) -> Setup {
        setup_on(
            crate::tools::tests::web(Vec::new()),
            method,
            browser,
            capabilities,
        )
    }

    fn setup_on(
        web: crate::tools::Web<crate::tools::tests::Fake>,
        method: Method,
        browser: Arc<Browser>,
        capabilities: Value,
    ) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.jsonc");
        std::fs::write(&config, r#"{ "allow": ["a.test"] }"#).unwrap();
        let saved = Arc::new(Mutex::new(Vec::new()));
        let save = saved.clone();
        let web = web.saving_allow(Arc::new(move |host: &str| {
            save.lock().unwrap().push(host.to_owned());
            Ok(())
        }));
        let control = Control::new(config, method, browser, true);
        let log = dir.path().join("log.jsonl");
        let server = Server::new(web, Acting::new(log)).with_control(control);
        Setup {
            host: TestHost::current(server, capabilities),
            saved,
            _dir: dir,
        }
    }

    fn form() -> Value {
        json!({ "elicitation": { "form": {} } })
    }

    fn cookies(capabilities: Value) -> Setup {
        setup(Method::Cookies, Arc::default(), capabilities)
    }

    fn access(urls: &[&str]) -> Value {
        json!({ "name": "request_access", "arguments": { "urls": urls } })
    }

    /// `access(urls)` again, with the user's `action` on the question `state`.
    fn answered(urls: &[&str], state: &Value, action: &str) -> Value {
        let mut call = access(urls);
        call["requestState"] = state.clone();
        let content = json!({ "answer": "always" });
        call["inputResponses"] = json!({ "allow": { "action": action, "content": content } });
        call
    }

    #[tokio::test]
    async fn only_the_users_yes_allows_the_hosts_it_listed_and_only_once() {
        let mut s = cookies(form());
        // Two new hosts, one twice, and one that is in `allow` already.
        let urls = [
            "https://new.test/page",
            "https://a.test/",
            "https://two.test/",
            "https://new.test/other",
        ];
        let asked = s.host.ask("tools/call", access(&urls)).await;
        assert_eq!(asked["resultType"], "input_required", "{asked}");
        let question = &asked["inputRequests"]["allow"]["params"];
        let message = question["message"].as_str().unwrap();
        assert!(message.contains("these 2 sites"), "{message}");
        assert!(message.contains("new.test, two.test"), "{message}");
        assert!(s.saved.lock().unwrap().is_empty(), "asking allows nothing");
        let state = asked["requestState"].clone();

        // A yes is no yes for a host the question didn't list.
        let more = ["https://new.test/", "https://other.test/"];
        let more = s.host.ask("tools/call", answered(&more, &state, "accept"));
        let more = more.await;
        assert_eq!(more["resultType"], "input_required", "{more}");
        // The state was spent on that try.
        let spent = answered(&urls, &state, "accept");
        let spent = s.host.ask("tools/call", spent).await;
        assert_eq!(spent["resultType"], "input_required", "{spent}");
        assert!(s.saved.lock().unwrap().is_empty());

        let yes = answered(&urls, &spent["requestState"], "accept");
        let got = s.host.ask("tools/call", yes).await;
        assert_eq!(
            got["structuredContent"],
            json!({
                "hosts": ["new.test", "a.test", "two.test"],
                "added": ["new.test", "two.test"],
            }),
            "{got}"
        );
        assert_eq!(*s.saved.lock().unwrap(), ["new.test", "two.test"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_no_changes_nothing() {
        let mut s = cookies(form());
        let urls = ["https://new.test/"];
        // A headless session declines at once, with nobody there: that is not the user's no.
        let asked = s.host.ask("tools/call", access(&urls)).await;
        let at_once = answered(&urls, &asked["requestState"], "decline");
        let got = s.host.ask("tools/call", at_once).await;
        assert_eq!(
            got["structuredContent"]["error"]["code"], "site_not_allowed",
            "{got}"
        );
        // So the next call asks again, and a person's decline is a no.
        let asked = s.host.ask("tools/call", access(&urls)).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let no = answered(&urls, &asked["requestState"], "decline");
        let got = s.host.ask("tools/call", no).await;
        assert_eq!(
            got["structuredContent"]["error"]["code"], "declined",
            "{got}"
        );
        // The no holds: the next call asks nobody.
        let again = s.host.ask("tools/call", access(&urls)).await;
        assert_eq!(
            again["structuredContent"]["error"]["code"], "declined",
            "{again}"
        );
        assert!(s.saved.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_host_that_cant_ask_names_the_command_and_status_lists_the_refusal() {
        let mut s = cookies(json!({}));
        let call = access(&["https://new.test/"]);
        let got = s.host.ask("tools/call", call).await;
        let error = &got["structuredContent"]["error"];
        assert_eq!(error["code"], "site_not_allowed", "{got}");
        let user = error["user"].as_str().unwrap();
        assert!(user.contains("ssoxy allow add new.test"), "{user}");
        assert!(s.saved.lock().unwrap().is_empty());

        let call = json!({ "name": "status", "arguments": {} });
        let status = s.host.ask("tools/call", call).await;
        let refused = &status["structuredContent"]["refused"];
        assert_eq!(refused[0]["call"], "request_access", "{status}");
        assert_eq!(refused[0]["host"], "new.test", "{status}");
        assert_eq!(refused[0]["error"], "site_not_allowed", "{status}");
        assert_eq!(refused[0]["allowed"], false, "{status}");

        let pattern = access(&["https://*.new.test/"]);
        let pattern = s.host.ask("tools/call", pattern).await;
        let code = &pattern["structuredContent"]["error"]["code"];
        assert_eq!(code, "invalid_input", "{pattern}");
    }

    #[tokio::test]
    async fn access_waits_for_the_click_in_the_extension() {
        let browser = Arc::new(Browser {
            clicks: true,
            ..Browser::default()
        });
        let mut s = setup(Method::Extension, browser.clone(), form());
        let got = s.host.ask("tools/call", access(&["https://a.test/"])).await;
        assert_eq!(
            got["structuredContent"],
            json!({ "hosts": ["a.test"], "added": [] }),
            "{got}"
        );
        // A look that lists the site, the one that brings the browser forward with its popup, then
        // quiet ones.
        let looks = [Tell::Badge, Tell::Front, Tell::Badge];
        assert_eq!(*browser.looks.lock().unwrap(), looks);
        // The browser never comes forward with nothing to say why (ADR 0103).
        let said = browser.said.lock().unwrap().clone();
        assert!(said.len() == 1 && said[0].contains("a.test"), "{said:?}");
    }

    /// A page load goes by the extension's permission, so `status` says what it is for a host that
    /// isn't in `allow` too, without the look that lists a refused host in the popup.
    #[tokio::test]
    async fn status_reports_the_extensions_permission_for_a_host_that_isnt_in_allow() {
        let browser = Arc::new(Browser {
            clicked: true.into(),
            ..Browser::default()
        });
        let web = crate::tools::tests::web_with(crate::browser::Via::User, Default::default());
        let mut s = setup_on(web, Method::Extension, browser.clone(), form());
        let call = json!({ "name": "status", "arguments": { "url": "https://new.test/" } });
        let got = s.host.ask("tools/call", call.clone()).await;
        let got = &got["structuredContent"];
        assert_eq!(
            got["site"],
            json!({ "host": "new.test", "allowed": false, "extension_allowed": true, "cookies": 2 }),
            "{got}"
        );
        let problems = got["problems"].to_string();
        assert!(
            problems.contains("with the user's session already"),
            "{problems}"
        );
        assert!(!problems.contains("signed-in page"), "{problems}");

        // With `render`, as in `setup`, ssoxy's own browser loads the page, with no session.
        let mut own = setup(Method::Extension, browser.clone(), form());
        let got = own.host.ask("tools/call", call.clone()).await;
        let problems = got["structuredContent"]["problems"].to_string();
        assert!(!problems.contains("session already"), "{problems}");
        assert!(problems.contains("signed-in page"), "{problems}");

        // Not permitted: it says so, and nothing lists the host in the popup.
        browser.clicked.store(false, Ordering::SeqCst);
        browser.looks.lock().unwrap().clear();
        let got = s.host.ask("tools/call", call).await;
        let got = &got["structuredContent"];
        assert_eq!(
            got["site"],
            json!({ "host": "new.test", "allowed": false, "extension_allowed": false }),
            "{got}"
        );
        assert!(browser.looks.lock().unwrap().is_empty());
        assert!(
            got["problems"].to_string().contains("signed-in page"),
            "{got}"
        );
    }

    /// ADR 0106: what still works with no browser.
    #[tokio::test]
    async fn status_says_that_public_pages_load_with_the_browser_closed() {
        let browser = Arc::new(Browser {
            gone: true,
            ..Browser::default()
        });
        let mut s = setup(Method::Extension, browser, json!({}));
        let call = json!({ "name": "status", "arguments": {} });
        let got = s.host.ask("tools/call", call).await;
        let problems = got["structuredContent"]["problems"].to_string();
        assert!(problems.contains("without their session"), "{problems}");

        // Another browser than the chosen one is a problem too.
        let browser = Arc::new(Browser {
            elsewhere: true,
            ..Browser::default()
        });
        let mut s = setup(Method::Extension, browser, json!({}));
        let call = json!({ "name": "status", "arguments": {} });
        let got = s.host.ask("tools/call", call).await;
        let problems = got["structuredContent"]["problems"].to_string();
        assert!(problems.contains("not in Chrome."), "{problems}");
    }

    #[tokio::test]
    async fn an_unanswered_dialog_is_no_no() {
        for (answer, code) in [
            (Answer::Unanswered, "site_not_allowed"),
            (Answer::No, "declined"),
        ] {
            let browser = Arc::new(Browser {
                dialog: Some(answer),
                ..Browser::default()
            });
            let mut s = setup(Method::Cookies, browser, json!({}));
            let call = access(&["https://new.test/"]);
            let got = s.host.ask("tools/call", call).await;
            assert_eq!(got["structuredContent"]["error"]["code"], code, "{got}");
            assert!(s.saved.lock().unwrap().is_empty());
        }
    }

    /// The call answers before its host gives it up, with the click still to make (ADR 0091).
    /// Without [`TestHost`], which gives any call ten seconds.
    #[tokio::test(start_paused = true)]
    async fn a_click_that_never_comes_is_left_before_the_host_gives_up() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.jsonc");
        std::fs::write(&config, r#"{ "allow": ["a.test"] }"#).unwrap();
        let browser = Arc::<Browser>::default();
        let control = Control::new(config, Method::Extension, browser.clone(), true);
        let web = crate::tools::tests::web(Vec::new());
        let server = Server::new(web, Acting::new(dir.path().join("log.jsonl")));
        let server = server.with_control(control);
        let urls = ["https://a.test/".to_owned()];
        let call = Call::answering_within(Some(ssoxy_core::allow::CALL_WITHIN));
        let started = tokio::time::Instant::now();
        let got = CALL.scope(call, server.access(&urls, None)).await;
        let waited = started.elapsed();
        assert!(waited >= ssoxy_core::allow::CALL_WITHIN, "{waited:?}");
        assert!(waited < Duration::from_secs(60), "{waited:?}");
        let e = format!("{:#}", got.expect_err("refused"));
        assert!(e.contains("isn't allowed there yet"), "{e}");

        // An agent that calls again doesn't have them told again, until five minutes are over.
        for (after, told) in [(Duration::ZERO, 1), (ANSWER_WITHIN, 2)] {
            tokio::time::sleep(after).await;
            let call = Call::answering_within(Some(ssoxy_core::allow::CALL_WITHIN));
            let again = CALL.scope(call, server.access(&urls, None)).await;
            assert!(again.is_err());
            assert_eq!(browser.said.lock().unwrap().len(), told);
        }
    }

    #[tokio::test]
    async fn an_extension_that_doesnt_answer_is_not_waited_past_the_call() {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let call = Call::answering_within(Some(Duration::ZERO));
        let started = std::time::Instant::now();
        let work = move || held.recv().context("held");
        let got = CALL.scope(call, in_time(work)).await;
        assert!(started.elapsed() < Duration::from_secs(30));
        let e = format!("{:#}", got.expect_err("given up on"));
        assert!(e.contains("didn't answer in time"), "{e}");
        drop(release);
    }

    #[tokio::test]
    async fn status_says_why_a_site_would_fail() {
        let mut s = cookies(json!({}));
        let call = json!({ "name": "status", "arguments": { "url": "https://new.test/" } });
        let got = s.host.ask("tools/call", call).await;
        let got = &got["structuredContent"];
        assert_eq!(got["method"], "cookies", "{got}");
        assert_eq!(got["allow"], json!(["a.test"]));
        assert_eq!(got["site"], json!({ "host": "new.test", "allowed": false }));
        let problems = got["problems"].to_string();
        assert!(problems.contains("request_access"), "{problems}");
        assert!(!problems.contains("not_permitted"), "{problems}");

        let limits = r#"{ "allow": ["a.test"], "limits": { "a.test": { "paths": ["/ok"] } } }"#;
        std::fs::write(s._dir.path().join("config.jsonc"), limits).unwrap();
        let call = json!({ "name": "status", "arguments": { "url": "https://a.test/other" } });
        let got = s.host.ask("tools/call", call).await;
        let problems = got["structuredContent"]["problems"].to_string();
        assert!(problems.contains("not_permitted"), "{problems}");
    }

    /// What the host sees of the computer (ADR 0107) is in the answer, and what stands in the way
    /// of a page load is a problem: an idle user alone is not one.
    #[tokio::test]
    async fn status_says_what_ssoxy_sees_of_the_computer() {
        for (computer, problem) in [
            (
                Computer {
                    idle_s: Some(3600),
                    ..Computer::default()
                },
                None,
            ),
            (
                Computer {
                    display_off: Some(true),
                    page_loads: Some(4),
                    ..Computer::default()
                },
                Some("the display is off, 4 page loads under way. Nobody seems"),
            ),
        ] {
            let browser = Arc::new(Browser {
                computer: Some(computer),
                ..Browser::default()
            });
            let mut s = setup(Method::Extension, browser, json!({}));
            let got = s
                .host
                .ask("tools/call", json!({ "name": "status", "arguments": {} }));
            let got = got.await["structuredContent"].clone();
            assert_eq!(
                got["computer"],
                serde_json::to_value(computer).unwrap(),
                "{got}"
            );
            let problems = got["problems"].to_string();
            match problem {
                Some(said) => assert!(problems.contains(said), "{problems}"),
                None => assert!(!problems.contains("What ssoxy sees"), "{problems}"),
            }
        }
    }

    #[tokio::test]
    async fn an_accept_that_chose_nothing_allows_nothing() {
        let urls = ["https://new.test/"];
        for content in [
            json!({}),
            json!({ "answer": "once" }),
            json!({ "answer": "no" }),
        ] {
            let mut s = cookies(form());
            let asked = s.host.ask("tools/call", access(&urls)).await;
            let schema = &asked["inputRequests"]["allow"]["params"]["requestedSchema"];
            assert_eq!(schema["required"], json!(["answer"]), "{asked}");
            let mut call = answered(&urls, &asked["requestState"], "accept");
            call["inputResponses"]["allow"]["content"] = content;
            let got = s.host.ask("tools/call", call).await;
            assert_eq!(
                got["structuredContent"]["error"]["code"], "declined",
                "{got}"
            );
            assert!(s.saved.lock().unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn a_host_a_shell_would_read_is_not_asked_about() {
        let mut s = cookies(form());
        for url in [
            "https://x.test;calc/",
            "https://x.test&calc/",
            "https://$(calc)/",
        ] {
            let got = s.host.ask("tools/call", access(&[url])).await;
            let code = &got["structuredContent"]["error"]["code"];
            assert_eq!(code, "invalid_input", "{got}");
        }
    }

    #[tokio::test]
    async fn a_refusal_of_several_hosts_is_logged_with_a_host() {
        let mut s = cookies(json!({}));
        let call = access(&["https://new.test/", "https://two.test/"]);
        s.host.ask("tools/call", call).await;
        let call = json!({ "name": "read_log", "arguments": { "event": "tool" } });
        let got = s.host.ask("tools/call", call).await;
        let entries = &got["structuredContent"]["entries"];
        assert_eq!(entries[0]["host"], "new.test", "{got}");
    }
}
