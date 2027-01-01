//! Long calls as tasks (the `io.modelcontextprotocol/tasks` extension, SEP-2663), for a host
//! that declared it: a call that starts to wait (on the user, mostly) answers a task at once and
//! goes on in it, and the host polls `tasks/get`. Calls that don't wait answer as before, and so
//! does every call of a host without tasks.
//!
//! A task never asks the host: Claude Code cancels the whole task when it can't show its
//! question (ADR 0108). ssoxy still brings the tab forward, tells the user and shows its card,
//! and the call goes on once they have answered, or ends in `needs_user` or `site_not_allowed`.
use super::Server;
use crate::act::Acts;
use crate::sites::Kind;
use crate::tools::ANSWER_WITHIN;
use rmcp::RoleServer;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, CreateTaskResult, ErrorData,
};
use rmcp::service::RequestContext;
use rmcp::task_manager::{TaskContext, TaskExit, TaskOptions};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

/// How often the host should poll: as often as ssoxy looks at a page the user is answering.
const POLL: Duration = Duration::from_secs(2);

tokio::task_local! {
    /// The running call's way into a task, when its host takes tasks.
    pub(super) static TASK: Arc<Handoff>;
}

/// A call's way into a task: its first wait asks for one, and from then on it has the task.
pub(super) struct Handoff {
    /// Fired once, with what the call waits for.
    long: Mutex<Option<oneshot::Sender<String>>>,
    /// The task, once there is one.
    task: watch::Receiver<Option<TaskContext>>,
}

/// Where a call's [`Handoff`] leads: its first wait, and where to put the task it turns into.
struct Ends {
    waits: oneshot::Receiver<String>,
    started: watch::Sender<Option<TaskContext>>,
}

impl Handoff {
    fn new() -> (Arc<Handoff>, Ends) {
        let (long, waits) = oneshot::channel();
        let (started, task) = watch::channel(None);
        let handoff = Handoff {
            long: Mutex::new(Some(long)),
            task,
        };
        (Arc::new(handoff), Ends { waits, started })
    }

    /// The call waits for `what`: the first time, it turns into a task; after that, the task's
    /// status says what it waits for.
    pub(super) fn wait(&self, what: &str) {
        let first = self
            .long
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if first.is_some_and(|long| long.send(what.to_owned()).is_ok()) {
            return;
        }
        if let Some(task) = self.task.borrow().as_ref() {
            task.set_status_message(what);
        }
    }

    /// Whether the call has turned into a task.
    pub(super) fn is_task(&self) -> bool {
        self.task.borrow().is_some()
    }

    /// The task's id, once there is one.
    pub(super) fn task_id(&self) -> Option<String> {
        (self.task.borrow().as_ref()).map(|task| task.task_id().to_owned())
    }
}

/// What a log line says of a call: its tool, and the host or site it is about. Never its query or
/// its page (ADR 0044).
pub(super) struct Named {
    pub(super) tool: String,
    pub(super) host: Option<String>,
    pub(super) site: Option<String>,
    pub(super) client: Option<String>,
}

/// The tasks whose result the host has not read: what their `dropped` line says of them if it
/// never does (ADR 0023).
#[derive(Clone)]
pub(super) struct Unread {
    log: PathBuf,
    /// `None` once a line has said what became of the task, which gets one at most.
    tasks: Arc<Mutex<HashMap<String, Option<Named>>>>,
}

impl Unread {
    pub(super) fn new(log: PathBuf) -> Unread {
        Unread {
            log,
            tasks: Default::default(),
        }
    }

    fn tasks(&self) -> MutexGuard<'_, HashMap<String, Option<Named>>> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tasks().is_empty()
    }

    /// The host has read task `id`'s result.
    pub(super) fn read(&self, id: &str) {
        self.tasks().remove(id);
    }

    /// The host won't read task `id`'s result, for `why`, unless it already has.
    pub(super) fn drop_task(&self, id: &str, why: &str) {
        let dropped = self.tasks().remove(id);
        if let Some(named) = dropped.flatten() {
            self.log(id, &named, why);
        }
    }

    /// Says `why` of task `id`, which the host can still read.
    fn say(&self, id: &str, why: &str) {
        let named = self.tasks().get_mut(id).and_then(Option::take);
        if let Some(named) = named {
            self.log(id, &named, why);
        }
    }

    fn log(&self, id: &str, named: &Named, why: &str) {
        let line = ssoxy_core::log::Dropped {
            at: jiff::Timestamp::now(),
            tool: &named.tool,
            task: id,
            host: named.host.as_deref(),
            site: named.site.as_deref(),
            client: named.client.as_deref(),
            why,
        };
        if let Err(e) = line.write(&self.log) {
            ssoxy_core::eprintln!("ssoxy: could not write the log: {e:#}");
        }
    }
}

/// Held while the server serves: dropped with tasks still unread, it says so of each, since only
/// this server had their results.
#[must_use]
pub(crate) struct UntilEnd(Unread);

impl Drop for UntilEnd {
    fn drop(&mut self) {
        let left = std::mem::take(&mut *self.0.tasks());
        for (id, named) in left
            .into_iter()
            .filter_map(|(id, named)| Some((id, named?)))
        {
            (self.0).log(
                &id,
                &named,
                "the server ended before the host read its result",
            );
        }
    }
}

/// A task's work: `call` to its end, unless the host cancels it or it is still running at
/// `deadline`, the limit the task announced. ssoxy holds it to that itself to log it: rmcp would
/// stop it only at the host's next task request.
async fn operate(
    call: impl Future<Output = Result<CallToolResponse, ErrorData>>,
    task: TaskContext,
    deadline: Instant,
    unread: Unread,
) -> Result<CallToolResult, TaskExit> {
    // A cancel wins over an answer that is ready at the same time.
    tokio::select! {
        biased;
        () = task.cancelled() => Err(TaskExit::Cancelled),
        got = call => match got {
            Ok(CallToolResponse::Complete(got)) => Ok(got),
            Ok(_) => Err(TaskExit::Error(ErrorData::internal_error(
                "a task's call answered something other than a result",
                None,
            ))),
            Err(e) => Err(TaskExit::Error(e)),
        },
        () = tokio::time::sleep_until(deadline) => {
            unread.say(task.task_id(), "it ran past its time limit and was stopped");
            Err(TaskExit::Error(ErrorData::internal_error(
                "task expired: TTL elapsed before completion",
                None,
            )))
        }
    }
}

impl<B: Acts + 'static> Server<B> {
    /// Holds the `dropped` lines of the tasks still unread until the server ends.
    pub(crate) fn until_end(&self) -> UntilEnd {
        UntilEnd(self.unread.clone())
    }

    /// How long a task may run and its answer stays: past the longest call. Each page the user
    /// answers in their browser takes up to [`ANSWER_WITHIN`], and a search with no engine may
    /// meet one at each default engine in turn. One more for the wait for their **Allow**, and
    /// one for the loads. rmcp can't extend a task, and fails one still running past this at the
    /// next task request.
    fn ttl(&self) -> Duration {
        let engines = self.web.sites().of(Kind::Search).filter(|s| s.default);
        ANSWER_WITHIN * (engines.count().max(1) as u32 + 2)
    }

    /// `request`'s call for a host that takes tasks: its answer, when it gets there without
    /// waiting; else, from its first wait, a task that runs it to the end.
    pub(super) async fn tasked(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let (handoff, Ends { waits, started }) = Handoff::new();
        // rmcp cancels the request once it answers, which the task outlives: here, the call
        // stops when it's dropped, by the request's cancel before the task and by the task's
        // after.
        let cancelled = context.ct.clone();
        let server = self.clone();
        let named = self.named(&request, &context);
        let mut call =
            Box::pin(TASK.scope(
                handoff,
                async move { server.routed(request, context).await },
            ));
        tokio::select! {
            biased;
            got = &mut call => got,
            () = cancelled.cancelled() => Err(ErrorData::internal_error("cancelled", None)),
            Ok(what) = waits => {
                let ttl = self.ttl();
                let options = TaskOptions::new()
                    .with_ttl_ms(ttl.as_millis() as u64)
                    .with_poll_interval_ms(POLL.as_millis() as u64)
                    .with_status_message(what);
                // A second early: rmcp stops it at `ttl` too, and would leave no line.
                let deadline = Instant::now() + ttl - Duration::from_secs(1);
                // Gone once the task's work ends, however it ends.
                let (ending, ended) = oneshot::channel::<()>();
                let unread = self.unread.clone();
                let task = self.tasks.spawn(options, move |task| {
                    let _ = started.send(Some(task.clone()));
                    Box::pin(async move {
                        let _ending = ending;
                        operate(call, task, deadline, unread).await
                    })
                });
                let id = task.task_id.clone();
                self.unread.tasks().insert(id.clone(), Some(named));
                let unread = self.unread.clone();
                tokio::spawn(async move {
                    let _ = ended.await;
                    // rmcp keeps the result this long from then.
                    tokio::time::sleep(ttl).await;
                    unread.drop_task(&id, "the host did not read its result in time");
                });
                Ok(CallToolResponse::Task(CreateTaskResult::new(task)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::tests::TestHost;
    use rmcp::model::TaskStatus;
    use serde_json::{Value, json};
    use std::path::Path;

    /// An empty log of the test's own.
    fn log_at(name: &str) -> PathBuf {
        let name = format!("ssoxy-task-{name}-{}.jsonl", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        path
    }

    /// The log's lines about task `id`.
    fn about(log: &Path, id: &str) -> Vec<Value> {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        let lines = text
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap());
        lines.filter(|l| l["task"] == id).collect()
    }

    /// What Claude Code names: form questions and tasks, or `elicitation` as given.
    fn host_with(elicitation: Value) -> Value {
        json!({
            "elicitation": elicitation,
            "extensions": { "io.modelcontextprotocol/tasks": {} },
        })
    }

    fn google() -> Value {
        json!({ "name": "search", "arguments": { "query": "x", "engine": "google" } })
    }

    /// Polls task `id` until its status is one of `statuses`.
    async fn until(host: &mut TestHost, id: &str, statuses: &[&str]) -> Value {
        let mut seen = Value::Null;
        for _ in 0..100 {
            seen = host.ask("tasks/get", json!({ "taskId": id })).await;
            if statuses.iter().any(|s| seen["status"] == *s) {
                return seen;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("no {statuses:?} in {seen:#}");
    }

    /// A server whose user's browser is `web`, logging to `log`.
    fn server_over(
        web: crate::tools::Web<crate::tools::tests::Fake>,
        log: PathBuf,
    ) -> Server<crate::tools::tests::Fake> {
        Server::new(web, crate::tools::actions::Acting::new(log))
    }

    fn unused_log() -> PathBuf {
        std::env::temp_dir().join("ssoxy-unused-actions.jsonl")
    }

    /// #478: a task asks the host nothing, so a host that can't show the question has nothing to
    /// cancel: the call waits for the user in their tab, and ends with an answer either way.
    #[tokio::test(start_paused = true)]
    async fn a_call_that_waits_for_the_user_goes_on_in_a_task_and_asks_nothing() {
        for ending in ["answered", "never", "cancelled"] {
            let web = match ending {
                "never" => crate::tools::tests::captcha_unanswered_web(),
                _ => crate::tools::tests::captcha_web(),
            };
            let server = server_over(web, unused_log());
            let web = server.web.clone();
            let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
            let task = host.ask("tools/call", google()).await;
            assert_eq!(task["resultType"], "task", "{task}");
            assert_eq!(task["status"], "working");
            let status = task["statusMessage"].as_str().unwrap();
            assert!(status.contains("captcha or bot check") && status.contains("google.com"));
            // Google, Bing and DuckDuckGo by default: three pages to answer, the wait for an
            // Allow, and the loads.
            assert_eq!(task["ttlMs"], 5 * 5 * 60 * 1000);
            assert_eq!(task["pollIntervalMs"], 2000);
            let id = task["taskId"].as_str().unwrap().to_owned();
            if ending == "cancelled" {
                host.ask("tasks/cancel", json!({ "taskId": id })).await;
                until(&mut host, &id, &["cancelled"]).await;
                // Its tab let go of: the call stopped.
                for _ in 0..50 {
                    if !crate::tools::tests::released(&web).is_empty() {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                assert_eq!(crate::tools::tests::released(&web), [1]);
                continue;
            }
            // Past the time a call gives a page load and a question: a task's isn't cut. Never
            // `input_required` on the way.
            let began = Instant::now();
            let done = loop {
                let seen = host.ask("tasks/get", json!({ "taskId": id })).await;
                assert_ne!(seen["status"], "input_required", "{seen}");
                if seen["status"] != "working" {
                    break seen;
                }
                assert!(began.elapsed() < ANSWER_WITHIN * 2, "{seen}");
                tokio::time::sleep(POLL).await;
            };
            assert_eq!(done["status"], "completed", "{done}");
            let result = &done["result"];
            if ending == "never" {
                let code = &result["structuredContent"]["error"]["code"];
                assert_eq!(code, "needs_user", "{done}");
                assert!(began.elapsed() >= ANSWER_WITHIN - POLL * 2);
            } else {
                assert_eq!(result["isError"], false, "{done}");
                let results = result["structuredContent"]["results"].as_array().unwrap();
                assert_eq!(results.len(), 10);
            }
            assert_eq!(crate::tools::tests::released(&web), [1]);
        }
    }

    /// #392: a page that just hangs makes no task, so the call ends its load as any other.
    #[tokio::test(start_paused = true)]
    async fn a_page_that_hangs_before_there_is_a_task_is_timed_out() {
        let server = Server::new(
            crate::tools::tests::stalled_web(),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        );
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let call = json!({ "name": "fetch", "arguments": { "url": "https://slow.example/" } });
        let id = host.send("tools/call", call).await;
        // The host hears for 10 seconds: by then the call has had its time.
        tokio::time::sleep(ssoxy_core::allow::READ_WITHIN).await;
        let got = host.hear(|v| v["id"] == id).await;
        assert_eq!(
            got["result"]["structuredContent"]["error"]["code"], "timed_out",
            "{got}"
        );
    }

    /// SEP-2663: under 2025-11-25 the extension a host declares enables no task.
    #[tokio::test(start_paused = true)]
    async fn an_older_host_that_declares_tasks_gets_none() {
        let server = server_over(crate::tools::tests::captcha_web(), unused_log());
        let mut host = TestHost::serve(server, json!({}));
        let initialize = json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "extensions": { "io.modelcontextprotocol/tasks": {} } },
            "clientInfo": { "name": "test", "version": "1" },
        });
        host.ask("initialize", initialize).await;
        host.notify("notifications/initialized", json!({})).await;
        let got = host.ask("tools/call", google()).await;
        assert_ne!(got["resultType"], "task", "{got}");
        assert_eq!(got["isError"], false, "{got}");
    }

    /// #478: the question whether a site may load with the user's session is asked on the call
    /// itself (`input_required`), never from a task. Closed is no "no"; a "no" is one, and isn't
    /// asked about again.
    #[tokio::test(start_paused = true)]
    async fn request_access_asks_on_the_call_itself_never_in_a_task() {
        let server = server_over(crate::tools::tests::web(Vec::new()), unused_log())
            .with_control(crate::mcp::control::tests::unused());
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let urls = json!({ "urls": ["https://new.test/"] });
        let call = json!({ "name": "request_access", "arguments": urls });
        for (action, code) in [("cancel", "site_not_allowed"), ("decline", "declined")] {
            let asked = host.ask("tools/call", call.clone()).await;
            assert_eq!(asked["resultType"], "input_required", "{asked}");
            // A decline at once would be the host's own, and no answer.
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let mut again = call.clone();
            again["requestState"] = asked["requestState"].clone();
            again["inputResponses"] = json!({ "allow": { "action": action } });
            let got = host.ask("tools/call", again).await;
            let error = &got["structuredContent"]["error"];
            assert_eq!(error["code"], code, "{got}");
        }
        let again = host.ask("tools/call", call).await;
        assert_eq!(again["resultType"], "complete", "{again}");
        let error = &again["structuredContent"]["error"];
        assert_eq!(error["code"], "declined", "{again}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_answers_as_before_when_it_doesnt_wait_or_the_host_takes_no_tasks() {
        // A call that doesn't wait, for a host with tasks.
        let page = crate::page::Page::from_html(
            "https://example.com/",
            "<html><head><title>Example</title></head><body><p>Hello</p></body></html>",
        );
        let server = Server::new(
            crate::tools::tests::web(vec![("example.com", page)]),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        );
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let fetch = json!({ "name": "fetch", "arguments": { "url": "https://example.com/" } });
        let got = host.ask("tools/call", fetch).await;
        assert_ne!(got["resultType"], "task", "{got}");
        assert_eq!(got["isError"], false, "{got}");
        // A call that waits, for a host without tasks: no task.
        let server = Server::new(
            crate::tools::tests::captcha_web(),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        );
        let plain = json!({ "elicitation": { "form": {} } });
        let mut host = TestHost::current(server, plain);
        let got = host.ask("tools/call", google()).await;
        assert_ne!(got["resultType"], "task", "{got}");
        assert!(got.get("isError").is_some(), "{got}");
        let gone = host.ask("tasks/get", json!({ "taskId": "x" })).await;
        assert!(gone["error"].is_object(), "{gone}");
    }

    /// ADR 0084: a replacement must lose neither a call that runs nor the answer of a task the host
    /// has not read yet, which only this server has.
    #[tokio::test(start_paused = true)]
    async fn a_server_is_not_idle_until_the_host_has_read_a_finished_task() {
        let server = Server::new(
            crate::tools::tests::captcha_web(),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        );
        let probe = server.clone();
        assert!(probe.busy().is_none());
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let task = host.ask("tools/call", google()).await;
        let id = task["taskId"].as_str().unwrap().to_owned();
        assert_eq!(probe.busy(), Some("a call running"), "the task is working");
        // The call ends by itself. rmcp counts the task as done from then on, and keeps its
        // answer for the host's `tasks/get`.
        let finished = || probe.tasks.get_task(&id).unwrap().status().is_terminal();
        for _ in 0..100 {
            if finished() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(finished());
        assert_eq!(probe.tasks.running_task_count(), 0);
        assert_eq!(probe.busy(), Some("a task the host has not read"));
        until(&mut host, &id, &["completed", "failed"]).await;
        assert!(probe.busy().is_none(), "the host has read it");
    }

    /// A host that cancels a task reads no answer from it: the swap does not wait for that.
    #[tokio::test(start_paused = true)]
    async fn a_task_the_host_cancelled_is_not_waited_for() {
        let server = Server::new(
            crate::tools::tests::captcha_web(),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        );
        let probe = server.clone();
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let task = host.ask("tools/call", google()).await;
        let id = task["taskId"].as_str().unwrap().to_owned();
        assert_eq!(probe.unread.tasks().len(), 1);
        host.ask("tasks/cancel", json!({ "taskId": id })).await;
        assert!(probe.unread.is_empty());
    }

    /// #462: a task whose result the host never reads leaves a line, and so does its call's,
    /// which names the task.
    #[tokio::test(start_paused = true)]
    async fn a_task_the_host_never_reads_is_logged_with_its_id() {
        let log = log_at("never-read");
        let server = Server::new(
            crate::tools::tests::captcha_web(),
            crate::tools::actions::Acting::new(log.clone()),
        );
        let probe = server.clone();
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let url = "https://www.google.com/search?q=secret";
        let fetch = json!({ "name": "fetch", "arguments": { "url": url } });
        let task = host.ask("tools/call", fetch).await;
        let id = task["taskId"].as_str().unwrap().to_owned();
        // The call ends by itself, and the host never asks for its result.
        tokio::time::sleep(probe.ttl() * 2).await;
        let lines = about(&log, &id);
        let events: Vec<_> = lines.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["tool", "dropped"], "{lines:#?}");
        let dropped = &lines[1];
        assert_eq!(dropped["tool"], "fetch");
        assert_eq!(dropped["host"], "www.google.com");
        assert_eq!(dropped["client"], "test");
        assert_eq!(dropped["why"], "the host did not read its result in time");
        assert!(!std::fs::read_to_string(&log).unwrap().contains("secret"));
        assert!(probe.busy().is_none());
    }

    /// A task still working at its time limit is stopped a second before rmcp would stop it, and
    /// leaves one `dropped` line, whether or not the host ever reads it.
    #[tokio::test(start_paused = true)]
    async fn a_task_stopped_at_its_time_limit_leaves_one_line() {
        let log = log_at("limit");
        let server = Server::new(
            crate::tools::tests::captcha_web(),
            crate::tools::actions::Acting::new(log.clone()),
        );
        let probe = server.clone();
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let task = host.ask("tools/call", google()).await;
        let began = Instant::now();
        let id = task["taskId"].as_str().unwrap().to_owned();
        // From here the call can't end by itself.
        crate::tools::tests::stick(&probe.web);
        let status = || probe.tasks.get_task(&id).unwrap().status();
        tokio::time::sleep_until(began + probe.ttl() - Duration::from_secs(2)).await;
        assert_eq!(status(), TaskStatus::Working);
        tokio::time::sleep_until(began + probe.ttl() - Duration::from_millis(500)).await;
        assert_eq!(status(), TaskStatus::Failed);
        assert_eq!(probe.busy(), Some("a task the host has not read"));
        // The limit on reading it passes too.
        tokio::time::sleep(probe.ttl() * 2).await;
        let lines = about(&log, &id);
        let whys: Vec<_> = lines.iter().map(|l| &l["why"]).collect();
        assert_eq!(whys, ["it ran past its time limit and was stopped"]);
        assert!(probe.busy().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn a_task_the_host_cancels_or_the_server_ends_with_is_logged() {
        let log = log_at("left");
        for cancel in [true, false] {
            let server = Server::new(
                crate::tools::tests::captcha_web(),
                crate::tools::actions::Acting::new(log.clone()),
            );
            let probe = server.clone();
            let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
            let task = host.ask("tools/call", google()).await;
            let id = task["taskId"].as_str().unwrap().to_owned();
            let why = if cancel {
                host.ask("tasks/cancel", json!({ "taskId": id })).await;
                "the host cancelled it"
            } else {
                drop(probe.until_end());
                "the server ended before the host read its result"
            };
            let lines = about(&log, &id);
            assert_eq!(lines.len(), 1, "{lines:#?}");
            assert_eq!(lines[0]["why"], why);
        }
    }

    #[tokio::test]
    async fn a_server_is_not_idle_while_a_call_runs() {
        let server = Server::new(
            crate::tools::tests::stalled_web(),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        );
        let loading = crate::tools::tests::gate(&server.web);
        let probe = server.clone();
        assert!(probe.busy().is_none());
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let fetch = json!({ "name": "fetch", "arguments": { "url": "https://example.com/" } });
        let id = host.send("tools/call", fetch).await;
        for _ in 0..500 {
            if loading.try_lock().is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(loading.try_lock().is_err(), "the load is not running");
        assert_eq!(probe.busy(), Some("a call running"));
        host.notify(
            "notifications/cancelled",
            json!({ "requestId": id, "reason": "test" }),
        )
        .await;
        for _ in 0..500 {
            if probe.busy().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(probe.busy().is_none(), "the call ended with its cancel");
    }

    #[tokio::test]
    async fn a_host_that_cancels_before_the_task_stops_the_call() {
        let server = Server::new(
            crate::tools::tests::stalled_web(),
            crate::tools::actions::Acting::new(
                std::env::temp_dir().join("ssoxy-unused-actions.jsonl"),
            ),
        );
        let loading = crate::tools::tests::gate(&server.web);
        let mut host = TestHost::current(server, host_with(json!({ "form": {} })));
        let fetch = json!({ "name": "fetch", "arguments": { "url": "https://example.com/" } });
        let id = host.send("tools/call", fetch).await;
        let held = async |loads: bool| {
            for _ in 0..500 {
                if loading.try_lock().is_err() == loads {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!(
                "the load is {}",
                if loads {
                    "not running"
                } else {
                    "still running"
                }
            );
        };
        held(true).await;
        let cancel = json!({ "requestId": id, "reason": "test" });
        host.notify("notifications/cancelled", cancel).await;
        // The load let go of the gate: the call was dropped.
        held(false).await;
    }

    #[tokio::test]
    async fn a_tasks_status_follows_the_calls_waits() {
        let (handoff, Ends { waits, started }) = Handoff::new();
        handoff.wait("loading a.test");
        assert_eq!(waits.await.unwrap(), "loading a.test");
        let tasks = rmcp::task_manager::TaskManager::new();
        let options = TaskOptions::new().with_status_message("loading a.test");
        let task = tasks.spawn(options, move |task| {
            started.send(Some(task)).unwrap();
            Box::pin(std::future::pending())
        });
        handoff.wait("Waiting for the user to answer a captcha on a.test");
        let now = tasks.get_task(&task.task_id).unwrap().task;
        let status = now.status_message.as_deref();
        assert_eq!(
            status,
            Some("Waiting for the user to answer a captcha on a.test")
        );
    }
}
