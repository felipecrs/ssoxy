# ADR 0093: One MCP server, `ssoxy mcp`, with tools to control ssoxy

Status: accepted (2026-12-27).

## Context

ssoxy is mostly used by agents, and it had two MCP commands to explain: `ssoxy web mcp` (the web and
API tools) and `ssoxy mcp URL` (a bridge to somebody else's server). Anything an agent wanted to do
about ssoxy itself (see why a site fails, ask to be allowed, read the log) needed a shell. The owner
asked for one server for everything ssoxy exposes, with the permission asked through MCP.

What the protocol and the hosts offer today:

- MCP [2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/changelog) has no
  server-initiated requests: a server asks the user by answering a call with
  [`InputRequiredResult`](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr),
  and `requestState` comes back from the client, so it must be treated as attacker-controlled.
- [Form elicitation](https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation)
  with `"properties": {}` is how to ask only for approval. A server must not send a mode the client
  didn't declare. [Codex](https://github.com/openai/codex/blob/1febf8ac6c58811497013493c99c1983bc0ab2e7/codex-rs/codex-mcp/src/elicitation.rs)
  (`can_auto_accept_elicitation`) accepts such a form by itself, with no person, when its approval
  policy is `never` and it may write the whole disk or runs in an external sandbox.
- [Claude Code](https://code.claude.com/docs/en/mcp) shows both forms and URLs, and cuts server
  instructions and tool descriptions at 4,096 characters (2,048 before 2.1.296).
  [Claude's connectors](https://claude.com/docs/connectors/building/elicitation) note that a
  non-interactive run has nobody to answer.
- [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk/blob/main/crates/rmcp/CHANGELOG.md)
  3.16.0, which ssoxy uses, has all of it (`InputRequiredResult`, tool annotations,
  structured output, tasks, progress, the skills extension), so nothing was bumped.

## Decision

`ssoxy mcp` with no URL is the server. `ssoxy web mcp` is gone (ssoxy is before 1.0).
`ssoxy mcp URL` stays: it presents another server's tools, and merging other people's servers is a
gateway's job, not ssoxy's.

Three tools join the web and API ones. They are separate tools because their annotations differ.

| Tool | Does | Read-only |
|------|------|-----------|
| `status` | the method, the extension, the allow list, why a given address would fail, and what was refused in the last day | yes |
| `request_access` | asks the user to let ssoxy use their session on up to 20 hosts | no |
| `read_log` | the local log, as `ssoxy log --json` | yes |

### `request_access`

- A public page loads without asking ([ADR 0094](0094-pages-that-need-no-session-never-ask.md)),
  so this is for what needs the session: a call that ends `site_not_allowed`, the signed-in view,
  an API tool. The tool's description and the server instructions say so. `status` also says when
  [`limits`](0092-read-only-hosts-and-paths.md) rules an address out.
- The agent never grants. It names addresses; ssoxy asks the person: the host's form, else ssoxy's
  own dialog, else it answers `site_not_allowed` with the command to run. `--ask never` and `CI`
  turn the dialog off, as everywhere.
- The form has one required choice, "No" (listed first) or "Always allow", and only an accepted
  "Always allow" counts. Not an approval with no fields: Codex accepts that one by itself (above),
  and the hosts would land in `allow` with nobody asked.
- Only an accept or a decline is an answer. A question closed, left unanswered or failed by the
  host is not a "no", and the next call asks again. A "no" holds until the server restarts, for
  `request_access` and the web tools' question alike: otherwise text a model read could keep
  asking until one mis-click.
- A decline that comes within a second of the question is no answer either (amended 2026-12-31): a
  headless [Agent SDK](https://code.claude.com/docs/en/agent-sdk/mcp) session, with nobody there,
  declines by itself at once, and that was remembered as the user's "no". The protocol has no field
  that tells the two apart, and no person reads a question and declines it that fast. It holds for
  the web tools' questions too, and after one ssoxy shows no Allow card
  ([ADR 0095](0095-allow-from-the-card.md)) and waits for none: nobody is there to click it. A
  host that takes longer than that to decline by itself is still taken at its word.
- On 2026-07-28 the question goes back as `InputRequiredResult`. `requestState` is a random,
  single-use id that ssoxy maps to the hosts the question listed, so a client can't turn a yes for
  some hosts into a yes for others, or replay it.
- Exact hosts, never `*.domain` or `*`: a wildcard stays something a person types. Only letters,
  digits, `.`, `-`, `_` and bracketed IPv6: a URL's host may also hold `;`, `$` or `&`, which a
  shell would read in the `ssoxy allow add` line the user may paste. The text of
  the question is ssoxy's alone. There is no `reason` argument, since a model that read a hostile
  page would write it. An international domain shows as punycode.
- One question takes a list. Research across many sites otherwise asks once per site, and a person
  stops reading. The question names every host, and one yes or no answers for all of them. The cap
  of 20 is how many requests the extension's popup lists. The popup's own "Allow all" stops at 5
  sites (ADR 0061), so past that the click is per site; that limit is the browser-side guard and
  stays.
- A yes writes `allow` ([ADR 0040](0040-one-allow-list.md)), as the "Always allow" answer of the web
  tools already did. There is no "once": it would die with the next reload of the server
  ([ADR 0084](0084-reload-a-running-mcp-server.md)).
- Under the `extension` method the browser also has a permission that only a click gives. ssoxy opens
  the popup ([ADR 0061](0061-open-the-popup-for-the-allow.md)) and waits, with progress, then says what to click.
  The notice with that goes out once per host in five minutes (amended 2026-12-31), as long as the
  popup doesn't come forward again ([ADR 0103](0103-two-clicks-to-allow.md)):
  an agent that calls again doesn't notify the user again.
- Every wait, for the form, the dialog or the click, ends when the call's time does
  ([ADR 0091](0091-a-call-answers-before-its-host-gives-up.md)): 45 seconds, or 5 minutes in a task.
  No answer in that time is no "no": the answer says so, and the next call asks again. An
  exchange with the extension, which may take a minute by itself, is given up on then too.

What this trusts is the MCP host to show the question to a person. A host that fills in a required
choice by itself grants by itself, which was already true of the web tools' question. An agent with a shell
can run `ssoxy allow add` through a pseudo-terminal ([ADR 0051](0051-terminal-dashboard.md)); this adds no
way past that.

### No `request` tool

A first version had one: a `GET` with the user's session that returned the raw body. `fetch`
already reads an API's address: what isn't HTML loads in a browser, which shows it as text. Under
`extension`, the default, that is the user's browser, with their session. Under `cookies`, ssoxy
loads it without one and brings the session in when the answer is a `401` or `403` with a short
body. An API that answers a signed-out caller `200` with less data is read signed out there, and
under `capture` a bare `401` never brings the session in; `ssoxy request` covers both. So the tool
added two risks for little: a `GET` can change something, as a one-click link does, so it could not
honestly be read-only, and a raw body hands the model whatever tokens it holds. `ssoxy request` in
a terminal and the API tools a recipe declares stay.

### `status`

`refused` comes from the local log ([ADR 0042](0042-one-local-log.md)): the latest refusal per tool
or command, host and reason in the last 24 hours, so an agent can say what it couldn't read and
ask for it in one go.

Under the extension it asks the extension whether it may read the address, in `allow` or not
(amended 2026-12-31, issue 468): a page load goes by the browser's permission for the site, so
`status` that looked only at `allow` told the user ssoxy couldn't use a session it was using. The
look neither opens the popup nor lists a refusal under "Requested by ssoxy", since an agent must
not add rows for any address it names: it is a `read` of a tab the extension doesn't keep, with
`listed: false` ([ADR 0094](0094-pages-that-need-no-session-never-ask.md)), which the extension answers
`tab_gone` once past its permission check, so no page loads and no new extension release is needed.
An extension before 0.18.0 ignores `listed` and lists the refusal. The cookie count is asked only
when that look says yes.

## Alternatives

- **A second server for control tools:** what the owner asked to avoid.
- **URL-mode elicitation for the permission:** it is for what must not pass through the client, such
  as credentials. This is a yes or no about the user's own machine, with no page to open.
- **A write tool confirmed by elicitation each time:** people stop reading a question that comes on
  every call.
