# ADR 0091: A tool call answers before its MCP host gives it up

Status: accepted (2026-12-27). Comes from [#392](https://github.com/felipecrs/ssoxy/issues/392) and
[#391](https://github.com/felipecrs/ssoxy/issues/391). Amends ADR 0049 (wait for the allow).

## Context

`ssoxy web mcp` waited up to five minutes for the person, for their Allow in the extension or for
a check in a tab. MCP hosts give a call up sooner, so the agent got "timed out": no
`site_not_allowed`, no host, nothing to tell the person. The log said `failed (other)`.

What a server can do to keep a host waiting, and why none of it works for every host:

- **Progress notifications.** The spec only says a client
  [may](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle#timeouts) restart
  its timer on progress. The TypeScript SDK gives a request
  [60 seconds](https://github.com/modelcontextprotocol/typescript-sdk/blob/09a097deb995baa66467bf044d21b62c1f9a0eef/packages/core-internal/src/shared/protocol.ts#L115)
  by default and doesn't restart it unless the caller asks. MCPProxy forwards progress, and its
  [deadline](https://github.com/smart-mcp-proxy/mcpproxy-go/blob/43eff3d1c77dab81360ef26291d915f4e2d4473d/internal/upstream/core/client.go#L827-L837)
  stays.
- **Elicitation**, which ssoxy already uses. MCPProxy's
  [documentation](https://github.com/smart-mcp-proxy/mcpproxy-go/blob/43eff3d1c77dab81360ef26291d915f4e2d4473d/docs/features/client-requests.md#limits)
  says its call timeout (2 minutes) "bounds how long the user has to answer". Codex stops its own
  timer while a question is open, which no other host promises.
- **Tasks** (ADR 0023) solve it for hosts that take them. MCPProxy does not.

## Decision

- A tool call that is no task waits for the person until **45 seconds** after it started, then
  answers `needs_user` or `site_not_allowed`, naming the host and saying to call again. 45 seconds
  is under the SDK's 60, and leaves room to read the page after the wait.
- A tab with a check stays open for them when somebody was asked and the wait ran out, and the
  next call of that host takes it up. Another load of the host closes it only once a look shows
  that it no longer needs them. One tab stays per host: of two, the one held first. The
  extension closes it after six minutes in any case.
- A check that passes by itself still gets its 8 seconds of looks, so a call that meets one late
  can answer that much after the 45. In a call that is no task, the looks end 2 seconds before the
  [limit on loads](#page-loads-end-too-amended-2026-12-27), so a check met more than 90 seconds in
  gets fewer of them, or none, and is answered as `needs_user` rather than `timed_out`.
- The question to the host is withdrawn half a second before. That is no "no": the next call asks
  again. (rmcp tells the host a request is over only when rmcp's own timeout ends it.)
- The `ssoxy request` that an API tool starts waits no longer than what is left of the call
  (`SSOXY_WAIT_S`).
- A call the host cancels while it waits is logged as what it waited for. Two are not, and
  still say `failed (other)`: an API tool's, whose wait is in the `ssoxy request` it starts,
  which the call cannot tell from a slow request, and one waiting on another call's load of
  the same page.
- A task keeps the five minutes, and so do `ssoxy web`, `run` and `request` on the command line.
- `run_action` keeps them too: it changes the person's account, and its confirmation and waits
  were left as they were. A host can still give such a call up first.
- A look that finds a check gone is not enough (#391): reading the asked page loads it, and a site
  may send that load back to the check. When a look then shows it again, the tab stays the
  person's, up to three reads in one wait.

## Consequences

- With a host without tasks, a person slower than 45 seconds needs a second call. Before, the
  agent got a timeout and the person's answer changed nothing.
- The card that asks for an Allow goes away with the call's wait, so after 45 seconds, and the
  next call shows it again.
- A host that gives a call less than 45 seconds still times out.
- A page load gets longer than a wait does: see below.
- The wait is counted from the start of the call, so a call that loads slowly for a while leaves
  less of it for the person.

## Page loads end too (amended 2026-12-27)

The 45 seconds end waits for the person only. Nothing ended the loads themselves. One exchange with
the extension is bounded (45 s in the host, 60 s in ssoxy), but several add up: a wait for one of
the four tabs behind other calls, a redirect from site to site, a walk over results pages, the
cashback lookups, another call's load of the same page.

- A tool call that is no task stops waiting for any page load **100 seconds** after it started, and
  that load is `timed_out`. A search of many sources keeps what did load.
- A host that takes tasks gets the same until its call has become a task: a page that hangs with
  nobody to wait for makes none.
- `run_action` has no such limit: cut after a click, it would leave the outcome unknown, and the
  agent might run it again. An API tool's request is no page load, and has none either.
- A load that ssoxy stopped waiting for ends by itself in the browser, and its tab closes (a tab
  kept at a check, after six minutes). Until the extension answers, it keeps its place among the
  four tabs.

Why 100: mcpproxy ends a tool call after 120 seconds unless `call_tool_timeout` says more, and
[#392](https://github.com/felipecrs/ssoxy/issues/392) reports calls ending there. 100 leaves 20
seconds of margin under it, and a slow page most of that time to load.

So a host that gives a call less than 100 seconds, such as the TypeScript SDK's 60, can still give up
on a slow load. A limit under 60 would cover it, but would fail slow pages that would have loaded.
