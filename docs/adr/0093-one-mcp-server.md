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
  didn't declare.
- [Claude Code](https://code.claude.com/docs/en/mcp) shows both forms and URLs, and cuts server
  instructions and tool descriptions at 4,096 characters.
  [Claude's connectors](https://claude.com/docs/connectors/building/elicitation) note that a
  non-interactive run has nobody to answer.
- [`rmcp`](https://github.com/modelcontextprotocol/rust-sdk/blob/main/crates/rmcp/CHANGELOG.md)
  3.13.0, which ssoxy already uses, has all of it (`InputRequiredResult`, tool annotations,
  structured output, tasks, progress, the skills extension), so nothing was bumped.

## Decision

`ssoxy mcp` with no URL is the server. `ssoxy web mcp` is gone (ssoxy is before 1.0).
`ssoxy mcp URL` stays: it presents another server's tools, and merging other people's servers is a
gateway's job, not ssoxy's.

Four tools join the web and API ones. They are separate tools because their annotations differ.

| Tool | Does | Read-only |
|------|------|-----------|
| `status` | the method, the extension, the allow list, why a given address would fail, and what was refused in the last day | yes |
| `request_access` | asks the user to let ssoxy use their session on up to 20 hosts | no |
| `read_log` | the local log, as `ssoxy log --json` | yes |
| `request` | one `GET` with the user's session, to an allowed host | yes |

### `request_access`

- The agent never grants. It names addresses; ssoxy asks the person: the host's form (an approval
  with no fields), else ssoxy's own dialog, else it answers `site_not_allowed` with the command to
  run. `--ask never` and `CI` turn the dialog off, as everywhere.
- On 2026-07-28 the question goes back as `InputRequiredResult`. `requestState` is a random,
  single-use id that ssoxy maps to the hosts the question listed, so a client can't turn a yes for
  some hosts into a yes for others, or replay it.
- Exact hosts, never `*.domain` or `*`: a wildcard stays something a person types. The text of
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
  the popup ([ADR 0061](0061-open-the-popup-for-the-allow.md)) and waits up to 5 minutes, with progress, then says
  what to click.

What this trusts is the MCP host to show the question to a person. A host that answers elicitations
by itself grants by itself, which was already true of the web tools' question. An agent with a shell
can run `ssoxy allow add` through a pseudo-terminal ([ADR 0051](0051-terminal-dashboard.md)); this adds no
way past that.

### `request`

`fetch` loads a page in a browser and returns Markdown, so an agent had no cheap way to read a JSON
API that has no recipe. `request` runs `ssoxy request`, so the allow list, the extension, expiry and
the per-host limits of ADR 0092 apply to it as to any command.

It is `GET` only, takes no headers or body, and returns the status and the body, never the response
headers (they can hold cookies). Writes stay where a person sees each one: `ssoxy request` in a
terminal, the API tools a recipe declares, and `run_action`, which asks. A generic write tool would
let an agent that read a hostile page change anything on every allowed host. It is left out under
`capture`, which `ssoxy request` can't use.

### `status`

`refused` comes from the local log ([ADR 0042](0042-one-local-log.md)): the latest refusal per tool
or command, host and reason in the last 24 hours, so an agent can say what it couldn't read and
ask for it in one go.

Under the extension it asks the extension whether it may read the address, without opening the popup.
A refusal lists the host under "Requested by ssoxy" there, as `fetch` already does, so it is still
marked read-only.

## Alternatives

- **A second server for control tools:** what the owner asked to avoid.
- **URL-mode elicitation for the permission:** it is for what must not pass through the client, such
  as credentials. This is a yes or no about the user's own machine, with no page to open.
- **`request` with any method, confirmed by elicitation each time:** people stop reading a question
  that comes on every call.
