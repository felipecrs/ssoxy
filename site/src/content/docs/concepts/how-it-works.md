---
title: How it works
description: How ssoxy reads your session, forwards requests, notices an expired session, and rewrites what the tool sees.
sidebar:
  order: 1
---

ssoxy sits between your tool and the site. It gets your session from your browser, and it puts that
session on each request the tool sends.

```mermaid
flowchart LR
    Tool["Your tool<br/>CLI, MCP server or scraper"] -->|"request with a random token"| Proxy["ssoxy<br/>on 127.0.0.1"]
    Proxy -->|"asks for the site's cookies"| Browser["Your browser<br/>signed in"]
    Browser -->|"cookies"| Proxy
    Proxy -->|"request with your cookies, no token"| Site["The site"]
    Site -->|"response"| Proxy
    Proxy -->|"response"| Tool
```

The tool never sees a cookie. It sees only the token ssoxy gave it, which is good for this run and
for nobody else.

ssoxy is a wrapper you run per command, not a background service.
[ADR 0001](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0001-process-model.md) explains
why.

## One request, step by step

```mermaid
sequenceDiagram
    participant Tool as MCP server (child)
    participant Proxy as ssoxy on 127.0.0.1
    participant Store as Your browser's session
    participant Site as https://app.example.org

    Proxy->>Store: Read the cookies for the site
    Proxy->>Tool: Start the command with the local URL and a token
    Tool->>Proxy: GET /api/json with the token in Authorization
    Proxy->>Site: GET /api/json with your cookies, Origin and Referer set for the site, no token
    Site-->>Proxy: 200, maybe with Set-Cookie
    Proxy-->>Tool: 200 (Set-Cookie stays in ssoxy's memory)
    Note over Proxy,Site: The site answers 401, redirects to a login site, or serves a login page
    Proxy->>Store: Read the cookies again, unless read moments ago, and retry once
    Proxy-->>Tool: Still failing: the site opens in your browser to renew itself, and if it does not, 401 and a sign-in dialog
```

## When ssoxy reads your session again

ssoxy keeps the cookies in memory. It reads the session again only after an authentication
failure.

- It reads at most once every 3 seconds, counting the read at start. The capture method reads at
  most once a minute, because its reads take over a window.
- A failure inside that time skips the read. ssoxy retries only if the last read came after the
  request went out. Otherwise it answers `401` and opens the login page.
- When the last read is older than the request, the `401` says when ssoxy reads again, in its
  message and in `Retry-After`.

## How soon a new login counts

How soon ssoxy sees a new login depends on where the method finds it:

| Method | Where it reads | A new login shows up |
|--------|----------------|----------------------|
| `extension` | The browser's live cookies | At the next read after the login |
| `cookies`, Chromium-based | The cookie store on disk, which the browser writes [30 seconds later](https://github.com/chromium/chromium/blob/c34b04e4fd834e5abbfe57bd879315ea3d5e01e5/net/extras/sqlite/sqlite_persistent_cookie_store.cc#L1239-L1242) (at once only when 512 changes are waiting) | In the SSO lab, the first call that worked came 24 to 30 seconds after the login |
| `cookies`, Firefox | A persistent cookie at once; a session-only one with the next session save, at most [15 seconds](https://github.com/mozilla-firefox/firefox/blob/ee23a38e85184f2c37c9f1ee1e2372f8221ba565/modules/libpref/init/StaticPrefList.yaml#L2090-L2092) after the page load (see [Firefox](/reference/browsers/#firefox)) | In ssoxy's tests, 12 to 15 seconds after the login |
| `capture` | A copy from DevTools | At its next read, up to a minute after the last one |

The [`mcp`](/guides/remote-mcp/) bridge waits for the next read and sends the call again when that
read is 3 seconds away or less. With the extension method, a login that finishes in those seconds
works on the same call.

## What counts as an expired session

An expired session is one of these:

- a `401`,
- a redirect to another host,
- a redirect to the site's own login page (a path with a `login`, `signin`, `sign-in`, `sign_in`,
  `log-in` or `logon` segment, or ending in `oauth2/start`), for a client that asked for JSON: it would follow the
  redirect by itself and take the page for the answer,
- an HTML page served with `2xx` to a client that asked for JSON.

A redirect to the login page passes through for a client that did not ask for JSON, such as a
browser's page load. So does the login page itself, served with `2xx`, to a client that asked for no
type in particular (no `Accept`, as Go's HTTP client sends none, or `*/*`, as curl and Node's `fetch`
send): it may have followed the redirect with an expired session, or fetched the page on purpose.
ssoxy prints one line to stderr, at most once a minute, that the site answered with its login page
and where to log in. It reads nothing again and opens nothing, and a browser's page load gets no
line.

With `run`, a write (`POST`, `PUT`, `DELETE` and the like) is the one case where a guess is not
enough. The site may have handled it and sent the client on to a payment page, or shown a
confirmation, and sending it again would run it twice. So a redirect to another host that is no login page (no
`login` segment in its path, and not the host of `--login-url`) and an HTML page served with `2xx`
to a client that asked for JSON are not taken for an expired session when they answer a write.
ssoxy passes them on unchanged and prints a line to stderr that says it may be a sign-in page, and
to check the write before sending it again. A `401`, a redirect to a login page and a `403` that is
not JSON keep their flow, the second send included. A gateway in front of the site answers
before the site handles the write, so those are its answers; a logout that redirects to `/login`
looks the same, and the write is sent again after the session is read again. `mcp` and `serve`
send JSON-RPC calls, which a site does not answer so, and keep the flow for every answer.

A `403` that is not JSON may be a refused permission or a sign-in page. Jenkins and oauth2-proxy
answer a logged-out browser with a `403` page. So ssoxy reads the session again and retries once.
If the `403` stays, ssoxy passes it on unchanged and opens no login page. It says where to log in,
in case you are logged out.

A JSON `403`, a `404` or a `5xx` page always passes straight through.

Grafana's `401` with `session.token.rotate` is not an expiry. The session is valid and Grafana wants
its token rotated. ssoxy rotates it the way Grafana's web page does and retries once (see
[the Grafana recipe](/recipes/mcp-servers/grafana/#session-token-rotation)).

### When the session has expired

ssoxy prints one line to stderr, which most MCP hosts show in the server's status. It opens the
login page and shows a [dialog](/reference/dialogs-and-notifications/#dialogs) (or a
[notification](/reference/dialogs-and-notifications/#notifications)). It does that once, even if
several ssoxy processes hit the same site.

The `cookies` and `capture` methods open the page in the browser they read, since logging in to
another one would not help. The `extension` method opens it in the browser that runs the extension
(the one `browser` names in the config file, or `--browser`), and in your default browser when
neither says which.

Then ssoxy answers `401` and keeps running. A call works again once ssoxy sees your new login, with
no restart.

## What ssoxy changes in a request

- It sets `Host`, `Origin` and `Referer` to the site, because many apps check them on
  cookie-authenticated writes. It turns `Location` headers that point at the site back into local
  URLs.
- For `mcp` it sends no `Origin`. MCP servers check it against DNS rebinding and refuse one they
  don't expect.
- Writes also get the CSRF token the site's own pages send: its `XSRF-TOKEN` or Django `csrftoken`
  cookie, copied into `X-XSRF-TOKEN` or `X-CSRFToken`. After a `403`, ssoxy fetches Jenkins' crumb
  or TeamCity's `X-TC-CSRF-Token` with your session and sends it with every write (see
  [CSRF tokens](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#csrf-tokens)).
- Response bodies stream through, so SSE, long polling and streamable HTTP MCP work. WebSocket
  connections are not supported: ssoxy answers them `501`.

## Errors ssoxy answers itself

The `401` for an expired session, and ssoxy's other answers of its own, are JSON when the client
accepts JSON or sends no `Accept`:

```json
{"error": "session_expired", "message": "ssoxy: the session for … expired; log in at …"}
```

Other clients get plain text. When the cookies ssoxy sends held none that looks like a login, the
message says so too ([why](/reference/browsers/#when-no-cookie-looks-like-a-login)). API clients
read error bodies as JSON, so the message reaches the
model instead of a parse error. Vault's clients send `X-Vault-Request: true` and print only an
`errors` list, so they get the message in `errors` too.

## Links show the site's URL

What the command prints names the site, not the proxy. In its stdout and stderr, ssoxy turns
`http://127.0.0.1:<port>` and `http://ssoxy.invalid` into `https://app.example.org`, JSON-escaped
and percent-encoded forms included. A link that a CLI prints, or an MCP server returns to an agent,
works outside the run.

With `--mcp`, for a stdio MCP server, ssoxy also maps the site's URLs in what the host sends back to
the address the server was given, so its calls still go through ssoxy. The exception is a server
given `{ca}` or `HTTPS_PROXY={proxy}`: it uses the site's own URLs through the tunnel. Without
`--mcp`, the command reads ssoxy's stdin itself.

`--no-rewrite`, or a site's `"rewrite": false`, turns all this off, for messages that count their
bytes, such as a language server's. See
[ADR 0016](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0016-show-the-sites-own-urls.md).

## Behind a corporate proxy

ssoxy's own requests to the site follow `HTTPS_PROXY` and `NO_PROXY`.

When the command gets `HTTP_PROXY`, `HTTPS_PROXY` or `ALL_PROXY` (in either case), ssoxy adds
`127.0.0.1` and `localhost` to whichever of `NO_PROXY` and `no_proxy` the command gets, after any
hosts already there. When it gets neither, ssoxy sets both. That way its HTTP client reaches the
local proxy directly.

A proxy set only in the system settings (the Windows Internet settings, macOS network settings) is
left alone, because a `no_proxy` on its own makes Python ignore the system proxy for every host. If a
client sends `127.0.0.1` to that proxy, add `127.0.0.1` to the proxy exceptions in the system
settings. See [Proxies and TLS inspection](/guides/company-machines/#proxies-and-tls-inspection).
