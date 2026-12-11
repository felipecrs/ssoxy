//! The bridge's side of the sign-in (ADR 0014): while the proxy has no session, it answers the host
//! with a URL elicitation of ssoxy's sign-in page, checks for the session, and tells the host once
//! it is back.
use super::{Bridge, META_VERSION, State, error, summary, what};
use crate::cookie::REREAD_AFTER;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

/// Where a 2026-07-28 request says that its host opens the URLs a server names (URL elicitation).
pub(super) const META_URL: &str =
    "/params/_meta/io.modelcontextprotocol~1clientCapabilities/elicitation/url";
/// The `requestState` of ssoxy's own `input_required`, whose retry waits for the session.
pub(super) const SIGN_IN_STATE: &str = "ssoxy-awaits-sign-in";
/// The requests whose refusal a host shows as a URL elicitation, so the host guides the sign-in:
/// the only ones 2026-07-28 lets a server answer with `input_required`. Claude Code 2.1.334, which
/// declares URL elicitation, shows `-32042` only for a `tools/call`, and only logs it for a
/// listing.
pub(super) const ELICITING: [&str; 3] = ["tools/call", "prompts/get", "resources/read"];
/// How long that retry waits for the session once the user accepted: well under the 60 seconds
/// the TypeScript SDK gives a request (`DEFAULT_REQUEST_TIMEOUT_MSEC`), which the call itself needs
/// too.
const ACCEPTED_WAIT: Duration = Duration::from_secs(15);
/// The longest wait between the bridge's checks for the session.
const WATCH_AT_MOST: Duration = Duration::from_secs(30);
/// The versions of the bridge's own `initialize` answer, newest first: the ones with sessions.
const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

/// A sign-in the host was asked for.
#[derive(Default)]
pub(super) struct Asked {
    /// The URL elicitation's id: one per sign-out.
    id: String,
    /// The sign-in page, and what the host says with it, from the proxy's answer.
    url: String,
    message: String,
    /// The session can't be read, which is no sign-in: the host gets the proxy's fixed words, never
    /// the source's own.
    unreadable: bool,
    /// An answer with the id went to the host, so it gets `notifications/elicitation/complete`.
    told: bool,
    /// The host has none of the server's tools, so it gets `notifications/tools/list_changed`.
    relist: bool,
}

impl Bridge {
    /// The proxy's answer `v` asks for a sign-in on its page: keep the page, which requests get
    /// until the session is back. Whether it does.
    pub(super) fn asks(&self, v: &Value) -> bool {
        // A server's own error could name any page; ssoxy's is on the proxy's address.
        let ours = format!("{}/", self.url.origin().ascii_serialization());
        let Some(page) = v["sign_in"]["url"]
            .as_str()
            .filter(|u| u.starts_with(&ours))
        else {
            return false;
        };
        let mut s = self.state();
        let asked = s.asked.get_or_insert_with(|| Asked {
            id: crate::run::random_secret(),
            ..Asked::default()
        });
        asked.url = page.to_owned();
        asked.unreadable = v["error"].as_str().is_some_and(crate::proxy::is_unreadable);
        asked.message = v["sign_in"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        true
    }

    /// The proxy's answer `v` to `msg` asks for a sign-in: answer request `id` with it, as
    /// [`signed_out`] does, and check for the session. Whether it did.
    pub(super) async fn ask(
        self: &Arc<Self>,
        v: &Value,
        msg: &Value,
        id: &Value,
        why: &str,
    ) -> bool {
        if !self.asks(v) {
            return false;
        }
        let answer = self.refuse(msg, id, Some(&format!("ssoxy: {why}")));
        self.write(answer).await;
        self.watch();
        true
    }

    /// Signed out at `initialize`: the server's session starts first, or the bridge answers request
    /// `msg` (`id`) itself, at once while the session is still out. That answer, if any.
    pub(super) async fn answer_signed_out(
        self: &Arc<Self>,
        msg: &Value,
        id: &Value,
    ) -> Option<String> {
        if !self.state().signed_out_init || msg["method"] == "initialize" {
            return None;
        }
        // One check, which the proxy answers from its last read, instead of the whole handshake: a
        // request right after a sign-in on the page needn't wait for the watch's next check.
        match self.signed_in(false).await {
            Ok(true) => match self.reinitialize(None).await {
                Ok(()) => return None,
                // Anything but the proxy's sign-in, such as a server that is down, is the answer.
                Err(e) if !e.sign_in => {
                    eprintln!("ssoxy: {}: {}", what(msg), summary(&e.why));
                    return Some(error(id, -32000, &format!("ssoxy: {}", e.why)));
                }
                Err(_) => {}
            },
            Ok(false) => {}
            Err(declined) => return Some(error(id, -32000, &declined)),
        }
        self.watch();
        Some(self.refuse(msg, id, None))
    }

    /// A 2026-07-28 retry of ssoxy's own `input_required` (`msg`, `raw`) goes on without what was
    /// ssoxy's once the session is there, which it waits [`ACCEPTED_WAIT`] for: the spec lets a
    /// server block it until the sign-in is done. Still out by then, it gets `input_required` again
    /// with only the `requestState`, so the host retries without asking the user again: MRTR lets
    /// it retry at once without `inputRequests`, and a retry that lacks an answer gets a new
    /// `input_required`, not an error. A sign-in the user declined or cancelled gets an error
    /// naming the page at once. That answer, if any.
    pub(super) async fn after_sign_in(
        self: &Arc<Self>,
        raw: &mut String,
        msg: &mut Value,
        id: &Value,
    ) -> Option<String> {
        let state = msg.pointer("/params/requestState").and_then(Value::as_str);
        if state != Some(SIGN_IN_STATE) {
            return None;
        }
        let action = msg.pointer("/params/inputResponses/sign-in/action");
        // No answer at all is the retry of a round that asked nothing.
        let declined = action
            .and_then(Value::as_str)
            .is_some_and(|a| a != "accept");
        let params = msg["params"].as_object_mut()?;
        params.remove("requestState");
        params.remove("inputResponses");
        if declined && let Some(asked) = &self.state().asked {
            return Some(error(id, -32000, &named(asked)));
        }
        let back = async {
            loop {
                match self.signed_in(false).await {
                    Ok(false) => tokio::time::sleep(REREAD_AFTER).await,
                    done => return done,
                }
            }
        };
        match tokio::time::timeout(ACCEPTED_WAIT, back).await {
            Ok(Ok(_)) => {
                *raw = msg.to_string();
                return None;
            }
            Ok(Err(declined)) => return Some(error(id, -32000, &declined)),
            Err(_) => {}
        }
        self.watch();
        let waiting = json!({"resultType": "input_required", "requestState": SIGN_IN_STATE});
        Some(json!({"jsonrpc": "2.0", "id": id, "result": waiting}).to_string())
    }

    /// A notification from the host while the server has no session yet: the bridge's sign-in
    /// starts it ([`Bridge::back`]), so it goes nowhere. Whether it was held.
    pub(super) fn held(&self, msg: &Value) -> bool {
        let mut s = self.state();
        if !s.signed_out_init {
            return false;
        }
        if msg["method"] == "notifications/initialized" {
            s.wants_stream = true;
        }
        true
    }

    /// Check for the session, after [`REREAD_AFTER`] at first and at most every [`WATCH_AT_MOST`],
    /// until it is back and the host is told ([`Bridge::back`]), for as long as the host is there.
    /// Not at once: a refusal or a check just found the session out. The checks read the session
    /// only where a read costs the user nothing (`watch`): otherwise the page's checks and the
    /// host's requests read it, which come while the user is there.
    fn watch(self: &Arc<Self>) {
        let mut s = self.state();
        if s.watcher.is_some() || s.closing {
            return;
        }
        let b = self.clone();
        let task = tokio::spawn(async move {
            let mut wait = REREAD_AFTER;
            loop {
                tokio::time::sleep(wait).await;
                if b.signed_in(true).await == Ok(true) && b.back().await {
                    break;
                }
                wait = (wait * 2).min(WATCH_AT_MOST);
            }
            b.state().watcher = None;
        });
        s.watcher = Some(task.abort_handle());
    }

    /// Whether the proxy has the session, or the proxy's words when the user declined the read it
    /// took, which is no sign-out. `watch` as for [`crate::serve::probe`].
    async fn signed_in(&self, watch: bool) -> Result<bool, String> {
        match crate::serve::probe_answer(&self.http, self.url.as_str(), &self.token, watch).await {
            None => Ok(true),
            Some((code, why, _)) if code == "screen_declined" => Err(why),
            Some((code, _, Some(words))) => {
                // What stands in the way can change while the host waits (the browser started, and
                // the site isn't allowed yet): it hears the words for what stands there now.
                if let Some(asked) = self.state().asked.as_mut() {
                    asked.unreadable = crate::proxy::is_unreadable(&code);
                    asked.message = words;
                }
                Ok(false)
            }
            Some(_) => Ok(false),
        }
    }

    /// Answer request `id` (`msg`) while the session is out ([`signed_out`]), once [`note`] has
    /// recorded what that answer changes.
    fn refuse(&self, msg: &Value, id: &Value, why: Option<&str>) -> String {
        let mut s = self.state();
        note(&mut s, msg);
        signed_out(&s, msg, id, why)
    }

    /// The session is back: start the server's session if the bridge answered `initialize`, and
    /// tell the host, which can retry what was refused. Whether it did.
    async fn back(self: &Arc<Self>) -> bool {
        if let Err(e) = self.reinitialize(None).await {
            eprintln!("ssoxy: {}", summary(&e.why));
            return false; // signed out again, or the server failed: the watch goes on
        }
        let Some(asked) = self.state().asked.take() else {
            return true;
        };
        eprintln!("ssoxy: the session is back");
        if asked.told {
            let done = json!({"jsonrpc": "2.0", "method": "notifications/elicitation/complete",
                "params": {"elicitationId": asked.id}});
            self.write(done.to_string()).await;
        }
        if asked.relist {
            let changed = json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"});
            self.write(changed.to_string()).await;
        }
        true
    }
}

/// Whether the host opens the URLs a server names, so it guides the sign-in from ssoxy's page and
/// the proxy guides nothing: a 2026-07-28 request (`modern`) says so itself, an older host in its
/// `initialize`.
pub(super) fn opens_urls(s: &State, msg: Option<&Value>, modern: bool) -> bool {
    match msg.filter(|_| modern) {
        Some(m) => m.pointer(META_URL).is_some(),
        None => s
            .initialize
            .as_ref()
            .and_then(|i| i.pointer("/params/capabilities/elicitation/url"))
            .is_some(),
    }
}

/// What the host is told where it gets no elicitation: what to do, and the page.
fn named(asked: &Asked) -> String {
    // The proxy's own words for a session it can't read already begin with "ssoxy".
    let said = asked
        .message
        .strip_prefix("ssoxy ")
        .unwrap_or(&asked.message);
    format!("ssoxy: {said}: {}", asked.url)
}

/// What answering request `msg` while the session is out changes. An `initialize` drops the
/// session the server gave before, which is the host's no more: [`Bridge::back`] starts a new one.
/// A host whose tool list was refused gets `notifications/tools/list_changed` once signed in, and
/// one that opens URLs and got `-32042` with the elicitation's id gets
/// `notifications/elicitation/complete`.
pub(super) fn note(s: &mut State, msg: &Value) {
    let method = msg["method"].as_str().unwrap_or_default();
    let modern = msg.pointer(META_VERSION).is_some();
    if method == "initialize" {
        s.signed_out_init = true;
        s.session = None;
    }
    let told = !modern && method != "initialize" && opens_urls(s, Some(msg), false);
    if let Some(asked) = s.asked.as_mut() {
        asked.relist |= method == "initialize" || (method == "tools/list" && !modern);
        asked.told |= told;
    }
}

/// The answer to request `id` (`msg`) while the session is out, which `s.asked` describes; `why`
/// is the proxy's message, `None` when the bridge answers alone. An `initialize` gets the bridge's
/// own result, with tools to come once signed in, and the server's comes later
/// ([`Bridge::reinitialize`]). Any other request gets a URL elicitation of ssoxy's sign-in page:
/// MCP 2025-11-25's `URLElicitationRequiredError` (-32042), which the spec ties to no client
/// capability and hosts that don't know show as an error, or 2026-07-28's `input_required` where
/// that revision allows it ([`ELICITING`], from a host that declares `elicitation.url`). Other
/// 2026-07-28 requests get an error that names the page.
pub(super) fn signed_out(s: &State, msg: &Value, id: &Value, why: Option<&str>) -> String {
    let method = msg["method"].as_str().unwrap_or_default();
    let modern = msg.pointer(META_VERSION).is_some();
    let Some(asked) = &s.asked else {
        return error(id, -32000, why.unwrap_or("ssoxy: sign in first"));
    };
    let alone = named(asked);
    let why = why.filter(|_| !asked.unreadable).unwrap_or(&alone);
    let elicitation = json!({"mode": "url", "url": asked.url, "message": asked.message});
    let result = match method {
        // No `instructions`: hosts keep them, and Claude Code puts them in the model's prompt.
        "initialize" => {
            let wanted = msg["params"]["protocolVersion"]
                .as_str()
                .unwrap_or_default();
            let version = VERSIONS
                .into_iter()
                .find(|v| *v == wanted)
                .unwrap_or(VERSIONS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": true}},
                "serverInfo": {"name": "ssoxy", "version": env!("CARGO_PKG_VERSION")},
            })
        }
        _ if modern && ELICITING.contains(&method) && msg.pointer(META_URL).is_some() => {
            json!({
                "resultType": "input_required",
                "inputRequests": {"sign-in": {"method": "elicitation/create", "params": elicitation}},
                "requestState": SIGN_IN_STATE,
            })
        }
        // The proxy's words may say how it guides the sign-in, but not where the page is.
        _ if modern => return error(id, -32000, &alone),
        _ => {
            let mut elicitation = elicitation;
            elicitation["elicitationId"] = json!(asked.id);
            let data = json!({"elicitations": [elicitation]});
            return json!({"jsonrpc": "2.0", "id": id,
                "error": {"code": -32042, "message": why, "data": data}})
            .to_string();
        }
    };
    json!({"jsonrpc": "2.0", "id": id, "result": result}).to_string()
}
