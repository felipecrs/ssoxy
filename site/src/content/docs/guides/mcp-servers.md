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
        "some-mcp-server", "--url", "{url}"
      ]
    }
  }
}
```

The server must send `APP_TOKEN` as its API token, as [Connect a tool](/guides/connect-a-tool/)
describes. The site has to be in your [`allow` list](/reference/configuration/#allowed-sites) first:
`ssoxy allow add app.example.org`, once.

## Install the server first

The command after `--` is the server's own name, so it has to be installed, and on the `PATH` that
your MCP host gives ssoxy. Install it once, globally, with mise or any other way, and ssoxy finds it
on Linux, macOS and Windows alike. [Install the tools ssoxy runs](/guides/install-tools/) covers
both, including Python servers (they need uv or pipx) and mise's shims for the host's `PATH`.

## What --mcp changes

With `--mcp`, for a stdio MCP server, ssoxy maps the site's URLs in what the host sends back to the
address the server was given, so its calls still go through ssoxy, unless it was given `{ca}` or
`HTTPS_PROXY={proxy}`: it then uses the site's own URLs through the tunnel. Without `--mcp`, the
command reads ssoxy's stdin itself. See [Links show the site's URL](/concepts/how-it-works/#links-show-the-sites-url).

When you're signed out at start, ssoxy starts the server anyway and asks you to sign in, so the host
lists it as connected instead of failed (see
[When you're signed out](/guides/connect-a-tool/#when-youre-signed-out)). It does the same when you
haven't allowed the site in the [extension](/getting-started/extension/) yet (`run --mcp` and
`ssoxy mcp <url>`): the server runs, its requests answer with the click to make ("Allow" on the site, in
the extension's popup), and they work as soon as you have made it, with no restart. A host that
opens URLs shows `ssoxy mcp <url>`'s answer as a question that opens ssoxy's page, which shows the click,
and tells the server's tools are back once you have made it.

The same goes whenever ssoxy can't use the extension for something you put right outside ssoxy: the
browser isn't running yet, as at the start of a desktop session, ssoxy isn't set up in it, two
browsers have the extension and none is chosen, a policy of your organization stops it, or the
browser didn't answer. The server still starts, each request says which it is and what to do (start
the browser, run `ssoxy setup`, pass `--browser`, try again), and they work once you have, with no
restart of the server. The details, with paths and the system's own error, are on the server's
stderr, which your host keeps as its log.

## Tested servers

The [tested tools](/tools/?kind=mcp-server) catalog has configs for specific servers, with how each
was tested, and lists the ones known not to work. [Argo CD](/recipes/mcp-servers/argocd/) and
[Grafana](/recipes/mcp-servers/grafana/) are verified in the SSO lab, with what to expect from each.

To keep servers running in the background under [MCPProxy](https://mcpproxy.app), see
[Run ssoxy under MCPProxy](/guides/mcpproxy/). ssoxy needs Docker isolation turned off there, and a
few environment variables passed on.

For an MCP server that runs on a web server behind the site's login, see
[Remote MCP servers](/guides/remote-mcp/).
