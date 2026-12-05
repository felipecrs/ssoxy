---
title: Use it from an MCP host
description: Put ssoxy in front of a local MCP server in Claude Code, Claude Desktop or any other MCP host.
sidebar:
  order: 2
---

Put ssoxy in front of the server's command in the host's configuration. `--mcp` tells ssoxy the
command is a stdio MCP server:

```json
{
  "mcpServers": {
    "app": {
      "command": "ssoxy",
      "args": [
        "run", "https://app.example.org", "--mcp", "--env", "APP_TOKEN={token}", "--",
        "mise", "x", "npm:some-mcp-server", "--",
        "some-mcp-server", "--url", "{url}"
      ]
    }
  }
}
```

The server must send `APP_TOKEN` as its API token, as [Connect a tool](/guides/connect-a-tool/)
describes.

## Start servers with mise x

`mise x` installs the server on first use and runs it, as `npx` or `uvx` would.

- For a Python server, write `mise x uv pypi:<package>`: mise's Python backend needs uv or pipx,
  and naming `uv` in the command installs it.
- On Windows `mise x` also avoids a problem: `npx` is a `.cmd` script there, and ssoxy starts
  commands directly, which only finds `.exe` files by name.

## What --mcp changes

With `--mcp`, for a stdio MCP server, ssoxy maps the site's URLs in what the host sends back to the
address the server was given, so its calls still go through ssoxy, unless it was given `{ca}` or
`HTTPS_PROXY={proxy}`: it then uses the site's own URLs through the tunnel. Without `--mcp`, the
command reads ssoxy's stdin itself. See [Links show the site's URL](/concepts/how-it-works/#links-show-the-sites-url).

When you're signed out at start, ssoxy starts the server anyway and asks you to sign in, so the host
lists it as connected instead of failed (see
[When you're signed out](/guides/connect-a-tool/#when-youre-signed-out)).

## Tested servers

[MCP server recipes](/recipes/mcp-servers/) has tested configs for specific servers, and lists the
ones known not to work. [Argo CD](/recipes/mcp-servers/argocd/) and
[Grafana](/recipes/mcp-servers/grafana/) are verified in the SSO lab, with what to expect from each.

To keep servers running in the background under [MCPProxy](https://mcpproxy.app), see
[Run ssoxy under MCPProxy](/guides/mcpproxy/). ssoxy needs Docker isolation turned off there, and a
few environment variables passed on.

For an MCP server that runs on a web server behind the site's login, see
[Remote MCP servers](/guides/remote-mcp/).
