# ADR 0004: Let the browser make the requests

Status: proposed (2026-11-30), then merged. It has shipped as its own method binary,
`ssoxy-browser`, since v0.1.0, reusing the shared DevTools client (`ssoxy-cdp`) from ADR 0003. Superseded by ADR 0025
(2026-12-05), which dropped the method.

## Context

Every other cookie source in ssoxy copies the session out of the browser. The cookies method
reads the cookie database, ADR 0002's extension asks the browser through an extension, and ADR
0003 asks over the DevTools protocol. Each one then replays the cookies from ssoxy's own HTTP
client.

This method never reads a cookie. The session stays in the browser, and the browser makes
every request. ssoxy passes the request in and the response out. Other projects already do
this:

- [bb-browser](https://github.com/epiral/bb-browser) runs a daemon that drives the user's
  Chrome over a DevTools WebSocket and calls `fetch()` inside a tab, so requests carry the
  login the browser already has.
- [fetchproxy](https://github.com/chrischall/fetchproxy) is built for MCP servers. A browser
  extension runs `fetch(url, { credentials: 'include' })` in a tab of the site and hands the
  response back.
- [FlareSolverr](https://github.com/FlareSolverr/FlareSolverr) is a proxy server that loads
  each requested page in a browser it starts and returns what the browser got.

## Decision

`ssoxy-browser run ...` is the method. It is its own binary, not a flag on the others, because
it shares nothing with the cookie-extracting methods but the DevTools client: nothing is
extracted, so there is no `cookies` subcommand and no `--devtools` mode to combine with. The
binary carries only the browser-backend's dependencies, and endpoint security that objects to
it never touches the other methods.

It uses the consent channel from ADR 0003: the user allows remote debugging at
`chrome://inspect/#remote-debugging` (Chrome 144 or later), and ssoxy finds the browser
through its `DevToolsActivePort` file. At startup ssoxy:

1. checks `RemoteDebuggingAllowed` and `DeveloperToolsAvailability` in a throwaway headless
   profile, as ADR 0003 does, and stops if either disallows this;
2. opens one WebSocket to the browser endpoint, so the user clicks Allow once for the run;
3. attaches (`Target.attachToTarget` with `flatten: true`) to a tab already open on the
   target's origin, or opens one there in the background (`Target.createTarget` with
   `background: true`) and waits for it to load. If that tab ends up on another origin,
   usually a login page, ssoxy stops with a not-logged-in error.

Then, for each request the command sends to the proxy, ssoxy calls `Runtime.evaluate` in
that tab with `awaitPromise` and `returnByValue`. The expression runs `fetch(url, {method,
headers, body, credentials: "include", redirect: "follow", cache: "no-store"})` and returns
the status, the headers and the body (base64). ssoxy answers the command with that.

When the command exits, ssoxy closes the tab if it opened it, or detaches from the user's
tab, and closes the connection. The browser then removes its "controlled by automated test
software" bar.

```mermaid
sequenceDiagram
    participant Tool as MCP server (child)
    participant Proxy as ssoxy on 127.0.0.1
    participant Browser as Browser (user's profile)
    participant Site as https://app.example.org

    Proxy->>Browser: WebSocket to the endpoint in DevToolsActivePort
    Browser-->>Browser: "Allow remote debugging?" (the user clicks Allow)
    Proxy->>Browser: Attach to a tab on app.example.org, or open one
    Proxy->>Tool: Start the command with the local URL
    Tool->>Proxy: POST /api/rpc
    Proxy->>Browser: Runtime.evaluate: fetch("/api/rpc", {credentials: "include"})
    Browser->>Site: POST /api/rpc with the browser's own cookies
    Site-->>Browser: 200, maybe with Set-Cookie (kept by the browser)
    Browser-->>Proxy: status, headers, body
    Proxy-->>Tool: 200
    Note over Proxy,Browser: Every request shares this one connection
    Tool-->>Proxy: exits
    Proxy->>Browser: Close the tab ssoxy opened, disconnect
```

### One connection for the whole run

Chrome shows the dialog once per WebSocket, on purpose
([chrome-devtools-mcp#1794](https://github.com/ChromeDevTools/chrome-devtools-mcp/issues/1794)).
A connection per request would ask the user every time. So all requests share one socket:
each CDP command carries an id, a reader task hands each reply to whoever sent that id, and
commands from concurrent requests interleave on the wire. The test sends 12 requests at
once and checks that each gets its own answer.

If the tab closes, or navigates away from the origin, ssoxy finds another tab on the origin
or opens one, and retries once. If the browser quits, the connection is gone, and every
later request fails until the command is restarted.

## The browser's rules

The browser makes each request as the page would, so the browser's rules apply:

- Cookies. The browser attaches them, HttpOnly and SameSite included, and keeps any
  `Set-Cookie` the site sends, so a rotated session cookie stays current in the browser.
  Scripts never see `Set-Cookie`
  ([Fetch standard](https://fetch.spec.whatwg.org/#forbidden-response-header-name)), and
  neither does ssoxy.
- Headers. The browser drops what a script may not set, such as `Cookie`, `Origin`,
  `Referer`, `Host` and `Content-Length`
  ([forbidden request headers](https://fetch.spec.whatwg.org/#forbidden-request-header)),
  and sets them itself. Everything else from the command goes through.
- Origin and CORS. ssoxy proxies one origin, and the tab is on that origin, so requests are
  same-origin and need no CORS. A redirect to another origin, the typical expired-session
  bounce to a login page elsewhere, is a cross-origin request. `fetch` follows it, and if that
  origin returns CORS headers allowing the tab, ssoxy sees the cross-origin final URL and
  treats it as an expired session, the same as the other methods treat a cross-host 3xx.
  Without those CORS headers, or when the page's Content Security Policy does not let it
  connect to that origin, `fetch` fails with a network error. The tab then sends the URL again
  as a `no-cors` GET, whose answer turns opaque once a hop leaves the origin. CSP reports a
  blocked redirect hop under the request's own URL, the same as a block of that URL itself, so
  after such a report a `redirect: "manual"` GET tells them apart: if the URL answers with a
  redirect, the block was on a hop to another origin. Either one means an expired session too.
  Any other network failure is a 502, a CSP block of the URL itself included. Report-only
  policies don't count.
  As in the other methods, a 401 or an HTML page where the command asked for JSON also counts
  as an expired session, and a 403 that is not JSON passes on with a notice that says where
  to log in.
- The page itself. The request runs in the page's main world. A service worker on the
  origin can answer it, scripts that wrap `window.fetch` (analytics, error reporting) see
  it, and a Content Security Policy whose `connect-src` leaves out the page's own origin
  blocks it, which is a 502. A sandboxed page (CSP `sandbox`, as Jenkins serves workspace and
  artifact files) has no origin to send the site's cookies from, so ssoxy opens a tab of its
  own instead.
- Bodies. `fetch` returns a response once its body is complete, so nothing streams. A
  request that never ends, such as a long-lived event stream, times out after five minutes.
  The browser has already undone any `Content-Encoding`, so ssoxy drops that header.

## Costs

- The browser has to stay open, with remote debugging on, for as long as the command runs.
  Its "controlled by automated test software" bar shows the whole time, not only during a
  read as with `--devtools running`.
- The user clicks Allow once per run.
- ssoxy may open a tab in the user's browser and keeps it until the command exits.
- Each request costs a round trip through the browser and base64 both ways. Measured on
  Windows with Chrome 158: a whole run took about 1 s, of which the policy check was
  0.9 s and the connection, the tab, one request and the command about 0.15 s.
- No streaming, and the CORS and redirect limits above.

## Security

ssoxy never holds a cookie value, so it has none to leak. What the command can do is the same
as with the other methods: send requests to one site as the user, through a proxy that
requires the per-run token. The browser connection, though, stays open for the whole run,
where `--devtools running` holds it for one read, and while it is open it could do anything
the DevTools protocol allows in that browser. ssoxy uses only the `Target` commands and
`Runtime.evaluate` in the one tab it attached to.

## Comparison

|                          | `ssoxy-cookies` | `ssoxy-devtools running` | `ssoxy-browser`    |
|--------------------------|-----------------|--------------------------|--------------------|
| ssoxy holds cookie values | yes            | yes                      | never              |
| Who makes the request    | ssoxy           | ssoxy                    | the browser        |
| Browser must keep running | no             | only during a read       | for the whole run  |
| User clicks Allow        | never           | on every read            | once per run       |
| Streaming responses      | yes             | yes                      | no                 |
| Redirect to another site | seen as a 3xx   | seen as a 3xx            | followed, then 401   |
| Rotated session cookies  | in ssoxy's jar  | in ssoxy's jar           | in the browser     |

## Verified and not verified

Verified on Windows 11 with Chrome 158, against the fake upstream and a throwaway headless
browser started with `--remote-debugging-port=0` (`crates/browser/tests/browser.rs`, which CI
also runs on Linux and macOS):

- A GET and a POST through a tab already on the origin reach the upstream with the
  browser's cookies, HttpOnly session cookie included, and with the POST body intact.
- 12 concurrent requests over the one connection each get their own answer.
- With no tab on the origin, ssoxy opens one and closes it when the command exits.
- No cookie value appears on stderr.
- A redirect to another origin that sends no CORS headers reaches the command as a 401, and
  stderr says the session expired.

Not verified:

- The consent dialog itself, as in ADR 0003: the test browser uses a debugging port, which
  serves the same endpoint without asking.
- A tab that is closed or leaves the origin mid-run.
- Service workers, Content Security Policies, very large bodies, and Edge or Brave.
- A browser that quits mid-run.
