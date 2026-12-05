---
title: Remote MCP servers
description: Use an MCP server that runs behind a browser login (Google IAP, oauth2-proxy, Cloudflare Access, an app's own login) from any MCP host.
sidebar:
  order: 3
---

Some MCP servers run on a web server, behind the same browser login as the rest of the site:
Google IAP, oauth2-proxy, Cloudflare Access, or the app's own login, as for
[TeamCity's](/recipes/mcp-servers/teamcity/) and
[Jenkins'](/recipes/mcp-servers/jenkins/#the-mcp-server-plugin) MCP servers. MCP hosts can connect
to remote servers, but not with a browser session. ssoxy offers two ways in:

| | `ssoxy mcp` | `ssoxy serve` |
|-|-------------|---------------|
| The host sees | A local server on stdio | A Streamable HTTP server on `127.0.0.1` |
| Sign-in | ssoxy's dialogs, or the host's URL elicitation | The host's own sign-in, through ssoxy's page |
| Runs | While the host runs it | Until you stop it |
| Methods | All | `cookies` and `extension` |

## On stdio: ssoxy mcp

`mcp` gives the host a local server on stdio that sends every message on to the remote one, with
your session attached:

```json
{
  "mcpServers": {
    "app": {
      "command": "ssoxy",
      "args": ["mcp", "https://app.example.org/mcp"]
    }
  }
}
```

It takes the method's own flags, as `run` does, with no command and no token.

When your session expires, the call fails with an error that asks the host to open ssoxy's sign-in
page, which takes you through logging in to the site. A host that shows such pages (MCP's URL
elicitation) shows it for a tool call, a prompt or a resource. For anything else, such as a start
while you're signed out, and for any other host, ssoxy asks you to sign in itself, as for `run`.
Claude Code 2.1.334 shows the page only for a tool call, so ssoxy's dialog is what you see when it
starts the server signed out. The page answers only browsers running as you, on the same side of
WSL as ssoxy.

Once ssoxy sees your new login (right away when you click Continue in its dialog, otherwise
[how soon](/concepts/how-it-works/#how-soon-a-new-login-counts) depends on the method), the next
call works. A server that starts while you're signed out starts anyway, and lists its tools once
you've signed in.

It speaks MCP's Streamable HTTP transport, in the versions with sessions (2025-03-26 to 2025-11-25)
and in stateless 2026-07-28, and starts a new MCP session when the server drops one. It does not
speak the deprecated HTTP+SSE transport. See
[ADR 0010](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0010-remote-mcp-servers.md).

## Over HTTP: ssoxy serve

`serve` hands a host the same remote server as a URL on `127.0.0.1`, so the host's own sign-in
replaces ssoxy's dialogs and notifications:

```sh
ssoxy serve https://app.example.org/mcp --port 8931
```

Add `http://127.0.0.1:8931/mcp` to the host as a Streamable HTTP server, for example:

```sh
claude mcp add --transport http app http://127.0.0.1:8931/mcp
```

While you're signed out, the host shows the server as needing authentication. Its sign-in opens
ssoxy's page, which opens the site's login in the browser ssoxy reads, waits until ssoxy finds your
session, and asks you to let the host in. When the session ends at the site, the host asks you to
sign in again. Hosts stay signed in when `serve` restarts.

`serve` runs until you stop it, and only programs running as you can connect to it
([SECURITY.md](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#serve)), so run the host
on the same side of WSL as `serve`: ssoxy refuses a connection from the other side.

MCPProxy can connect to `serve` ([A remote server over HTTP](/guides/mcpproxy/#a-remote-server-over-http)),
and will start it too once
[smart-mcp-proxy/mcpproxy-go#2136](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136) is
released.
<!-- TODO: say "MCPProxy can start `serve` for you" once https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136 is merged and released, and name that version. -->

See [ADR 0014](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0014-serve-over-http.md).
