//! Long calls as tasks (the `io.modelcontextprotocol/tasks` extension, SEP-2663), for a host
//! that declared it: a call that starts to wait (on the user, mostly) answers a task at once and
//! goes on in it, and the host polls `tasks/get`. Calls that don't wait answer as before, and so
//! does every call of a host without tasks.
use super::Server;
use crate::browser::Browse;
use rmcp::RoleServer;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CreateTaskResult, ElicitRequest, ElicitRequestParams,
    ElicitResult, ErrorData, InputRequest,
};
use rmcp::service::RequestContext;
use rmcp::task_manager::{TaskContext, TaskExit, TaskOptions};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{oneshot, watch};

/// How long a task may run and its answer stays: past the longest call, two 5-minute waits for
/// the user (whether a host may load with their session, then a page they answer in their
/// browser) and its page loads. rmcp fails a task still running past it at the next task
/// request.
const TTL: Duration = Duration::from_secs(15 * 60);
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
    /// Keys for the task's questions, unique over its life.
    asked: AtomicU32,
}

impl Handoff {
    /// The call waits for `what`: the first time, it turns into a task; after that, the task's
    /// status says what it waits for.
    pub(super) fn wait(&self, what: &str) {
        if !self.start(what)
            && let Some(task) = self.task.borrow().as_ref()
        {
            task.set_status_message(what);
        }
    }

    /// Turns the call into a task waiting for `what`, unless it is one: whether it did.
    fn start(&self, what: &str) -> bool {
        let first = self
            .long
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        first.is_some_and(|long| long.send(what.to_owned()).is_ok())
    }

    /// Asks the user `params` through the task (`input_required`), turning the call into one if
    /// it isn't yet, with the question as its status: a 2026-07-28 host takes no request from the
    /// server outside one. `None` when no answer comes, as when the task is cancelled.
    pub(super) async fn elicit(&self, params: ElicitRequestParams) -> Option<ElicitResult> {
        if let ElicitRequestParams::FormElicitationParams { message, .. } = &params {
            self.start(message);
        }
        let mut task = self.task.clone();
        let task = task.wait_for(Option::is_some).await.ok()?.clone()?;
        let key = format!("ask-{}", self.asked.fetch_add(1, Ordering::Relaxed));
        let asked = InputRequest::Elicitation(ElicitRequest::new(params));
        let answer = task.request_input(key, asked).await.ok()?;
        serde_json::from_value(answer).ok()
    }
}

impl<B: Browse + 'static> Server<B> {
    /// `request`'s call for a host that takes tasks: its answer, when it gets there without
    /// waiting; else, from its first wait, a task that runs it to the end.
    pub(super) async fn tasked(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let (long, waits) = oneshot::channel();
        let (started, task) = watch::channel(None);
        let handoff = Arc::new(Handoff {
            long: Mutex::new(Some(long)),
            task,
            asked: AtomicU32::new(0),
        });
        // rmcp cancels the request once it answers, which the task outlives: here, the call
        // stops when it's dropped, by the request's cancel before the task and by the task's
        // after.
        let cancelled = context.ct.clone();
        let server = self.clone();
        let mut call = Box::pin(TASK.scope(handoff, async move {
            let call = ToolCallContext::new(&server, request, context);
            server.tool_router.call(call).await
        }));
        tokio::select! {
            biased;
            got = &mut call => got,
            () = cancelled.cancelled() => Err(ErrorData::internal_error("cancelled", None)),
            Ok(what) = waits => {
                let options = TaskOptions::new()
                    .with_ttl_ms(TTL.as_millis() as u64)
                    .with_poll_interval_ms(POLL.as_millis() as u64)
                    .with_status_message(what);
                let task = self.tasks.spawn(options, move |task| {
                    let _ = started.send(Some(task.clone()));
                    Box::pin(async move {
                        // A cancel first: it drops the task's question too, which the call would
                        // take for the user's no.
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
                        }
                    })
                });
                Ok(CallToolResponse::Task(CreateTaskResult::new(task)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

    /// A 2026-07-28 host on the other end of an in-memory stdio: it names its version and
    /// capabilities in each request, as Claude Code does.
    struct Host {
        to: tokio::io::DuplexStream,
        from: tokio::io::Lines<tokio::io::BufReader<tokio::io::DuplexStream>>,
        meta: Value,
        id: u64,
    }

    impl Host {
        /// Starts `server` for a host that takes form elicitations, and tasks when `tasks`.
        fn start<B: Browse + 'static>(server: Server<B>, tasks: bool) -> Host {
            use rmcp::ServiceExt as _;
            let (to, server_in) = tokio::io::duplex(1 << 20);
            let (server_out, from) = tokio::io::duplex(1 << 20);
            tokio::spawn(async move {
                let running = server.serve((server_in, server_out)).await.unwrap();
                let _ = running.waiting().await;
            });
            let mut capabilities = json!({ "elicitation": { "form": {} } });
            if tasks {
                capabilities["extensions"] = json!({ "io.modelcontextprotocol/tasks": {} });
            }
            let meta = json!({
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
                "io.modelcontextprotocol/clientCapabilities": capabilities,
            });
            Host {
                to,
                from: tokio::io::BufReader::new(from).lines(),
                meta,
                id: 0,
            }
        }

        /// `method` with `params`, and its result, or its error.
        async fn ask(&mut self, method: &str, mut params: Value) -> Value {
            self.id += 1;
            params["_meta"] = self.meta.clone();
            let request =
                json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
            self.to
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            loop {
                let line = self
                    .from
                    .next_line()
                    .await
                    .unwrap()
                    .expect("the server hung up");
                let v: Value = serde_json::from_str(&line).unwrap();
                if v["id"] == self.id {
                    return v.get("result").unwrap_or(&v).clone();
                }
            }
        }

        /// Polls task `id` until its status is one of `statuses`.
        async fn until(&mut self, id: &str, statuses: &[&str]) -> Value {
            let mut seen = Vec::new();
            for _ in 0..100 {
                let task = self.ask("tasks/get", json!({ "taskId": id })).await;
                if statuses.iter().any(|s| task["status"] == *s) {
                    return task;
                }
                seen.push(task);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("no {statuses:?} in {:#}", seen.last().unwrap());
        }
    }

    fn google() -> Value {
        json!({ "name": "search", "arguments": { "query": "x", "engine": "google" } })
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_that_waits_for_the_user_goes_on_in_a_task() {
        for answer in [true, false] {
            let server = Server::new(crate::tools::tests::captcha_web());
            let web = server.web.clone();
            let mut host = Host::start(server, true);
            let task = host.ask("tools/call", google()).await;
            assert_eq!(task["resultType"], "task", "{task}");
            assert_eq!(task["status"], "working");
            let status = task["statusMessage"].as_str().unwrap();
            // The wait or the question about it, whichever came first.
            assert!(status.contains("captcha or bot check") && status.contains("google.com"));
            assert_eq!(task["ttlMs"], 15 * 60 * 1000);
            assert_eq!(task["pollIntervalMs"], 2000);
            let id = task["taskId"].as_str().unwrap().to_owned();
            // The question about the page reaches the host through the task.
            let asking = host.until(&id, &["input_required"]).await;
            let requests = asking["inputRequests"].as_object().unwrap();
            assert_eq!(requests.len(), 1, "{asking}");
            let (key, question) = requests.iter().next().unwrap();
            assert_eq!(question["method"], "elicitation/create");
            let text = question["params"]["message"].as_str().unwrap();
            assert!(text.contains("google.com shows a captcha"), "{text}");
            if !answer {
                host.ask("tasks/cancel", json!({ "taskId": id })).await;
                host.until(&id, &["cancelled"]).await;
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
            let accept = json!({ key: { "action": "accept", "content": {} } });
            let update = json!({ "taskId": id, "inputResponses": accept });
            host.ask("tasks/update", update).await;
            let done = host.until(&id, &["completed", "failed"]).await;
            let result = &done["result"];
            assert_eq!(result["isError"], false, "{done}");
            assert_eq!(
                result["structuredContent"]["results"]
                    .as_array()
                    .unwrap()
                    .len(),
                10
            );
            assert_eq!(crate::tools::tests::released(&web), [1]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_answers_as_before_when_it_doesnt_wait_or_the_host_takes_no_tasks() {
        // A call that doesn't wait, for a host with tasks.
        let page = crate::page::Page::from_html(
            "https://example.com/",
            "<html><head><title>Example</title></head><body><p>Hello</p></body></html>",
        );
        let server = Server::new(crate::tools::tests::web(vec![("example.com", page)]));
        let mut host = Host::start(server, true);
        let fetch = json!({ "name": "fetch", "arguments": { "url": "https://example.com/" } });
        let got = host.ask("tools/call", fetch).await;
        assert_ne!(got["resultType"], "task", "{got}");
        assert_eq!(got["isError"], false, "{got}");
        // A call that waits, for a host without tasks: no task, and no question either, which a
        // 2026-07-28 host only takes within a task.
        let server = Server::new(crate::tools::tests::captcha_web());
        let mut host = Host::start(server, false);
        let got = host.ask("tools/call", google()).await;
        assert_ne!(got["resultType"], "task", "{got}");
        assert!(got.get("isError").is_some(), "{got}");
        let gone = host.ask("tasks/get", json!({ "taskId": "x" })).await;
        assert!(gone["error"].is_object(), "{gone}");
    }
}
