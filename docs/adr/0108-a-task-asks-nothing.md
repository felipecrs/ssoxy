# ADR 0108: A task asks the MCP host nothing

Status: accepted (2026-12-31). Comes from [#478](https://github.com/felipecrs/ssoxy/issues/478).
Replaces the questions of [ADR 0023](0023-long-calls-as-tasks.md) and narrows
[ADR 0043](0043-ask-through-the-host.md).

## Context

A `search_products` call became a task, ssoxy asked a question through it, and Claude Code in the
desktop app cancelled the call. The agent got "Task cancelled: the task asked the user a question
that this session cannot show yet", with no products and no reason.

[Claude Code's documentation](https://code.claude.com/docs/en/mcp#answer-a-question-from-an-mcp-task)
says this is by design (read on 2026-12-31):

- "Outside an interactive terminal session, check whether you can answer, because some sessions
  cancel the task": `claude -p` and Agent SDK sessions cancel it without running the
  `Elicitation` hooks.
- In [VS Code and the desktop app](https://code.claude.com/docs/en/mcp#mcp-tasks-in-vs-code-and-desktop),
  Claude Code "asks the server to cancel the task if you decline or if no form or prompt opens". In
  the desktop app a prompt opens only while Claude is still replying.
- In [cloud sessions](https://code.claude.com/docs/en/mcp#mcp-task-questions-in-the-cloud),
  Cowork and scheduled tasks can't answer either.

A server can't tell these apart from a terminal that can. The capabilities are the same
(`elicitation` with `form`, and the tasks extension), and nothing in the
[tasks extension](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2663-tasks-extension.md)
says whether a task's `inputRequests` can be shown. It only says the client SHOULD answer them.

## Decision

- **A call that may turn into a task asks the host nothing**, before or after it becomes one. A
  wait no longer goes `input_required`. What doesn't need the host stays: the tab comes to the
  front, ssoxy tells the person, shows its Allow card and waits for the extension's popup. The task's
  status says what it waits for. The call goes on once the person has done it, or ends with the
  usual `needs_user` or `site_not_allowed` after five minutes, or at once when nobody can be told.
- **`request_access` asks on the call itself** (`input_required`,
  [MRTR](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr)), for hosts
  that take tasks too. The question comes before there is anything to make a task of, and the
  extension says a server should resolve such questions first. `run_action` already did this.
- Hosts older than 2026-07-28 are asked as before. They take no tasks: the extension is not defined
  for them (SEP-2663), so ssoxy makes none even when one declares it.

A host on 2026-07-28 takes no request from a server during a call (rmcp 3.16.0 refuses one,
`enforce_outbound_request`, and fills no `peer_info`, so ssoxy sees no elicitation mode there). So
for those hosts, `request_access` and `run_action` are the only questions left.

## Consequences

- A person at Claude Code in a terminal, which could show a task's question, gets a notification
  and the tab instead of a dialog. They can't say "no" to a wait from the host. Closing a check's
  tab ends that wait, and so does cancelling the task; the wait for the extension's Allow otherwise
  runs its five minutes (its card's × only hides the card).
- "Allow once" is offered nowhere in a task: ssoxy's card only adds the site to `allow`.
- ssoxy's question whether a site may load with the person's session is asked in no call of a
  2026-07-28 host. The card asks instead.
- `log.jsonl`'s `the host cancelled it` no longer comes from a question.

## Considered

- **Ask by the host's name** (every host but Claude Code). No: the same name is a terminal that can
  show the question and a desktop session that can't.
- **A setting to ask from tasks.** No: nobody is known to need it, and its default would be this.
- **End the load's call with `input_required` and start again after the answer.** Rejected by ADR
  0023 for a reason that holds: the call keeps a live tab, and a search of many stores would load
  them all again.
- **No tasks.** A call would hold the host, or end after 45 seconds
  ([ADR 0091](0091-a-call-answers-before-its-host-gives-up.md)), for a wait the person can end.

## Evidence

Read, not measured with a live host: the documentation above, the extension's text, rmcp 3.16.0's
`task_manager.rs` and `service/server.rs`. A fake 2026-07-28 host over stdio (`mcp/tasks.rs` tests)
sees a captcha's task go `working` to `completed` with the results, or with `needs_user` after five
minutes, never `input_required`; `request_access` answers `input_required` on the call.
