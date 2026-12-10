# Benchmarks

Numbers behind [Why ssoxy](https://ssoxy.felipecrs.com/why/alternatives/): the same tasks through
ssoxy and through the alternatives an agent would use, measured without a model.

```sh
cd benchmarks
mise install        # the pinned versions in mise.toml: ssoxy, Playwright MCP, Chrome DevTools MCP,
                    # mcp-grafana, argocd-mcp, Node
mise run bench      # five runs of every flow, about 15 minutes; writes results/DATE.json
mise run report     # results/DATE.md, the tables the page shows
```

You need Chrome installed, and a network that reaches Wikipedia, MDN, the Rust book, kubernetes.io,
docs.python.org, github.com, play.grafana.org and cd.apps.argoproj.io. `mise run bench web` (or
`apps`, `session`) runs one section, and `--runs 1` runs each flow once instead of five times.

## What it measures

Each flow is the shortest list of tool calls that answers the task, sent to a real MCP server by
a small client (`lib/mcp.mjs`) that speaks the stdio protocol with no dependencies. No model runs, so:

- **Tokens** are what the agent's context would receive: the UTF-8 bytes of the tool result's text,
  divided by 4, which is a rough rule and not any model's tokenizer. An image costs the tokens
  [Anthropic documents](https://platform.claude.com/docs/en/build-with-claude/vision) for its
  size (width x height / 750, at most 1,600). The tool definitions each server announces count
  too, listed on their own.
- **Time** is the wall time of the flow on a running server, from the first call to the last answer.
  Every read opens its page in a new isolated browser context, which is what ssoxy does, so no path
  profits from a cache another read warmed. The wait an agent needs while a single-page app renders
  (8 seconds for Grafana and Argo CD) is left out of the time. Starting a server is listed apart.
- **Reads that worked** counts a run only when the answer holds text that must be on the page, so
  a bot check, a login page or an empty page is a failure.
- **Answer found** is the share of a ground truth (the dashboard's panel titles, the application
  names, both read from the app's own API) that appears in what the agent got. The report shows
  the median and the lowest run, and how many runs held the whole answer.

A real agent spends more than these flows: it decides what to click, reads a snapshot to find the
page's next link, and retries. The browser numbers are a floor for that reason. They also assume
the agent already knows the address, which an agent using the API tool does not have to.

## What stays off your machine's desktop

Every server starts headless on a throwaway profile (`--isolated`, ssoxy's own temporary profile).
Nothing touches your browser or its sessions, your ssoxy config or the extension: ssoxy runs with
`SSOXY_NO_OPEN=1`, its own `SSOXY_HOME`, `SSOXY_CONFIG` and an `SSOXY_ENDPOINT` nobody listens
on, and `ssoxy run` gets `--seed-cookie` in place of a browser's cookie store. That flag is in a
build with the `test-hooks` feature only: put one first on `PATH` (`cargo build --release --features
test-hooks`).

`ssoxy web` could read your browser's cookies if a site in its catalog showed it a sign-in page. So
it runs with `HOME`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA` and the XDG folders pointing at an
empty folder. Before every start of `ssoxy web mcp`, the benchmark runs `ssoxy cookies` in that
same environment against the Chrome its config names, and stops unless ssoxy answers
`no chrome profile was found` (`assertNoRealCookies` in `lib/paths.mjs`). A machine where the
override doesn't hide the profile, for example one with a `UserDataDir` browser policy, stops there
and no benchmark runs. The check covers Chrome, the only browser the config names, and it was
tried on Windows 11, where it passes with the override and stops when a made-up profile is put in
the override folder. It reads no cookie values.

## Layout

| Path | What |
|------|------|
| `run.mjs` | Runs the sections, writes `results/DATE.json` |
| `report.mjs` | Turns a results file into Markdown tables |
| `tasks/web.mjs` | Reading six public pages, and a site search |
| `tasks/apps.mjs` | Grafana and Argo CD, through their MCP servers behind `ssoxy run`, and through a browser |
| `tasks/session.mjs` | What each path hands the agent once the session has ended |
| `lab/` | The fake app and the small MCP server the session task uses |
| `lib/` | The MCP client, the flows, how each server starts |
| `results/` | The published runs. `2026-12-09-run-1.json` is an earlier run of the same flows, with a 4-second wait and a warm browser, kept because one Grafana snapshot in it found 1 of 7 titles |

## Limits

- Grafana and Argo CD are public demos that need no sign-in, so ssoxy's proxy carries one made-up
  cookie and changes nothing in the answers. The comparison is what the agent reads, not how
  ssoxy signs in; the SSO lab ([docs/e2e-tests.md](../docs/e2e-tests.md#the-sso-lab)) covers that.
- The session task measures what the agent is told when the session has ended, with a toy MCP
  server (`lab/mcp-server.mjs`) that returns the app's error text. Real servers differ in what they
  do with a 401. Nobody signs in again there, so it doesn't measure recovery.
- Search engines are not measured: a live bot-check test belongs to a person, and
  [ADR 0017](../docs/adr/0017-web-tools.md) has the measurements already.
- Claude in Chrome and the other agents that drive your own, visible browser can't run headless,
  so they are described on the page and not measured.
- Run on Windows. The commands are the same on Linux and macOS, but the numbers were not taken there.
