---
title: Add a site to an MCP host
description: ssoxy mcp config prints the entry that adds a site to Claude Code, VS Code, Cursor, Claude Desktop or Hermes Agent, ready to paste.
sidebar:
  order: 3.5
---

Every MCP host keeps its servers in a config file of its own, in a format of its own.
`ssoxy mcp config` prints the entry for a site in the host's format, so you paste it instead of
writing it:

```sh
ssoxy mcp config --host claude-code app
```

`app` is a site in your [config file](/reference/configuration/), or the URL of a remote MCP server.
It prints the entry on stdout and says on stderr which file it goes in:

```json
{
  "mcpServers": {
    "app": {
      "command": "ssoxy",
      "args": ["mcp", "app"]
    }
  }
}
```

```text
Add this to .mcp.json in your project, or ~/.claude.json.
```

It prints nothing the host doesn't need: no URL, no token, no cookie. The host starts `ssoxy`, and
ssoxy reads the site from your config file.

The command reads no session and needs no `allow` entry. The server it prints does: the first time
the host starts it, the site has to be in your [`allow` list](/reference/configuration/#allowed-sites),
or it fails with `site_not_allowed` and the command that fixes it (`ssoxy allow add app.example.org`).

## What the entry runs

| The site | The host starts | The entry |
|----------|-----------------|-----------|
| A [remote MCP server](/guides/remote-mcp/) (its URL, or a site that has only a `url`) | `ssoxy mcp <site>` | A stdio server |
| A command that is an MCP server (a site with `"mcp": true`) | `ssoxy run <site>` | A stdio server |
| A remote server that has a `port` in the config file | Nothing: you run `ssoxy mcp <site>` | An HTTP server at `http://127.0.0.1:<port>/mcp` |

A site whose command isn't an MCP server (a CLI such as `teamcity`) has no entry: add `"mcp": true`
to its site if its command is a stdio MCP server.

## Hosts

`--host` takes one of these, each in the format of its own docs:

| `--host` | Goes in | The servers are under |
|----------|---------|-----------------------|
| `claude-code` | `.mcp.json` in your project, or `~/.claude.json` | `mcpServers` |
| `vscode` | `.vscode/mcp.json` in your workspace, or `MCP: Open User Configuration` | `servers`, with `"type": "stdio"` |
| `cursor` | `.cursor/mcp.json` in your project, or `~/.cursor/mcp.json` | `mcpServers`, with `"type": "stdio"` |
| `claude-desktop` | `claude_desktop_config.json` (Settings, Developer, Edit Config) | `mcpServers` |
| `hermes` | `config.yaml` of [Hermes Agent](/guides/hermes/) (`~/.hermes/config.yaml`, `%LOCALAPPDATA%\hermes\config.yaml` on Windows) | `mcp_servers`, in YAML |

Claude Desktop starts programs and doesn't connect to a URL from this file, so a site that serves
over HTTP has no entry there: a remote server goes in as a custom connector instead.

Hermes' file is YAML, so `--host hermes` prints YAML: merge the entry into the `mcp_servers:` your
`config.yaml` already has, or let `hermes mcp add` write one (it writes the same keys, without the
`env` block below). With `--json` the entry is data, as for every host.

```yaml
mcp_servers:
  "app":
    command: "ssoxy"
    args: ["mcp", "app"]
    timeout: 900
    env:
      "SSOXY_HOME": "${SSOXY_HOME}"
      "SSOXY_CONFIG": "${SSOXY_CONFIG}"
      "DISPLAY": "${DISPLAY}"
      "WAYLAND_DISPLAY": "${WAYLAND_DISPLAY}"
      "XAUTHORITY": "${XAUTHORITY}"
      "DBUS_SESSION_BUS_ADDRESS": "${DBUS_SESSION_BUS_ADDRESS}"
```

Two things in it are Hermes' alone. Hermes starts a server with `PATH`, `HOME` and a few more
variables, nothing else, so the `env` block hands ssoxy what it reads from the environment: its
folder and config file, and the display variables that let it open a login page on Linux. Hermes
fills `${NAME}` from its own environment and leaves out a variable that isn't set, so on Windows
and macOS the block does no harm. And `timeout` is the seconds Hermes lets one tool call run
(300 unless the entry says more), where `ssoxy web` can wait for you five minutes to click Allow
in the browser and then again at a check in a page. [Use ssoxy with Hermes Agent](/guides/hermes/)
has the rest, including `--absolute` for a machine where `ssoxy` is a shim (a mise shim hangs under
Hermes' filtered environment).

VS Code's docs now call `.vscode/mcp.json` the file of its older "Local harness", to be removed in
February 2027, and ask for the `.mcp.json` of the Copilot harness in new configurations. That file
has Claude Code's format, so `--host claude-code` prints it. `--host vscode` stays on the file the
editor opens today (`MCP: Open User Configuration`).

## Flags

- `--name NAME` is the entry's name in the host. The default is the site's name, or the server's
  host name for a URL.
- `--absolute` writes this ssoxy's full path instead of `ssoxy`, for a host that starts programs
  without your `PATH`, such as a desktop app on macOS, or Hermes behind a shim. See
  [Install tools](/guides/install-tools/#make-the-host-find-it).

Your config file's syntax doesn't change for this: the entry goes the other way, from ssoxy's config
to the host's.

See [ADR 0037](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0037-the-command-tree.md)
for the docs each format comes from.
