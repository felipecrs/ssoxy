//! The bridge's side of the sign-in (ADR 0014): while the proxy has no session, it answers the host
//! with a URL elicitation of ssoxy's sign-in page, checks for the session, and tells the host once
//! it is back.
use super::{Bridge, META_VERSION, State, error, summary};
use crate::cookie::REREAD_AFTER;
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// Where a 2026-07-28 request says that its host opens the URLs a server names (URL elicitation).
pub(super) const META_URL: &str =
    "/params/_meta/io.modelcontextprotocol~1clientCapabilities/elicitation/url";
/// The `requestState` of ssoxy's own `input_required`, whose retry waits for the session.
pub(super) const SIGN_IN_STATE: &str = "ssoxy-sign-in";
/// How long the bridge checks for the session after asking the host for a sign-in, once per
/// [`REREAD_AFTER`], the most often the proxy reads it.
const SIGN_IN_FOR: Duration = Duration::from_secs(10 * 60);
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
    /// The proxy's answer `v` to `msg` asks for a sign-in: answer request `id` with it, as
    /// [`signed_out`] does, and check for the session. Whether it did.
    pub(super) async fn ask(
        self: &Arc<Self>,
        v: &Value,
        msg: &Value,
        id: &Value,
        why: &str,
    ) -> bool {
        let Some(page) = v["sign_in"]["url"].as_str() else {
            return false;
        };
        let answer = {
            let mut s = self.state();
            let asked = s.asked.get_or_insert_with(|| Asked {
                id: crate::serve::random(),
                ..Asked::default()
            });
            asked.url = page.to_owned();
            asked.message = v["sign_in"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            signed_out(&mut s, msg, id, Some(&format!("ssoxy: {why}")))
        };
        self.write(answer).await;
        self.watch();
        true
    }

    /// Signed out at `initialize`: the server's session starts first, or the bridge answers request
    /// `msg` (`id`) itself. Whether it did.
    pub(super) async fn answer_signed_out(self: &Arc<Self>, msg: &Value, id: &Value) -> bool {
        let first = self.state().signed_out_init && msg["method"] != "initialize";
        if !first || self.reinitialize(None).await.is_ok() {
            return false;
        }
        let answer = signed_out(&mut self.state(), msg, id, None);
        self.state().pending.remove(&id.to_string());
        self.write(answer).await;
        self.watch();
        true
    }

    /// The retry of ssoxy's own `input_required` waits for the session, and goes on without what was
    /// ssoxy's, as 2026-07-28 lets a server block it until the sign-in is done. The message to send.
    pub(super) async fn after_sign_in(&self, raw: String, msg: &mut Value) -> String {
        if msg.pointer("/params/requestState") != Some(&json!(SIGN_IN_STATE)) {
            return raw;
        }
        let Some(params) = msg["params"].as_object_mut() else {
            return raw;
        };
        params.remove("requestState");
        params.remove("inputResponses");
        self.until_signed_in().await;
        msg.to_string()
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

    /// Check for the session until it is back, at most [`SIGN_IN_FOR`] at a time, and then tell
    /// the host ([`Bridge::back`]).
    pub(super) fn watch(self: &Arc<Self>) {
        if std::mem::replace(&mut self.state().watching, true) {
            return;
        }
        let b = self.clone();
        tokio::spawn(async move {
            let back = b.until_signed_in().await;
            b.state().watching = false;
            if back {
                b.back().await;
            }
        });
    }

    /// Wait until the proxy has the session, at most [`SIGN_IN_FOR`]: whether it has.
    pub(super) async fn until_signed_in(&self) -> bool {
        let until = Instant::now() + SIGN_IN_FOR;
        loop {
            if crate::serve::probe(&self.http, self.url.as_str(), &self.token)
                .await
                .is_none()
            {
                return true;
            }
            if Instant::now() >= until || self.state().closing {
                return false;
            }
            tokio::time::sleep(REREAD_AFTER).await;
        }
    }

    /// The session is back: start the server's session if the bridge answered `initialize`, and
    /// tell the host, which can retry what was refused.
    pub(super) async fn back(self: &Arc<Self>) {
        if let Err(e) = self.reinitialize(None).await {
            eprintln!("ssoxy: {}", summary(&e));
            return; // signed out again, or the server failed: the next request asks again
        }
        let Some(asked) = self.state().asked.take() else {
            return;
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
        s.signed_out_init = true;
    }
    let Some(asked) = s.asked.as_mut() else {
        return error(id, -32000, why.unwrap_or("ssoxy: sign in first"));
    };
    let alone = format!("ssoxy: {}: {}", asked.message, asked.url);
    let why = why.unwrap_or(&alone);
    asked.relist |= method == "initialize" || (method == "tools/list" && !modern);
    let elicitation = json!({"mode": "url", "url": asked.url, "message": asked.message});
    let result = match method {
        "initialize" => json!({
            "protocolVersion": msg["params"]["protocolVersion"],
            "capabilities": {"tools": {"listChanged": true}},
            "serverInfo": {"name": "ssoxy", "version": env!("CARGO_PKG_VERSION")},
            "instructions": format!("{why}. The server's tools come once the session is back."),
        }),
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
