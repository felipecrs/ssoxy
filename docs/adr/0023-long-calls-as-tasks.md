# ADR 0023: ssoxy-webtools turns calls that wait for the user into MCP tasks

Status: proposed (2026-12-05)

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
- On 2026-07-28, rmcp refuses requests from the server outside a task ("return
  InputRequiredResult instead"). In a task, a question goes out as an input request.

## Decision

- For a host that declares tasks, a call runs as before until its first wait. ssoxy reports
  every wait as progress, such as the user answering a page or another call's load of the same
  page past ten seconds, and a question to the user counts as a wait too. At that point the call
  answers a task, with that wait as its status, and goes on in it. Later waits update the
  status. Nothing here names a kind of wait: whatever reports one, now or later, turns the call
  into a task.
- So a call that doesn't wait, which is most of them (one to four seconds), answers as before,
  with no polling and no background task in the host.
- In a task, the questions (the page to answer, whether a host may load with the user's
  session) go out through `input_required`, still within five minutes each. Each one is still an
  `elicitation/create`, which the host hands to the same handler that shows the user a plain
  call's question: only the user answers it, as before.
- The task lives 15 minutes, past the longest call: those two 5-minute waits and the page loads.
  rmcp fails a task still running past it at the next task request (it has no timer), and the
  call's own time limits end it before then. The host polls every two seconds, as often as ssoxy
  checks a page the user is answering.
- `tasks/cancel` drops the call, which closes its tab, as cancelling a plain call does.
- Every tool takes part, with no per-tool flag: a call becomes a task only by waiting.

## Consequences

- `mcp.rs` overrides `call_tool`, which `tool_handler` otherwise writes. Tasks live in
  `mcp/tasks.rs`.
- rmcp cancels a request's token once it answers, which a task outlives. So a call that may become
  a task stops when it's dropped, not on that token: before the handoff by the request's cancel,
  after it by the task's.
- A question that times out stays listed in the task's `inputRequests` until the call ends:
  rmcp 3.12.1 has no way to take one back.
- Behind MCPProxy nothing changes until MCPProxy passes tasks on, and its two-minute
  `call_tool_timeout` still cuts long waits.
