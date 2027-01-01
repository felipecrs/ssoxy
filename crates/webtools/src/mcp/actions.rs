//! `list_actions` and `run_action` (ADR 0019). `run_action` never runs on the agent's word: the
//! user confirms each run in a form from the host (elicitation, or `input_required` on MCP
//! 2026-07-28), else in ssoxy's own dialog, else the tool refuses and says how to confirm.
use super::{Host, Server, answer, glyph, run};
use crate::act::Acts;
use crate::actions::CancellationToken;
use crate::actions::confirm::{self, Plan};
use crate::actions::log::Confirmed;
use crate::failure::{Code, Failure};
use crate::tools::actions::{Actions, Ran, ask_in_dialog};
use crate::tools::{ASK, Ask};
use rmcp::handler::server::tool::{InputResponses, RequestState, schema_for_output};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResponse, CallToolResult, ClientCapabilities, ElicitRequestParams, ElicitResult,
    ElicitationAction, InputRequest, InputRequiredResult, ProtocolVersion,
};
use rmcp::service::RequestContext;
use rmcp::{Peer, RoleServer, tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// How long the user has to answer the confirmation, and the plan stays valid.
const ANSWER_WITHIN: Duration = confirm::TTL;
/// The key of the confirmation in an `input_required` result.
const CONFIRM: &str = "confirm";

#[derive(Deserialize, JsonSchema)]
pub struct ListActionsArgs {
    /// A site's id, such as `mercadolivre` or `meliuz`. Leave it out to see every site's actions, with
    /// their params, without loading any page.
    pub site: Option<String>,
    /// Only this action of the site.
    pub action: Option<String>,
    /// Values for the action's params, such as `{"store": "cupom-magazine-luiza"}`, to read
    /// what it could be done to.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
}

#[derive(Deserialize, JsonSchema)]
pub struct RunActionArgs {
    /// The site's id, from `list_actions`.
    pub site: String,
    /// The action's id, from `list_actions`.
    pub action: String,
    /// A value for each of the action's params. The user sees each one as given.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
    /// The ids of the items to act on, from `list_actions`. Leave it out for every item that is
    /// `open` now.
    #[serde(default)]
    pub items: Vec<String>,
}

/// `list_actions`' description, naming the actions of the catalog this run loaded.
pub(super) fn describe(sites: &crate::sites::Sites) -> String {
    // Ids only: a title is the catalog's words, and a description is the agent's instructions.
    let ids: Vec<String> = sites
        .with_actions()
        .flat_map(|s| s.actions.keys().map(move |a| format!("{}/{a}", s.id)))
        .collect();
    format!(
        "What an agent can do on a site for the user, each run confirmed by them: {}. Without \
         `site`: every action, with its params, and no page loaded. With `site`: what each \
         action could be done to now, each item with its id and state (`open` when it can be \
         run). Changes nothing: run one with `run_action`.",
        ids.join(", ")
    )
}

#[tool_router(router = action_router, vis = "pub(super)")]
impl<B: Acts + 'static> Server<B> {
    // `Server::new` names the catalog's actions in the description.
    #[tool(
        description = "What an agent can do on a site for the user. Without `site`: every \
                       action, with its params, and no page loaded. With `site`: what each \
                       action could be done to now, each item with its id and state (`open` \
                       when it can be run). Changes nothing: run one with `run_action`.",
        annotations(
            title = "List actions",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = true
        ),
        output_schema = schema_for_output::<Actions>(),
        // A checklist.
        icons = glyph(r#"<path d="M9 6h11M9 12h11M9 18h11M4 6l1 1 2-2M4 12l1 1 2-2M4 18l1 1 2-2"/>"#)
    )]
    async fn list_actions(
        &self,
        cx: RequestContext<RoleServer>,
        Parameters(a): Parameters<ListActionsArgs>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        let Some(site) = a.site.as_deref() else {
            let got = self.web.catalog(None);
            let failed = got.is_err();
            return Ok(answer(got, failed));
        };
        let call = self.web.list_actions(site, a.action.as_deref(), &a.params);
        run(cx, call, |_| false).await
    }

    #[tool(
        description = "Do an action from `list_actions` in the user's browser, with their \
                       sign-ins. It changes the user's account, so the user confirms each run: \
                       they see every param as given, nothing runs unless they say yes, and \
                       they may leave items out. ssoxy stops and \
                       hands the page to the user at a captcha, a sign-in or a payment it \
                       recognizes; where the user can answer that page in their browser, ssoxy \
                       may wait for them there. Returns each item's outcome: \
                       `done`, `needs_user` (with the page), `failed` (nothing was clicked) or \
                       `unknown` (something was clicked, or may have been, and it didn't end \
                       done or needs_user: read the page, such as with `list_actions` or \
                       `fetch`, before running it again).",
        output_schema = schema_for_output::<Ran>(),
        annotations(
            title = "Run an action",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        ),
        // A play button.
        icons = glyph(r#"<circle cx="12" cy="12" r="9"/><path d="M10 8l6 4-6 4z"/>"#)
    )]
    async fn run_action(
        &self,
        ctx: RequestContext<RoleServer>,
        RequestState(state): RequestState,
        InputResponses(responses): InputResponses,
        Parameters(a): Parameters<RunActionArgs>,
    ) -> CallToolResponse {
        // Waits (the browser's Allow dialog, a page the user answers) go out as progress, and
        // none after the answer.
        // Every error is a `Failure`, cut as any tool's is: a page's words can reach one.
        let call = async {
            let e = match self.running(ctx.clone(), state, responses, a).await {
                Ok(answer) => return answer,
                Err(e) => e,
            };
            let failed = Failure::of(&e);
            let failed = serde_json::json!({ "error": failed });
            let failed = crate::tools::netted(&failed).unwrap_or(failed);
            CallToolResult::structured_error(failed).into()
        };
        super::progressed(&ctx, call).await
    }
}

impl<B: Acts + 'static> Server<B> {
    async fn running(
        &self,
        ctx: RequestContext<RoleServer>,
        state: Option<String>,
        responses: Option<rmcp::model::InputResponses>,
        a: RunActionArgs,
    ) -> anyhow::Result<CallToolResponse> {
        let host = ctx.client_info().map(|i| i.name);
        let stateless = ctx
            .protocol_version()
            .is_some_and(|v| v >= ProtocolVersion::V_2026_07_28);
        // The answer to an `input_required` round: the plan it was asked about, once.
        if let Some(plan) = state.and_then(|id| self.acting.plans.take(&id)) {
            answers(&plan, &a)?;
            let answered = responses
                .and_then(|mut r| r.remove(CONFIRM))
                .and_then(|v| serde_json::from_value::<ElicitResult>(v).ok());
            let stop = ctx.ct.clone();
            return self
                .answered(plan, answered, host.as_deref(), None, stop)
                .await;
        }
        let plan = self
            .web
            .plan_action(&a.site, &a.action, &a.params, &a.items)
            .await?;
        let form = can_ask(ctx.client_capabilities().as_ref());
        // Multi-select enums came with MCP 2025-11-25: an older host gets checkboxes.
        let multi = ctx
            .protocol_version()
            .is_some_and(|v| v >= ProtocolVersion::V_2025_11_25);
        if form && stateless {
            let request = json!({
                "method": "elicitation/create",
                "params": form_params(&plan, multi),
            });
            let request: InputRequest = serde_json::from_value(request)?;
            let id = self.acting.plans.add(plan);
            let asks = BTreeMap::from([(CONFIRM.to_owned(), request)]);
            return Ok(InputRequiredResult::new(Some(asks), Some(id)).into());
        }
        if form {
            let params: ElicitRequestParams = serde_json::from_value(form_params(&plan, multi))?;
            // A transport error or a timeout isn't a no: say what happened.
            let asked = ctx
                .peer
                .create_elicitation_with_timeout(params, Some(ANSWER_WITHIN))
                .await
                .map_err(|e| {
                    let why =
                        format!("the user's answer never came back ({e}), so nothing was done");
                    Failure::new(Code::Unfinished, why)
                        .agent("Call `run_action` again to ask the user once more.")
                })?;
            let peer = Some(ctx.peer.clone());
            let stop = ctx.ct.clone();
            return self
                .answered(plan, Some(asked), host.as_deref(), peer, stop)
                .await;
        }
        match ask_in_dialog(&plan).await {
            Some(true) => {
                let stop = ctx.ct.clone();
                self.act(plan, Confirmed::Dialog, host.as_deref(), None, stop)
                    .await
            }
            Some(false) => Err(declined()),
            // The agent gets no command to run: confirming is the user's to do.
            None => {
                let why = format!(
                    "{} can't ask the user, and ssoxy can't show its own dialog here, so nothing \
                     was done: an action runs only after the user says yes",
                    host.as_deref().unwrap_or("This MCP host"),
                );
                let f = Failure::new(Code::Declined, why).user(
                    "confirm it yourself: in a form from your MCP host once it allows \
                     elicitation, in ssoxy's own dialog where one can show, or by running the \
                     action from a terminal",
                );
                Err(f.into())
            }
        }
    }
}

impl<B: Acts + 'static> Server<B> {
    /// Runs the items the user kept ticked in the form, if they accepted it.
    async fn answered(
        &self,
        plan: Plan,
        answer: Option<ElicitResult>,
        host: Option<&str>,
        peer: Option<Peer<RoleServer>>,
        stop: CancellationToken,
    ) -> anyhow::Result<CallToolResponse> {
        let Some(ElicitResult {
            action: ElicitationAction::Accept,
            content: Some(content),
            ..
        }) = answer
        else {
            return Err(declined());
        };
        let items = confirm::chosen(&plan, &content);
        if items.is_empty() {
            let f = Failure::new(
                Code::Declined,
                "the user left every item out, so nothing was done",
            )
            .agent("Don't run it again unless the user asks.");
            return Err(f.into());
        }
        let plan = Plan { items, ..plan };
        self.act(plan, Confirmed::Form, host, peer, stop).await
    }

    /// Runs `plan` until the client cancels the call (`stop`). With `peer`, a host that takes
    /// form elicitation within this call, ssoxy can ask the user there to answer a page that
    /// stopped an item (see [`Web::wait_for_user`](crate::tools::Web::wait_for_user)). A
    /// 2026-07-28 host can't be asked anything more within the call.
    async fn act(
        &self,
        plan: Plan,
        confirmed: Confirmed,
        host: Option<&str>,
        peer: Option<Peer<RoleServer>>,
        stop: CancellationToken,
    ) -> anyhow::Result<CallToolResponse> {
        let call = self.web.act(&plan, &self.acting, confirmed, host, &stop);
        let ran = match peer {
            Some(peer) => {
                let host = Arc::new(Host(peer, Default::default())) as Arc<dyn Ask>;
                ASK.scope(host, call).await
            }
            None => call.await,
        };
        done(&ran?)
    }
}

/// Whether the host can show a form: it declared form elicitation, or elicitation with no mode,
/// which means form.
pub(super) fn can_ask(caps: Option<&ClientCapabilities>) -> bool {
    caps.and_then(|c| c.elicitation.as_ref())
        .is_some_and(|e| e.form.is_some() || e.url.is_none())
}

fn form_params(plan: &Plan, multi: bool) -> serde_json::Value {
    json!({
        "mode": "form",
        "message": confirm::message(plan),
        "requestedSchema": confirm::form(plan, multi),
    })
}

/// A failure unless `a`, a call that answers an `input_required` round, asks for what `plan`,
/// the plan that round asked about, was made for.
fn answers(plan: &Plan, a: &RunActionArgs) -> anyhow::Result<()> {
    if (&plan.site, &plan.action, &plan.params) != (&a.site, &a.action, &a.params) {
        let f = Failure::new(Code::InvalidInput, "this answer is for another request")
            .agent("Nothing was done: call `run_action` again as it was asked about.");
        return Err(f.into());
    }
    Ok(())
}

fn declined() -> anyhow::Error {
    Failure::new(
        Code::Declined,
        "the user didn't confirm, so nothing was done",
    )
    .agent("Don't run it again unless the user asks.")
    .into()
}

fn done(ran: &Ran) -> anyhow::Result<CallToolResponse> {
    let v = crate::tools::netted(ran)?;
    let mut got = CallToolResult::structured(v);
    // No item done: still the run's answer, flagged as an error the agent can act on.
    got.is_error = Some(ran.failed());
    Ok(got.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::Via;
    use crate::tools::actions::Acting;
    use crate::tools::actions::tests::{Fake, claims, web};
    use rmcp::model::{
        CallToolRequestParams, ErrorData, Implementation, InitializeRequestParams,
        InitializeResult, NumberOrString, ProgressNotificationParam, ProgressToken,
        RequestMetaObject, ServerCapabilities,
    };
    use rmcp::service::{RoleClient, serve_directly};
    use rmcp::{ClientHandler, RoleServer};

    /// A host on `version` whose user answers the form with `answer`: yes with every box ticked,
    /// or no. With no answer, it can't ask at all.
    #[derive(Clone)]
    struct Host {
        version: ProtocolVersion,
        answer: Option<bool>,
        /// The progress the host heard.
        heard: Arc<std::sync::Mutex<Vec<String>>>,
        /// What the user leaves in a form they accept, in place of Méliuz's one box ticked.
        content: Option<serde_json::Value>,
        /// The forms the host was asked to show.
        asked: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    }

    impl Host {
        fn info(&self) -> InitializeRequestParams {
            let caps = match self.answer {
                Some(_) => ClientCapabilities::builder().enable_elicitation().build(),
                None => ClientCapabilities::default(),
            };
            InitializeRequestParams::new(caps, Implementation::new("test-host", "0"))
                .with_protocol_version(self.version.clone())
        }
    }

    impl ClientHandler for Host {
        fn get_info(&self) -> InitializeRequestParams {
            self.info()
        }

        async fn on_progress(
            &self,
            p: ProgressNotificationParam,
            _: rmcp::service::NotificationContext<RoleClient>,
        ) {
            self.heard
                .lock()
                .unwrap()
                .push(p.message.unwrap_or_default());
        }

        async fn create_elicitation(
            &self,
            request: ElicitRequestParams,
            _: rmcp::service::RequestContext<RoleClient>,
        ) -> Result<ElicitResult, ErrorData> {
            let ElicitRequestParams::FormElicitationParams {
                message,
                requested_schema,
                ..
            } = &request
            else {
                panic!("a form, not {request:?}");
            };
            let schema = serde_json::to_value(requested_schema).unwrap();
            self.asked.lock().unwrap().push(schema);
            // The user sees the agent's value as it gave it.
            assert!(
                self.content.is_some() || message.contains(r#"store = "cupom-magazine-luiza""#),
                "{message}"
            );
            let content = (self.content.clone()).unwrap_or_else(|| json!({ "item_0": true }));
            Ok(match self.answer == Some(true) {
                true => ElicitResult::new(ElicitationAction::Accept).with_content(content),
                false => ElicitResult::new(ElicitationAction::Decline),
            })
        }
    }

    /// Calls `run_action` on Méliuz as a host on `version` that can ask (`ask`) or not, and
    /// returns the result and the audit log.
    async fn run(version: ProtocolVersion, ask: Option<bool>) -> (CallToolResult, String) {
        let web = web("meliuz-magazine-luiza.html", Via::User);
        run_on(web, host(version, ask), None).await
    }

    fn host(version: ProtocolVersion, answer: Option<bool>) -> Host {
        Host {
            version,
            answer,
            heard: Default::default(),
            content: None,
            asked: Default::default(),
        }
    }

    /// [`run`] with `web`, as `host`, with the request's `meta`.
    async fn run_on(
        web: crate::tools::Web<Fake>,
        host: Host,
        meta: Option<RequestMetaObject>,
    ) -> (CallToolResult, String) {
        let args = json!({
            "site": "meliuz", "action": "activate_cashback",
            "params": { "store": "cupom-magazine-luiza" }
        });
        call_on(web, host, meta, "run_action", args).await
    }

    /// Calls the tool `name` with `args` on `web`, as `host`, with the request's `meta`, and
    /// returns the result and the audit log.
    async fn call_on(
        web: crate::tools::Web<Fake>,
        host: Host,
        meta: Option<RequestMetaObject>,
        name: &'static str,
        args: serde_json::Value,
    ) -> (CallToolResult, String) {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("actions.jsonl");
        let server = Server::new(web, Acting::new(log.clone()));
        let info = host.info();
        let mut seen = InitializeResult::new(ServerCapabilities::builder().enable_tools().build());
        seen.protocol_version = host.version.clone();
        let (a, b) = tokio::io::duplex(1 << 20);
        let s = tokio::spawn(async move {
            let _ = serve_directly::<RoleServer, _, _, _, _>(server, a, Some(info))
                .waiting()
                .await;
        });
        let client = serve_directly::<RoleClient, _, _, _, _>(host, b, Some(seen.into()));
        let mut call =
            CallToolRequestParams::new(name).with_arguments(serde_json::from_value(args).unwrap());
        call.meta = meta;
        let got = client.call_tool(call).await.unwrap();
        s.abort();
        (got, std::fs::read_to_string(log).unwrap_or_default())
    }

    /// The audit log's `action` lines of the local log `call_on` returned, as the log has them.
    fn audit(log: &str) -> String {
        let kept: Vec<&str> = log
            .lines()
            .filter(|l| l.contains(r#""event":"action""#))
            .collect();
        kept.join(
            "
",
        )
    }

    fn text(r: &CallToolResult) -> String {
        r.content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect()
    }

    #[tokio::test]
    async fn runs_only_after_the_user_says_yes_in_the_hosts_form() {
        for version in [ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2026_07_28] {
            // Yes: it runs (the test browser can't load pages, so the item fails) and is logged.
            let (got, log) = run(version.clone(), Some(true)).await;
            let v = got
                .structured_content
                .clone()
                .unwrap_or_else(|| panic!("{}", text(&got)));
            assert_eq!(v["results"][0]["outcome"], "failed", "{v}");
            assert_eq!(got.is_error, Some(true), "no item was done");
            // The page load it tried, then the outcome; and the call itself, one `tool` line.
            assert_eq!(audit(&log).lines().count(), 2, "{version:?}");
            assert!(
                log.contains(r#""confirmed":"form""#) && log.contains(r#""client":"test-host""#)
            );
            let tool: Vec<&str> = log
                .lines()
                .filter(|l| l.contains(r#""event":"tool""#))
                .collect();
            assert_eq!(tool.len(), 1, "{log}");
            let tool: serde_json::Value = serde_json::from_str(tool[0]).unwrap();
            assert_eq!(tool["tool"], "run_action");
            assert_eq!(tool["client"], "test-host");
            assert_eq!(tool["site"], "meliuz");
            assert_eq!(tool["outcome"], "failed", "no item was done");
            assert!(tool["duration_ms"].is_u64());

            // No: nothing runs.
            let (got, log) = run(version.clone(), Some(false)).await;
            assert_eq!(got.is_error, Some(true));
            assert!(text(&got).contains("didn't confirm"), "{}", text(&got));
            assert_eq!(got.structured_content.unwrap()["error"]["code"], "declined");
            assert!(audit(&log).is_empty());

            // Yes with every item left out: nothing runs either.
            let web = web("meliuz-magazine-luiza.html", Via::User);
            let unticked = Host {
                content: Some(json!({ "item_0": false })),
                ..host(version.clone(), Some(true))
            };
            let (got, log) = run_on(web, unticked, None).await;
            let failed = &got.structured_content.unwrap()["error"];
            assert!(
                failed["message"]
                    .as_str()
                    .unwrap()
                    .contains("left every item out")
            );
            assert_eq!(failed["code"], "declined");
            assert!(audit(&log).is_empty());
        }
    }

    /// The browser's wait for the user's Allow goes to a host that sent a progress token,
    /// before the answer.
    #[tokio::test]
    async fn run_action_reports_its_waits_as_progress() {
        let host = host(ProtocolVersion::V_2025_11_25, Some(false));
        let heard = host.heard.clone();
        let token = ProgressToken(NumberOrString::Number(1));
        let meta = RequestMetaObject::with_progress_token(token);
        let web = web("meliuz-magazine-luiza.html", Via::User);
        let (got, _) = run_on(web, host, Some(meta)).await;
        assert!(text(&got).contains("didn't confirm"), "{}", text(&got));
        assert_eq!(*heard.lock().unwrap(), ["Waiting for Allow"]);
    }

    /// An `input_required` answer sent with other arguments than the round asked about.
    #[tokio::test]
    async fn an_answer_for_another_request_runs_nothing() {
        let store = BTreeMap::from([("store".to_owned(), "cupom-magazine-luiza".to_owned())]);
        let plan = web("meliuz-magazine-luiza.html", Via::User)
            .plan_action("meliuz", "activate_cashback", &store, &[])
            .await
            .unwrap();
        let mut a = RunActionArgs {
            site: "meliuz".into(),
            action: "activate_cashback".into(),
            params: store,
            items: Vec::new(),
        };
        answers(&plan, &a).unwrap();
        a.params.insert("store".into(), "cupom-other".into());
        let e = answers(&plan, &a).unwrap_err();
        assert_eq!(Failure::of(&e).code, Code::InvalidInput);
    }

    #[tokio::test]
    async fn a_host_that_cant_ask_gets_a_refusal() {
        // Tests never show ssoxy's dialog, so the last resort is the refusal.
        let (got, log) = run(ProtocolVersion::V_2025_11_25, None).await;
        assert_eq!(got.is_error, Some(true));
        let t = text(&got);
        assert!(t.contains("nothing was done"), "{t}");
        // No command for the agent to run in the user's place.
        assert!(!t.contains("ssoxy web"), "{t}");
        let failed = &got.structured_content.unwrap()["error"];
        assert_eq!(failed["code"], "declined");
        assert!(
            failed["user"]
                .as_str()
                .unwrap()
                .starts_with("confirm it yourself")
        );
        assert!(audit(&log).is_empty());
        let tool: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        assert_eq!(
            (tool["event"].as_str(), tool["error"].as_str()),
            (Some("tool"), Some("declined"))
        );
        assert_eq!(tool["outcome"], "declined");
    }

    /// A host on 2025-11-25 shows the open items as one multi-select, all picked, and the ones
    /// the user leaves picked run. An older host gets a checkbox per item instead.
    #[tokio::test]
    async fn the_user_picks_items_in_one_multi_select() {
        let html = "<li><a href='/g/1'>Game A</a></li><li><a href='/g/2'>Game B</a></li>                    <li><a href='/g/3'>Game C</a></li>";
        let args = json!({ "site": "shop", "action": "claim" });
        for (version, content, want) in [
            (
                ProtocolVersion::V_2025_11_25,
                json!({ "items": ["item_0", "item_2"] }),
                vec!["Game A", "Game C"],
            ),
            (
                ProtocolVersion::V_2025_06_18,
                json!({ "item_1": true }),
                vec!["Game B"],
            ),
        ] {
            let mut h = host(version.clone(), Some(true));
            h.content = Some(content);
            let asked = h.asked.clone();
            let (got, _) = call_on(claims(html.into()), h, None, "run_action", args.clone()).await;
            let schema = asked.lock().unwrap().remove(0);
            match version == ProtocolVersion::V_2025_11_25 {
                true => assert_eq!(
                    schema["properties"]["items"]["default"],
                    json!(["item_0", "item_1", "item_2"])
                ),
                false => assert_eq!(schema["properties"]["item_2"]["type"], "boolean"),
            }
            let ran = (got.structured_content.clone()).unwrap_or_else(|| panic!("{}", text(&got)));
            let titles: Vec<&str> = (ran["results"].as_array().unwrap().iter())
                .map(|r| r["title"].as_str().unwrap())
                .collect();
            assert_eq!(titles, want, "{version:?}");
        }
    }

    /// Errors reach the agent cut to the net, on both tools: a list's error that repeats a
    /// 10,000-character param name, and a run whose list holds 50 long titles, none open.
    #[tokio::test]
    async fn long_errors_reach_the_agent_cut() {
        let net = crate::tools::NET + 1;
        let v = ProtocolVersion::V_2025_11_25;
        let long = "k".repeat(10_000);
        let args = json!({ "site": "shop", "params": { long: "x" } });
        let (got, _) = call_on(
            claims(String::new()),
            host(v.clone(), None),
            None,
            "list_actions",
            args,
        )
        .await;
        let got = got
            .structured_content
            .clone()
            .unwrap_or_else(|| panic!("{}", text(&got)));
        let error = got["actions"][0]["error"]["message"].as_str().unwrap();
        assert!(
            error.starts_with("this action takes no param `kkk"),
            "{error:.100}"
        );
        assert_eq!(error.chars().count(), net);

        let title = "t".repeat(300);
        let html: String = (0..50)
            .map(|n| format!("<li><a href='/g/{n}'>{n}{title}</a><em>done</em></li>"))
            .collect();
        let args = json!({ "site": "shop", "action": "claim" });
        let (got, log) = call_on(claims(html), host(v, None), None, "run_action", args).await;
        assert_eq!(got.is_error, Some(true));
        let failed = &got.structured_content.unwrap()["error"];
        assert_eq!(failed["code"], "not_found");
        let t = failed["message"].as_str().unwrap();
        assert!(t.starts_with("nothing to do right now: 0tt"), "{t:.100}");
        assert_eq!(t.chars().count(), net);
        assert!(audit(&log).is_empty());
    }

    /// What an agent sends as a `site` or a tool name is not trusted into the log as it was sent.
    #[tokio::test]
    async fn the_log_says_unknown_of_an_unknown_site_or_tool() {
        let v = ProtocolVersion::V_2025_11_25;
        for typed in [
            "https://x.example/p?token=SECRET and a very long tail that goes on and on",
            "x.example/p?token=SECRET",
            "user:SECRET@x.example",
        ] {
            let shop = web("meliuz-magazine-luiza.html", Via::User);
            let (_, log) = call_on(
                shop,
                host(v.clone(), None),
                None,
                "list_actions",
                json!({ "site": typed }),
            )
            .await;
            assert!(!log.contains("SECRET"), "{typed}: {log}");
            let tool: serde_json::Value =
                serde_json::from_str(log.lines().next().unwrap()).unwrap();
            assert_eq!(tool["tool"], "list_actions");
            assert_eq!(tool["site"], "unknown", "{typed}");
        }
        // A known site stays as it is.
        let shop = web("meliuz-magazine-luiza.html", Via::User);
        let (_, log) = call_on(
            shop,
            host(v, None),
            None,
            "list_actions",
            json!({"site": "meliuz"}),
        )
        .await;
        assert!(log.contains(r#""site":"meliuz""#), "{log}");
    }
}
