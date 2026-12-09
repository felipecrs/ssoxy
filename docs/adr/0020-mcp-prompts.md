# ADR 0020: ssoxy-webtools adds prompts and stderr lines, not tasks, Apps or MCP log messages

Status: accepted (2026-12-04). Partly superseded by ADR 0023 (2026-12-05): calls that wait for the user become MCP tasks for hosts that declare them.

## Context

The owner's feedback on ssoxy-webtools suggested four newer MCP features:

- tasks for long waits;
- an MCP App that shows `search_products` as a table;
- prompts such as `compare-prices`, with argument completion;
- debug details (the profile that served a page, the fallbacks, the retries) as log messages.

The owner reaches ssoxy-webtools from Claude Code through MCPProxy and also uses Claude Desktop. A
feature helps only if one of these hosts uses it and MCPProxy passes it on. rmcp 3.12.1, which ssoxy
already uses and is the latest release, implements all four, so building any of them is cheap.

What each of them does with the four, on 2026-12-04. Claude Code 2.1.337 and Claude Desktop
18.35363 were checked by reading their bundles. MCPProxy was read at `0c25b15`, v0.76.0 plus 28
commits; the owner runs v0.74.0-dev.

| Feature | MCP 2026-07-28 | Claude Code | Claude Desktop | MCPProxy |
|---|---|---|---|---|
| Prompts | Core | Slash commands | Prompt menu | Forwarded as `<server>__<prompt>` with `aggregate_upstream_prompts: true` (off by default) |
| Completions | Core | Asks only for resource templates | No call found | Not implemented ([#1970](https://github.com/smart-mcp-proxy/mcpproxy-go/issues/1970)) |
| Log messages | [Deprecated](https://modelcontextprotocol.io/specification/2026-07-28/deprecated): "log to `stderr`" | Never sets a level, shows none | No call found | Only to sessions that sent `logging/setLevel`, from v0.76.0 |
| Tasks | [Extension](https://modelcontextprotocol.io/extensions/tasks/overview) | Supported | Not listed | Modeled in `internal/mcptasks`, imported by nothing: calls stay synchronous, two minutes at most |
| MCP App | [Extension](https://modelcontextprotocol.io/extensions/apps/overview) | Only with `CLAUDE_CODE_MCP_APPS_HOST` | Supported | Drops tool `_meta`, where `ui.resourceUri` lives ([#2042](https://github.com/smart-mcp-proxy/mcpproxy-go/issues/2042)) |

## Decision

- A `compare-prices` prompt (`product`, optional `stores`). It asks the agent to call
  `search_products` by price with full detail, leave out other products and repeated listings,
  check `cashback` for the three cheapest stores, and answer with a table. Unknown store ids fail
  with the list of valid ones, as `search_products` does.
- Completions for `stores`. They come from the loaded catalog, the user's own stores included,
  never from a list in code. No host the owner uses asks for them yet, but they are core MCP and
  take a few dozen lines.
- In `mcp`, one stderr line per browser a page tried (`ssoxy-webtools: <host> in <browser>:
  loaded`, or the failure's code and message), in place of MCP log messages, as the spec advises.
  MCPProxy keeps stderr in `server-<name>.log` and Claude Code keeps it in its MCP logs, so the
  owner can see which profile served a page and what fell back, with no host support. The line
  folds its white space and stops at 300 characters, so page text in a message can't start a line
  of its own. The commands write none: their stderr is the user's terminal.
- No tasks for now. Claude Code would poll a task, but MCPProxy never hands one on: it calls
  ssoxy synchronously and returns one result. Revisit when MCPProxy wires `internal/mcptasks`, or
  when the owner connects ssoxy-webtools to Claude Code directly. A captcha wait can last five
  minutes, longer than MCPProxy's two-minute `call_tool_timeout`, so that wait is the first
  candidate.
- No MCP App. The only host that would render it is Claude Desktop, and MCPProxy drops the
  `_meta` that points to the App. An App is HTML and JavaScript, plus a `ui://` resource to keep
  up, with nobody to see it today.

## Consequences

- `get_info` in `mcp.rs` declares `prompts` and `completions` itself: rmcp's `tool_handler` and
  `prompt_handler` macros don't declare `completions`.
- A wrong argument, such as an unknown store id, fails `prompts/get` with -32602 and the tools'
  `{"error": Failure}` (`invalid_input`) as its data.
- Prompts live in `crates/webtools/src/mcp/prompts.rs`. A new prompt is an `#[prompt]` method
  there, and its argument completions go in the `completions` match.
- Behind MCPProxy the prompt needs `"aggregate_upstream_prompts": true`. Measured with the owner's
  MCPProxy v0.74.0-dev, in a private instance: `ssoxy__compare-prices` listed, `prompts/get`
  answered, `completion/complete` refused with -32601 "completions not supported". In the same
  run a `fetch` through `call_tool_read` left `ssoxy-webtools: example.com in ssoxy's own
  profile: loaded` in `server-ssoxy.log`.
- MCPProxy doesn't pass on the server instructions in its `retrieve_tools` mode either. The tool
  descriptions repeat what matters, and an issue for MCPProxy is drafted.
