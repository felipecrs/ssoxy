# ADR 0023: ssoxy-webtools turns calls that wait for the user into MCP tasks

Status: accepted (2026-12-05).

## Context

A tool call can wait minutes for the user:

- up to five for a captcha or sign-in page in their browser, the question about it included;
- up to five more when a site outside `webtools.allow` asks for their session, for the question
  whether it may load with it.

Over that time the host holds the call open, and the agent can't do anything else.

The tasks extension (`io.modelcontextprotocol/tasks`, SEP-2663, outside core since 2026-07-28)
lets a server answer `tools/call` with a task handle (`resultType: "task"`), which the client
polls with `tasks/get`. Questions go out as `inputRequests` and come back through `tasks/update`,
and `tasks/cancel` stops the task. The client declares the extension; the server decides per
request; and a client that didn't declare it must get the plain result
([overview](https://modelcontextprotocol.io/extensions/tasks/overview)).

Who supports it, on 2026-12-05:

- rmcp 3.12.1, the latest release, has `TaskManager`, the `tasks/*` handlers, and a check that
  refuses a task to a client that didn't declare tasks.
- Claude Code 2.1.337 declares it and polls in the background (read in its bundle).
- Claude Desktop 18.35363 doesn't declare it.
- MCPProxy calls upstream servers without it. Its spec 138 has merged only the model
  (`internal/mcptasks`, #2099); upstream tasks are a later PR.
- On 2026-07-28 a plain call asks the user with `input_required` (MRTR, SEP-2322, which rmcp
  implements): the call ends, and the host calls again with the answer. A call that waits for
  the user holds a live tab, which it watches until they get past the page, so it can't end and
  start again. A task keeps the call running while it asks.

## Decision

- For a host that declares tasks, a call runs as before until its first wait. ssoxy reports
  every wait as progress, such as the user answering a page or another call's load of the same
  page past ten seconds, and a question to the user counts as a wait too. At that point the call
  answers a task, with that wait as its status, and goes on in it. Later waits update the
  status. Nothing here names a kind of wait: whatever reports one, now or later, turns the call
  into a task.
- So a call that doesn't wait, which is most of them (one to four seconds), answers as before,
  with no polling and no background task in the host.
- *Replaced by [ADR 0108](0108-a-task-asks-nothing.md) (2026-12-31): a task asks nothing.*
  In a task, the questions (the page to answer, whether a host may load with the user's
  session) go out through `input_required`, still within five minutes each. Each one is still an
  `elicitation/create`, which the host hands to the same handler that shows the user a plain
  call's question: only the user answers it, as before. They are form questions only.
- The task lives past the longest call. Each page the user answers takes up to five minutes, the
  question included, and a search with no engine named tries the default engines in turn, so it
  can meet one at each. Add one wait for the question whether a host may load with the user's
  session and one for the page loads: 25 minutes with the three built-in engines, counted from
  the catalog. rmcp can't extend a task's TTL, and fails a task still running past it only at the
  next task request (it has no timer), so ssoxy stops it at the TTL itself, to log it. The host
  polls every two seconds, as often as ssoxy checks a page the user is answering.
- `tasks/cancel` drops the call, which closes its tab, as cancelling a plain call does.
- Every tool takes part, with no per-tool flag: a call becomes a task only by waiting.
- A task whose result the host may never read leaves a `dropped` line in the local log, and every
  `tool` line of a call that became a task has its id, so `unknown task: <id>` can be looked up.
  *Added 2026-12-31* ([#462](https://github.com/felipecrs/ssoxy/issues/462)). In the case behind
  it the TTL and the poll interval were not at fault: the call ended after 5 minutes (an `allow`
  question nobody answered), its result was kept for 25 more, and Claude Code, whose background
  subagent had made the call, asked for it 4 hours later.

## Consequences

- `mcp.rs` overrides `call_tool`, which `tool_handler` otherwise writes. Tasks live in
  `mcp/tasks.rs`.
- rmcp cancels a request's token once it answers, which a task outlives. So a call that may become
  a task stops when it's dropped, not on that token: before the handoff by the request's cancel,
  after it by the task's.
- A question that times out stays listed in the task's `inputRequests` until the call ends:
  rmcp 3.12.1 has no way to take one back, and the spec doesn't say how either. rmcp 3.13.0
  withdraws a request when its future is dropped
  ([modelcontextprotocol/rust-sdk#1588](https://github.com/modelcontextprotocol/rust-sdk/pull/1588),
  for [#1579](https://github.com/modelcontextprotocol/rust-sdk/issues/1579)), which the timeout in
  `Host::elicit` relies on. *Updated 2026-12-12:* the `TODO` that waited for 3.13.0 is gone with
  the bump; the timeout is all `Host::elicit` needs.
- Behind MCPProxy nothing changes until MCPProxy passes tasks on, and its two-minute
  `call_tool_timeout` still cuts long waits.
