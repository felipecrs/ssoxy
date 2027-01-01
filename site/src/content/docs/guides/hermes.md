---
title: Use ssoxy with Hermes Agent
description: Add ssoxy's web tools to Hermes Agent as a plugin or an MCP server, and send its own page fetch to your browser with a hook.
sidebar:
  order: 3.8
---

[Hermes Agent](https://github.com/NousResearch/hermes-agent) can use ssoxy in two ways: as an MCP
server, so the agent can search the web and read pages through your own browser with your session
(`ssoxy mcp`); and with a **hook** that stops Hermes' own `web_extract` for a site you allowed
and tells the agent to use ssoxy, which reads it signed in. Hermes' fetch has no session, so it gets
a login page or a captcha there.

It needs [ssoxy installed](/getting-started/install/) and [`ssoxy web` set up](/web/).

## Which Hermes

Hermes 1.0 or newer, from [its releases](https://github.com/NousResearch/hermes-agent/releases) or
its installer. The `hermes-agent` package on PyPI is stale (0.19.0 in December 2026) and has no
portable plugins, so don't install it from there.

Everything here was tried with Hermes 1.0.3 on Windows on 2026-12-14, and no other version: that
portable plugins work from 1.0 on is read from the release notes and the source, not tried. Linux
and macOS were not tried either: where this page says what Hermes does there, it is from Hermes'
source.

## Add the MCP server

Pick one.

### The plugin

The plugin adds the `ssoxy mcp` server and ssoxy's skill. From ssoxy 0.12.3 on it installs with:

```sh
hermes plugins install felipecrs/agent-plugins/plugins/ssoxy
hermes plugins enable ssoxy
```

(Hermes' security scan refuses the plugin published by earlier versions.) Hermes installs a plugin
switched off, and a running gateway needs a restart to see it. The tools are named
`mcp__ssoxy__fetch`, `mcp__ssoxy__search`, and so on, and the skill is `ssoxy:ssoxy-connect` (its
`references/` files are readable by the agent). `hermes mcp list` doesn't show a plugin's server,
only the ones in `config.yaml`; `hermes plugins list` does show the plugin.

The plugin's server has the `timeout: 900` of the entry below, set in the plugin's `plugin.json`
(plugins published by earlier ssoxy versions don't have it). It has no `env:` block: a plugin can't
forward variables from Hermes' environment. The tools work without one; add a server of the same
name to `config.yaml` when you need the variables. That entry replaces the plugin's entirely, with
no merging, so it is the entry in the next section.

### An entry in `config.yaml`

This is the entry to use for the web tools when you need the environment, or the longer timeout
without the plugin. It goes under `mcp_servers:` in `config.yaml` (`~/.hermes/config.yaml`,
`%LOCALAPPDATA%\hermes\config.yaml` on Windows):

```yaml
mcp_servers:
  ssoxy:
    command: "ssoxy"
    args: ["mcp"]
    timeout: 900
    env:
      "SSOXY_HOME": "${SSOXY_HOME}"
      "SSOXY_CONFIG": "${SSOXY_CONFIG}"
      "DISPLAY": "${DISPLAY}"
      "WAYLAND_DISPLAY": "${WAYLAND_DISPLAY}"
      "XAUTHORITY": "${XAUTHORITY}"
      "DBUS_SESSION_BUS_ADDRESS": "${DBUS_SESSION_BUS_ADDRESS}"
```

Two of its parts are Hermes' alone:

- **`env:`.** Hermes starts an MCP server with `PATH`, `HOME`, `USER`, `LANG`, `TERM`, `TMPDIR`,
  `XDG_*` and, on Windows, `APPDATA`, `LOCALAPPDATA`, `USERPROFILE`, `SYSTEMROOT` and a few more,
  plus the entry's `env:`, and nothing else. So `SSOXY_HOME`, `SSOXY_CONFIG` and, on Linux,
  `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY` and `DBUS_SESSION_BUS_ADDRESS` don't reach ssoxy unless
  the entry forwards them. `"NAME": "${NAME}"` takes the value from Hermes' environment, and a
  variable that isn't set there is left out, not passed as the text `${NAME}`. A plugin's `mcp.json`
  can't forward anything (it expands only its own `${PLUGIN_ROOT}` and `${PLUGIN_DATA}`).
- **`timeout`.** Hermes cuts an MCP tool call at 300 seconds unless the entry says more. A call of
  `ssoxy mcp` that waits for you, to click Allow in the extension or to answer a check, answers
  by itself 45 seconds after it started (`run_action` doesn't), and the next call picks up
  ([ADR 0091](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0091-a-call-answers-before-its-host-gives-up.md)). A page still loading 100 seconds into such a call is `timed_out`.
  The 900, which the plugin sets too, is room for `run_action` and, if Hermes takes MCP tasks, for
  the five minutes a task waits. No model session was run to see a call cut at
  300.

Hermes expands `${VAR}` in **every** string value of `config.yaml`, not only in `env:`, so a literal
`${` in an argument or a URL is replaced from Hermes' environment.

Alternatively, `hermes mcp add` writes an entry for you, with `--env KEY=VALUE` **before** `--args`,
which takes the rest of the line as the command's arguments:

```sh
hermes mcp add ssoxy --command ssoxy --env SSOXY_HOME=/path/to/ssoxy --args mcp
```

It writes the values you give literally, and no `timeout`, so edit the file for the rest. It also
needs Hermes' `mcp` Python package, which a fresh install may not have in its runtime environment:
without it the command says "requires the 'mcp' Python SDK".

If `ssoxy` on your `PATH` is a [mise shim](/guides/install-tools/), it runs `mise`, and Hermes'
filtered environment doesn't pass the variables mise needs. On the Windows machine tried, `MISE_DATA_DIR`
was set in the shell and Hermes dropped it: the shim never answered (`hermes mcp test` ended with
"timed out after 30s") and answered at once once the entry passed `MISE_DATA_DIR` in its `env:`. Name
the real program instead of the shim: the `command` printed by `ssoxy mcp config --host hermes --absolute <any
site>` is its full path (so are `where ssoxy` and `mise which ssoxy`).

### A site of your config file

For a site of your [config file](/reference/configuration/) (an MCP server that `ssoxy run` or
`ssoxy mcp <url>` puts behind your session), print its entry and merge it into `mcp_servers:`:

```sh
ssoxy mcp config --host hermes app
```

See [Add a site to an MCP host](/guides/mcp-host-config/#hosts) for what it prints. It has the same
`env:` block and no `timeout`: those servers answer at once.

## Send Hermes' page fetch to ssoxy

The hook runs before `web_extract`. It stops the call when a page of it is on a host you
[allowed](/reference/configuration/#allowed-sites) or on one of ssoxy's [catalog](/web/sites/),
and `ssoxy web` can load pages now (with the
[browser closed](/web/browsers/#with-your-browser-closed), only catalog pages that load without it). The agent reads a message that names `ssoxy web fetch '<url>'`
for each such page, and the `fetch` tool of the MCP server. If the agent calls `web_extract` again
with the same pages, or with the pages ssoxy knows, it goes through, so a page ssoxy can't read
never traps it. A call that mixes pages is stopped for the ones ssoxy knows; the others are left to
`web_extract`.

Add this to `config.yaml`:

```yaml
hooks:
  pre_tool_call:
    - matcher: "web_extract|web_search"
      command: "ssoxy hook pre-tool-use --host hermes"
      timeout: 20
```

`web_search` is left alone unless you set `"hook": { "search": true }` in ssoxy's
[config file](/reference/configuration/); a call the hook leaves alone prints nothing and goes
through. `"hook": { "fetch": false }` turns the fetch side off. If `ssoxy` is missing, slow or
fails, Hermes lets the call through: a hook that fails stops nothing unless its entry says
`fail_closed: true`, which this one shouldn't.

Hermes runs a hook only after you approve it, once per command:

1. start Hermes once with `hermes --accept-hooks`; or
2. set `HERMES_ACCEPT_HOOKS=1`; or
3. put `hooks_auto_accept: true` at the top of `config.yaml`; or
4. answer the prompt of the first foreground `hermes chat`.

A gateway has nobody to ask, so for one use 1, 2 or 3 (that a gateway never prompts is read from
Hermes' source, not tried). Without approval Hermes skips the hook, says so in its log, and the call
goes through. `hermes hooks list` shows whether a hook is approved, and
`hermes hooks test pre_tool_call --for-tool web_extract` runs it on a made-up call.

Unlike an MCP server, a hook gets Hermes' whole environment, so `SSOXY_HOME` and the others reach
it without any `env:` block, and a bare `ssoxy` behind a shim works there (it took 0.6 s).

## What was checked

On Windows, with Hermes 1.0.3 and no model:

| What | Result |
|---|---|
| `hermes plugins install` of the plugin, `validate`, `enable` | The server and `ssoxy:ssoxy-connect` load, and the tools register |
| The tools Hermes registers for `ssoxy web mcp`, now `ssoxy mcp` | `mcp__ssoxy__fetch`, `search`, `probe`, `list_actions`, `run_action`, `search_*`, plus Hermes' own `list_resources` and three more |
| The YAML of `ssoxy mcp config --host hermes` | Hermes reads it; `SSOXY_HOME` and the other set variables reach the server, an unset one is left out |
| A `config.yaml` server of the same name as the plugin's | Hermes keeps the config entry as written: nothing of the plugin's is merged into it (read in the source and run with the plugin enabled) |
| `hermes mcp list` with the plugin enabled | Lists only the servers of `config.yaml`; the plugin's `ssoxy` is not there |
| `${VAR}` in `config.yaml` | Expanded in `args` and `url` values too, from Hermes' environment; an unset one in those stays as the text `${NAME}` |
| `timeout` in `plugin.json` (`extensions."com.nousresearch.hermes".servers.ssoxy`) | `hermes plugins validate` passes with 900 and fails with -1; loading the plugin gives its server `timeout: 900.0` |
| The hook, through Hermes' own hook runner and its tool dispatcher | A call with two pages, one of them allowed, is blocked with the message; the same call again goes through; with no extension connected, nothing is blocked; `web_extract` is registered without any search API key |

Not tried: a real model calling any of this, Linux and macOS, a call that waits for Allow against
`timeout: 900`, and the plugin's server beyond tool registration and its timeout.

For the reasoning behind each choice, see
[ADR 0062](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0062-hermes-agent.md).
