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
pub(super) const SIGN_IN_STATE: &str = "ssoxy-sign-in";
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
        asked.message = v["sign_in"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        s.away = true;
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
        let answer = signed_out(&mut self.state(), msg, id, Some(&format!("ssoxy: {why}")));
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
        if self.signed_in().await {
            self.state().away = false;
            let e = self.reinitialize(None).await.err()?;
            // Anything but the proxy's sign-in, such as a server that is down, is the answer.
            if !self.state().away {
                eprintln!("ssoxy: {}: {}", what(msg), summary(&e));
                return Some(error(id, -32000, &format!("ssoxy: {e}")));
            }
        }
        self.watch();
        Some(signed_out(&mut self.state(), msg, id, None))
    }

    /// A 2026-07-28 retry of ssoxy's own `input_required` (`msg`, `raw`) goes on without what was
    /// ssoxy's once the session is there, which an accepted sign-in waits [`ACCEPTED_WAIT`] for:
    /// the spec lets a server block it until the sign-in is done. Otherwise the bridge answers it,
    /// with `input_required` again, or with an error naming the page when the user declined. That
    /// answer, if any.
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
        let accepted = action.and_then(Value::as_str) == Some("accept");
        let params = msg["params"].as_object_mut()?;
        params.remove("requestState");
        params.remove("inputResponses");
        let back = async {
            while !self.signed_in().await {
                tokio::time::sleep(REREAD_AFTER).await;
            }
        };
        if accepted && tokio::time::timeout(ACCEPTED_WAIT, back).await.is_ok() {
            *raw = msg.to_string();
            return None;
        }
        self.watch();
        let mut s = self.state();
        if !accepted && let Some(asked) = &s.asked {
            return Some(error(id, -32000, &named(asked)));
        }
        Some(signed_out(&mut s, msg, id, None))
    }

    /// A notification from the host while the server has no session yet: the bridge's sign-in
    /// starts it ([`Bridge::back`]), so it goes nowhere. Whether it was held.
    pub(super) fn held(&self, msg: &Value) -> bool {
        let mut s = self.state();
        if !s.signed_out_init {
            return false;
        }
        if msg["method"] == "notifications/initialized"
            && std::env::var_os(super::NO_STREAM_ENV).is_none()
        {
            s.wants_stream = true;
        }
        true
    }

    /// Check for the session, every [`REREAD_AFTER`] at first and at most every [`WATCH_AT_MOST`],
    /// until it is back and the host is told ([`Bridge::back`]), for as long as the host is there.
    fn watch(self: &Arc<Self>) {
        let mut s = self.state();
        if s.watcher.is_some() || s.closing {
            return;
        }
        let b = self.clone();
        let task = tokio::spawn(async move {
            let mut wait = REREAD_AFTER;
            loop {
                if b.signed_in().await && b.back().await {
                    break;
                }
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(WATCH_AT_MOST);
            }
            b.state().watcher = None;
        });
        s.watcher = Some(task.abort_handle());
    }

    /// Whether the proxy has the session.
    async fn signed_in(&self) -> bool {
        let auth = self.auth.to_str().unwrap_or_default();
        let token = auth.strip_prefix("Bearer ").unwrap_or_default();
        crate::serve::probe(&self.http, self.url.as_str(), token)
            .await
            .is_none()
    }

    /// The session is back: start the server's session if the bridge answered `initialize`, and
    /// tell the host, which can retry what was refused. Whether it did.
    async fn back(self: &Arc<Self>) -> bool {
        if let Err(e) = self.reinitialize(None).await {
            eprintln!("ssoxy: {}", summary(&e));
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
    format!("ssoxy: {}: {}", asked.message, asked.url)
}

/// The answer to request `id` (`msg`) while the session is out, which `s.asked` describes; `why`
/// is the proxy's message, `None` when the bridge answers alone. An `initialize` gets the bridge's
/// own result, with tools to come once signed in, and the server's comes later
/// ([`Bridge::reinitialize`]). Any other request gets a URL elicitation of ssoxy's sign-in page:
/// MCP 2025-11-25's `URLElicitationRequiredError` (-32042), which the spec ties to no client
/// capability and hosts that don't know show as an error, or 2026-07-28's `input_required` where
/// that revision allows it (`tools/call`, `prompts/get` and `resources/read`, from a host that
/// declares `elicitation.url`). Other 2026-07-28 requests get an error that names the page.
pub(super) fn signed_out(s: &mut State, msg: &Value, id: &Value, why: Option<&str>) -> String {
    let method = msg["method"].as_str().unwrap_or_default();
    let modern = msg.pointer(META_VERSION).is_some();
    if method == "initialize" {
        // A session the server gave before is the host's no more: `back` starts a new one.
        s.signed_out_init = true;
        s.session = None;
    }
    let Some(asked) = s.asked.as_mut() else {
        return error(id, -32000, why.unwrap_or("ssoxy: sign in first"));
    };
    let alone = named(asked);
    let why = why.unwrap_or(&alone);
    asked.relist |= method == "initialize" || (method == "tools/list" && !modern);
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
        "tools/call" | "prompts/get" | "resources/read"
            if modern && msg.pointer(META_URL).is_some() =>
        {
            json!({
                "resultType": "input_required",
                "inputRequests": {"sign-in": {"method": "elicitation/create", "params": elicitation}},
                "requestState": SIGN_IN_STATE,
            })
        }
        _ if modern => return error(id, -32000, why),
        _ => {
            asked.told = true;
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
