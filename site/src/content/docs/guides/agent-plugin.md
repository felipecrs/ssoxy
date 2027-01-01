---
title: Install ssoxy as an agent plugin
description: A plugin for Claude Code, GitHub Copilot, opencode and Hermes Agent that adds ssoxy's MCP server and skills, and a hook that sends the host's own page fetch to ssoxy for the sites you allowed.
sidebar:
  order: 3.7
---

The plugin adds three things to a coding agent, with one install:

- the [`ssoxy mcp`](/web/) server, so the agent can search and read pages through your browser;
- ssoxy's skills, as files for hosts that don't take them over MCP;
- a **hook** that runs before the host's own page fetch: when the page is on a site you allowed, or
  one of ssoxy's [catalog](/web/sites/), it stops the call and tells the agent to use ssoxy, which
  reads the page in your browser with your session. The host's fetch has no session, so it gets a
  login page or a captcha there.

It needs [ssoxy installed](/getting-started/install/) and on the `PATH` the host sees; the plugin
installs nothing. It comes from the Git repository
[`felipecrs/agent-plugins`](https://github.com/felipecrs/agent-plugins), which each ssoxy release
updates, so a plugin version is the ssoxy version it was made with.

## Install it

| Host | Commands |
|---|---|
| Claude Code | `/plugin marketplace add felipecrs/agent-plugins`, then `/plugin install ssoxy@agent-plugins` |
| GitHub Copilot CLI | `copilot plugin marketplace add felipecrs/agent-plugins`, then `copilot plugin install ssoxy@agent-plugins` |
| VS Code (Copilot) | Run **Chat: Install Plugin from Source** with `https://github.com/felipecrs/agent-plugins`, or install it with the Copilot CLI, which VS Code picks up |
| opencode 2 | `opencode plugin add 'github:felipecrs/agent-plugins#master::path:plugins/ssoxy/opencode'` |
| Hermes Agent 1.0 or newer | `hermes plugins install felipecrs/agent-plugins/plugins/ssoxy`, then `hermes plugins enable ssoxy`: the server and the skill only. The hook is a line of Hermes' own `config.yaml`: see [Use ssoxy with Hermes Agent](/guides/hermes/) |
| opencode 1 | `opencode plugin --global "ssoxy@git+https://github.com/felipecrs/agent-plugins.git"`, which may not find the plugin in its subfolder: see [What was checked](#what-was-checked) |

opencode updates a plugin that follows a branch when it starts and every 24 hours. For the others,
update the plugin with the host's own command after upgrading ssoxy.

## What the hook does

For each page fetch the host is about to make, the hook asks `ssoxy hook pre-tool-use`, which
stops it only when **all** of these hold:

1. the URL is `http` or `https`;
2. the host is in your [`allow` list](/reference/configuration/#allowed-sites) (an intranet name or
   an address too; `*` doesn't count), or is one a [catalog](/web/sites/) entry uses;
3. ssoxy can load pages now: with the default `extension` method, the extension is connected in a
   browser (the `browser` of your config file, when it names one). With the browser closed, ssoxy
   only reads [what is public](/web/browsers/#with-your-browser-closed), so it stops a fetch only
   for [catalog](/web/sites/) pages that load that way, and never a search;
4. the agent didn't just try the same page: the **second** try goes through, so ssoxy being down or
   unable to read a page never traps the agent in a loop.

The agent then reads a message that names the command (`ssoxy web fetch '<url>'`, or the `fetch`
tool of the MCP server). Every other call goes through untouched, and so does every call the hook
can't decide: it never blocks an agent because something went wrong, whether ssoxy is missing,
older than 0.11, slow, or the config file doesn't parse. The hook's command is `ssoxy hook
pre-tool-use --host claude-code; exit 0`, which Git Bash, PowerShell 7 and Windows PowerShell 5.1
(where Claude Code runs it without Git Bash) all read. When two browsers are connected and the config
file names none, the message also lists them and says to pass `--browser <name>`.

A web **search** is left to the host, because it names no site. To send it to ssoxy as well, set
`hook.search` in the [config file](/reference/configuration/):

```jsonc
{
  "hook": {
    "search": true,   // default false
    "fetch": true     // false turns the fetch redirect off
  }
}
```

To remove the hook altogether, disable the plugin in the host (`/plugin disable ssoxy@agent-plugins`
in Claude Code, `copilot plugin disable ssoxy`), which also removes the MCP server and the skills,
or set `"fetch": false` and keep them.

At the start of a session the plugin also checks ssoxy: one older than the plugin needs shows as a
notice to the agent, which tells you to update it, and a missing one (or one before 0.11) shows as
a hook error to you. opencode has no such step; its MCP server shows as failed.

## Not the usual contract

The hook speaks each host's own protocol, not [the `--json` contract](/reference/for-agents/): it
prints the host's JSON deny on stdout and exits `0` whatever happens, because Claude Code reads `2` as "block
the call" and Copilot reads any non-zero code that way. [ADR 0046](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0046-agent-plugins.md)
has the formats and the sources.

## What was checked

What the author could run without starting a model, with Claude Code 2.1.341, GitHub Copilot CLI
1.0.124 and opencode 2.5.1, on 2026-12-10:

- the generated tree passes `claude plugin validate` and the Agent Plugins 1.0 schemas, and Copilot
  CLI installs it from a local marketplace file (also when `.claude-plugin/marketplace.json` is the
  only one);
- opencode 2 installs the plugin from its subfolder of a Git repository and loads it, and the
  plugin's MCP server is the one it then tries to start;
- the hook command, run as each host would run it, denies, lets the second try through and fails
  open, including through PowerShell with Copilot's `powershell` form.

In a live session, on 2026-12-28, Claude Code 2.1.358 on Linux called the hook and got its deny for
`WebFetch` on an allowed site.

Not checked: any other host calling the hook in a live session, so their deny formats and tool names
(`web_fetch`, `fetch_webpage`, `webfetch`, Hermes' `web_extract`) are the hosts' documentation's and
not yet seen working; and opencode 1, which was not available. If you try it, `ssoxy hook pre-tool-use
--host claude-code` is the command each hook runs, and the
[ADR](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0046-agent-plugins.md) says what to
look for.
