# agent-plugins

Plugins for coding agents, installed straight from Git. Today there is one:

- [**ssoxy**](plugins/ssoxy): web search and pages as Markdown loaded by your own browser, with your signed-in session, for Claude Code, GitHub Copilot (CLI and VS Code), opencode and Hermes Agent. It adds the `ssoxy web mcp` server and its skills, and a hook that sends the host's own page fetch to ssoxy for the sites you allowed (for Hermes the hook goes in its `config.yaml`, not in the plugin).

It needs [ssoxy](https://ssoxy.felipecrs.com/getting-started/install/) on your `PATH`. The plugin never installs it. Everything here is generated from [`packaging/agent-plugins`](https://github.com/felipecrs/ssoxy/tree/master/packaging/agent-plugins) in `felipecrs/ssoxy` on each release: send changes there, not here.

## Install

| Host | Commands |
|---|---|
| Claude Code | `/plugin marketplace add felipecrs/agent-plugins`, then `/plugin install ssoxy@agent-plugins` |
| GitHub Copilot CLI | `copilot plugin marketplace add felipecrs/agent-plugins`, then `copilot plugin install ssoxy@agent-plugins` |
| VS Code (Copilot) | Chat: Install Plugin from Source, with `https://github.com/felipecrs/agent-plugins`; or a Copilot CLI install, which VS Code picks up |
| opencode 2 | `opencode plugin add 'github:felipecrs/agent-plugins#master::path:plugins/ssoxy/opencode'` |
| Hermes Agent 1.0 or newer | `hermes plugins install felipecrs/agent-plugins/plugins/ssoxy`, then `hermes plugins enable ssoxy`; the server (with a `timeout` of 900 s, so a call can wait for your Allow) and the skill only: the hook is a `hooks:` entry of `config.yaml` that runs `ssoxy hook pre-tool-use --host hermes` ([the guide](https://ssoxy.felipecrs.com/guides/hermes/)) |
| opencode 1 | `opencode plugin --global "ssoxy@git+https://github.com/felipecrs/agent-plugins.git"` (not verified: [the guide](https://ssoxy.felipecrs.com/guides/agent-plugin/) says what is known) |

## The hook

Before the host fetches a page, a hook asks ssoxy: when the page is on a host you allowed with `ssoxy allow add <host>`, or on one of ssoxy's catalog, it stops the call and tells the agent to run `ssoxy web fetch <url>` instead. A second try of the same page goes through, and so does any call when ssoxy isn't installed, can't load pages, or fails. Web search is left alone unless you set `"hook": { "search": true }` in ssoxy's config file; `"hook": { "fetch": false }` turns the fetch redirect off. To remove the hook altogether, disable the plugin in the host (for Hermes, delete its `hooks:` entry). The [guide](https://ssoxy.felipecrs.com/guides/agent-plugin/) has the details.
