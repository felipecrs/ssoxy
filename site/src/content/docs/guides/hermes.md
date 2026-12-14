---
title: Use ssoxy with Hermes Agent
description: Add ssoxy's web tools to Hermes Agent as a plugin or an MCP server, and send its own page fetch to your browser with a hook.
sidebar:
  order: 3.8
---

[Hermes Agent](https://github.com/NousResearch/hermes-agent) can use ssoxy in two ways: as an MCP
server, so the agent can search the web and read pages through your own browser with your session
(`ssoxy web mcp`); and with a **hook** that stops Hermes' own `web_extract` for a site you allowed
and tells the agent to use ssoxy, which reads it signed in. Hermes' fetch has no session, so it gets
a login page or a captcha there.

It needs [ssoxy installed](/getting-started/install/) and [`ssoxy web` set up](/web/).

## Which Hermes

Hermes 1.0 or newer, from [its releases](https://github.com/NousResearch/hermes-agent/releases) or
its installer. The `hermes-agent` package on PyPI is stale (0.19.0 in December 2026) and has no
portable plugins, so don't install it from there.

These steps were tried with Hermes 1.0.3 on Windows on 2026-12-14. Linux and macOS were not tried:
where this page says what Hermes does there, it is from Hermes' source.

## Add the MCP server

Pick one.

**The plugin.** It adds the `ssoxy web mcp` server and ssoxy's skill:

```sh
hermes plugins install felipecrs/agent-plugins/plugins/ssoxy
hermes plugins enable ssoxy
```

Hermes installs a plugin switched off, and a running gateway needs a restart to see it. The tools
are named `mcp__ssoxy__fetch`, `mcp__ssoxy__search`, and so on, and the skill is `ssoxy:ssoxy-connect`
(its `references/` files are readable by the agent). `hermes mcp list` doesn't show a plugin's
server, only the ones in `config.yaml`; `hermes plugins list` does show the plugin. A server of the
same name in `config.yaml` replaces the plugin's entirely, with no merging.

If Hermes refuses the install with a security-scan verdict, pass `--force`, or set
`plugins.scan_on_install: false` in `config.yaml`. Hermes' scan reads the plugin's skill files, and
a verdict of "dangerous" is the one `--force` doesn't override.

The plugin starts `ssoxy web mcp` with nothing added to its environment, which is enough on
Windows. Where ssoxy opens a login page on your screen (Linux), or needs `SSOXY_HOME`, use one of the
next two and add the `env:` block described below.

**`hermes mcp add`.** Anything after `--args` is the server's command line, so `--env KEY=VALUE` goes before it:

```sh
hermes mcp add ssoxy --command ssoxy --args web mcp
```

**The entry from `ssoxy mcp config`.** For a site of your [config file](/reference/configuration/)
(an MCP server that `ssoxy run` or `ssoxy mcp` puts behind your session), print the entry in
Hermes' YAML and merge it into the `mcp_servers:` of `config.yaml`
(`~/.hermes/config.yaml`, `%LOCALAPPDATA%\hermes\config.yaml` on Windows):

```sh
ssoxy mcp config --host hermes app
```

See [Add a site to an MCP host](/guides/mcp-host-config/#hosts) for what it prints.

### Hermes filters the environment

Hermes starts an MCP server with `PATH`, `HOME`, `USER`, `LANG`, `TERM`, `TMPDIR`, `XDG_*` and, on
Windows, `APPDATA`, `LOCALAPPDATA`, `USERPROFILE`, `SYSTEMROOT` and a few more, plus the `env:`
block of the entry, and nothing else. So `SSOXY_HOME`, `SSOXY_CONFIG` and, on Linux, `DISPLAY`,
`WAYLAND_DISPLAY`, `XAUTHORITY` and `DBUS_SESSION_BUS_ADDRESS` don't reach ssoxy unless the entry
forwards them: `"NAME": "${NAME}"` takes the value from Hermes' environment, and a variable that
isn't set there is left out, not passed as the text `${NAME}`. `ssoxy mcp config --host hermes`
prints exactly that block. A plugin's `mcp.json` can't hold it (it expands only its own
`${PLUGIN_ROOT}` and `${PLUGIN_DATA}`), which is why a Linux setup that needs `DISPLAY` writes its
own entry.

A shim is the other trap. If `ssoxy` on your `PATH` is a [mise shim](/guides/install-tools/), it
runs `mise`, which may need variables Hermes drops. On the Windows machine tried, with
`MISE_DATA_DIR` set, the shim never answered under Hermes' environment (`hermes mcp test` ended with
"timed out after 30s") and answered at once with that variable added. Name the real program instead:
`ssoxy mcp config --host hermes --absolute app` prints its full path.

### One call can outlast Hermes' timeout

Hermes cuts an MCP tool call at 300 seconds unless the server's entry has a `timeout`. `ssoxy web`
can wait for you: up to five minutes for you to click Allow in the extension, and again at a check
in a page ([ADR 0049](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0049-wait-for-the-allow.md)).
The entry `ssoxy mcp config --host hermes` prints has `timeout: 900` for that. If you write your
own entry, add `timeout: 900` to it. This comes from Hermes' documentation and its source (the
default is 300 there) and from ssoxy's waits; no model session was run to see a call cut.

## Send Hermes' page fetch to ssoxy

The hook runs before `web_extract`. It stops the call when a page of it is on a host you
[allowed](/reference/configuration/#allowed-sites) or on one of ssoxy's [catalog](/web/sites/),
and `ssoxy web` can load pages now; the agent reads a message that names `ssoxy web fetch '<url>'`
and the `fetch` tool of the MCP server. The agent's second try of the same call goes through, so a
page ssoxy can't read never traps it. A call with several pages is stopped when one of them is
ssoxy's; the message names that one and says the others go through `web_extract` as before.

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

A gateway never asks, so for one use 1, 2 or 3. Without approval Hermes skips the hook and says so
in its log, and the call goes through. `hermes hooks list` shows whether a hook is approved, and
`hermes hooks test pre_tool_call --for-tool web_extract` runs it on a made-up call.

Unlike an MCP server, a hook gets Hermes' whole environment, so `SSOXY_HOME` and the others reach
it without any `env:` block, and a bare `ssoxy` behind a shim works there (it took 0.6 s).

## What was checked

On Windows, with Hermes 1.0.3 and no model:

| What | Result |
|---|---|
| `hermes plugins install` of the plugin, `validate`, `enable` | Installs once the scan allows it; the server and `ssoxy:ssoxy-connect` load |
| The tools Hermes registers for `ssoxy web mcp` | `mcp__ssoxy__fetch`, `search`, `probe`, `list_actions`, `run_action`, `search_*`, plus Hermes' own `list_resources` and three more |
| The YAML of `ssoxy mcp config --host hermes` | Hermes reads it; `SSOXY_HOME` and the other set variables reach the server, an unset one is left out |
| The hook, through Hermes' own hook runner and its tool dispatcher | A call with two pages, one of them allowed, is blocked with the message; the same call again goes through; with no extension connected, nothing is blocked; `web_extract` is registered without any search API key |

Not tried: a real model calling any of this, Linux and macOS, the plugin's hook on a host that
asks for approval at a prompt, and `timeout: 900` against a call that waits for the user.

For the reasoning behind each choice, see
[ADR 0062](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0062-hermes-agent.md).
