# ADR 0014: Serve remote MCP servers over HTTP, with ssoxy's own sign-in

Status: accepted (2026-12-03). Amended by ADR 0025 (2026-12-05): `serve` takes the cookies and extension methods, and `ssoxy-devtools`, which had it, is gone.

## Context

ADR 0010 bridges a remote MCP server to stdio: the host starts `ssoxy-<method> mcp <url>`, and
ssoxy sends each message through its proxy with the browser session. When the session is missing
or expires, ssoxy opens the login page and asks in a dialog (ADR 0011) or a notification
(ADR 0008), and the host only ever sees a JSON-RPC error that says to log in. A host that keeps
servers running in the background treats a logged-out start as a crash: mcpproxy marks the server
failed and retries at growing waits up to about 5 minutes ([Run ssoxy under MCPProxy](https://ssoxy.felipecrs.com/guides/mcpproxy/)).

MCP hosts already have their own way to show that a server needs a sign-in. In the
[2026-07-28 authorization spec](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization),
an HTTP server answers 401 with `WWW-Authenticate: Bearer resource_metadata="…"`, the host
discovers the authorization server from that metadata, marks the server as needing
authentication, and runs OAuth in the browser when the user asks. A stdio server has no such
signal.

So the idea was to let ssoxy expose an HTTP MCP address, be its own OAuth authorization server,
and use the authorization step as a page that guides the sign-in instead of dialogs. A further
idea was one ssoxy service exposing many servers from a configuration file, so that one process
replaces one per server.

## Decision

`ssoxy-cookies` and `ssoxy-devtools` get `serve <url> --port <port>` for remote MCP servers, the
case `mcp` covers. ssoxy listens on `http://127.0.0.1:<port>/mcp`, acts as that endpoint's OAuth
authorization server, and its authorization page is where the user signs in. It lives in
`ssoxy-core` (`src/serve.rs`). The other methods with `mcp` don't get it yet (see Plan).

ssoxy gets no aggregator and no configuration file of servers, and `run` gets no HTTP mode:
mcpproxy already covers both (below). `mcp` stays, and stays the documented way: hosts that only
start local stdio servers, Claude Desktop among them, cannot use `serve`. It gets the stdio
counterpart of `serve`'s 401: while signed out, it asks the host to open `serve`'s sign-in page
through URL elicitation ([below](#mcp-asks-the-host-to-sign-in)).

`serve` serves only programs of the user who runs it: it checks every connection's owner.

### What `serve` does

`serve` builds the `RunArgs` that `mcp` would, with `--no-open`, `--ask never` and
`--notify never`, starts ssoxy's existing proxy with a random secret only `serve` knows
(`proxy::start_for_serve`, whose expired session says to sign in again from the MCP host, and
prints nothing: `serve` logs once when the session goes out), and listens on
`127.0.0.1:<port>` in front of it. Each request with a valid access token goes to
the proxy unchanged but for `Authorization` and the hop-by-hop headers, so everything the proxy
does for `run` applies: the first read of the session, the 401 on expiry, the re-read at most
every 3 seconds with `Retry-After`, the CSRF tokens. Request bodies are buffered up to 16 MiB, and
answers, event streams included, stream back as they arrive. `Mcp-Session-Id`, `MCP-Protocol-Version`
and the 2026-07-28 headers pass through, so the host does the session handling the bridge does for
stdio hosts.

The port is fixed, because the host stores the URL. `serve` binds it before anything else, so a busy
port fails at once: "ssoxy: port 8931 on 127.0.0.1 is in use, maybe by another `ssoxy serve`; stop
that or pick another --port", exit code 70, like any other error.

`serve` runs in the foreground until Ctrl-C, Ctrl-Break or SIGTERM, then logs one line and exits 0.
It never detaches itself: whatever started it, a terminal or mcpproxy, stops it. It is a
long-running process, which ADR 0001 rules out for `run`. An HTTP host connects to a URL and starts
no process, so something has to keep `serve` running: mcpproxy (see "Under mcpproxy") or the user.

| Spec rule for a local HTTP server | What `serve` does |
|---|---|
| Servers MUST validate `Origin`, and SHOULD bind to localhost only ([transport security warning](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http)) | Binds `127.0.0.1` only. Answers 403 to any request to `/mcp`, `/token` or `/register` that carries an `Origin`, as the proxy does ([SECURITY.md](../../SECURITY.md#web-pages-in-your-browser)). |
| DNS rebinding | Answers 403 unless `Host` is `127.0.0.1:<port>` or `localhost:<port>`. |
| Invalid or expired tokens MUST get 401 ([authorization, "Token Handling"](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization)) | 401 with `resource_metadata`, and `error="invalid_token"` when a token was sent. |

### Only the user's own programs

Every local user can connect to `127.0.0.1`. `run` and `mcp` keep the others out with a per-run
secret that only the command gets ([SECURITY.md](../../SECURITY.md#other-users-on-the-same-machine)),
but an HTTP host starts no command to hand one to. Without a check, any local user could go through
the sign-in and get a token, since the form's `Origin` check stops web pages and not a program that
sets the header itself.

So `serve` checks who is at the other end of each connection before it reads from it, and closes
it unless it is a program of the same user (`src/serve/peer.rs`):

| OS | How | Measured |
|---|---|---|
| Windows | The TCP table (`GetExtendedTcpTable`) names the process; its token's user SID must be ours, through the helper that already checks Explorer's (`src/browser.rs`). A process ssoxy cannot open counts as another user's. | 0.76 ms per connection with 372 TCP connections open |
| Linux | `/proc/net/tcp` and `tcp6` give the uid of the client's socket | In WSL, a client run as `nobody` showed uid 65534 there, the user's own end 1000 |
| macOS | `lsof`, limited to the user's own processes, must list the client's socket | Not measured: CI runs the same-user test there |

The client's socket is the row with its whole address, local address and port, connected to
`serve`'s port on `127.0.0.1`, and the client must be on `127.0.0.1` too. The first version matched
the port alone: another user bound `127.0.0.2` with the port of one of the user's connections, and
the lookup found the user's row (the round-1 review's script did it in WSL as `nobody`).

A program of the same user still gets in, consent included. It could read the browser's cookie
store anyway, as `ssoxy-cookies` does.

The other way was a secret in the URL, kept in the state directory so that it survives restarts.
It reaches other users: hosts send the URL as `resource` in the authorization request (Claude Code
did, and the spec requires it), the browser starts with that request on its command line, and in
WSL user `nobody` read it from the user's process with `cat /proc/<pid>/cmdline`. On Windows, a
non-elevated user could read the command lines of 5 of 183 other users' processes.

### ssoxy is the endpoint's authorization server

| Spec requirement | What `serve` does | Source |
|---|---|---|
| Protected resource metadata, pointed at from the 401 | `/.well-known/oauth-protected-resource/mcp` names the endpoint as its `resource`, and the same path without `/mcp` names the server's root, `http://127.0.0.1:<port>`, since each names the resource its address was made from (§3.3). Both name `http://127.0.0.1:<port>` as the authorization server | [RFC 9728](https://datatracker.ietf.org/doc/html/rfc9728) |
| Authorization server metadata | `/.well-known/oauth-authorization-server` | [RFC 8414](https://datatracker.ietf.org/doc/html/rfc8414) |
| Client registration, in the spec's order: pre-registered, then Client ID Metadata Documents, then Dynamic Client Registration | Both. A `client_id` that is an `https` URL with a path is fetched (10 seconds, no redirects, 5 KB as the [CIMD draft](https://datatracker.ietf.org/doc/html/draft-ietf-oauth-client-id-metadata-document-03#section-10.11) recommends; Claude Code's, VS Code's and Cursor's documents are 317 to 642 bytes), only from a public address: a name that resolves here to loopback, a private network or another special-use address of RFC 6890 is refused before any connection (the draft's §10.7), and the fetch goes to the addresses checked. Through a proxy, the proxy resolves the name; the check is not on the HTTP client's resolver, which resolves the proxy's own name too. The document must name itself as `client_id`, must have `client_name` and `redirect_uris`, and its `redirect_uris` are checked. It is kept for its `max-age`, at most a day, an hour without one; one that fails stays refused for a minute; 64 are kept at most, and past that the one due to expire first goes. A `client_id` is at most 4096 bytes. DCR at `/register`. | [Client registration](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/client-registration); the [2026-07-28 changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog) deprecates DCR in favour of CIMD, but the TypeScript SDK, the Inspector, mcpproxy and Cursor still register |
| PKCE with `S256` | Required; `plain` refused | [RFC 7636](https://datatracker.ietf.org/doc/html/rfc7636) |
| Resource indicators in the authorization and token requests | Checked when sent, compared as URLs: the endpoint or the server's root, as the two metadata documents name them. The TypeScript SDK sends the `resource` of the metadata it read (`selectResourceURL`), so a host that read the root's sends the root. Anything else is refused | [RFC 8707](https://datatracker.ietf.org/doc/html/rfc8707) |
| `iss` in the authorization response | Sent, and advertised with `authorization_response_iss_parameter_supported` | [RFC 9207](https://datatracker.ietf.org/doc/html/rfc9207) |
| Redirect URIs | Loopback `http` on any port ([RFC 8252 §7.3](https://datatracker.ietf.org/doc/html/rfc8252#section-7.3)), `https`, and an app's own scheme (§7.1). `javascript:`, `data:`, `file:` and the like are refused, and so are Windows' shell handlers (`ms-settings:`, `ms-appinstaller:`, `search-ms:`, `shell:` and the rest of `ms-*`). An app's scheme can't be listed in advance (Cursor's is `cursor://`), so this stays a blocklist. | |
| Errors in the authorization request | A page that says what's wrong, never a redirect. Anyone can make up a registered `client_id` with any redirect URI, so no redirect URI is trusted, and redirecting errors would send the browser anywhere without a click. Only Deny, the user's own click, sends `access_denied` to the host. The checks that need no client come first, so a bad request fetches no metadata document | [RFC 9700 §4.11.2](https://datatracker.ietf.org/doc/html/rfc9700#section-4.11.2); MCP's [open redirection](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/security-considerations) rules |

Tokens are 256 random bits. Codes are single-use and live 60 seconds; access tokens live an hour;
refresh tokens rotate and expire after 30 days unused. There are no scopes: a token reaches the one
server. The tokens' SHA-256 hashes, with their expiry and client, are kept in the state directory
(`<origin>.serve-<port>.json`, replaced by a rename on each new token, mode 0600 on Unix), so a
restart signs no host out and the file lets no one in. Access tokens have to be kept as well as
refresh tokens: mcpproxy keeps using an access token that hasn't expired, and when `serve` answered
it 401 after a restart, it neither refreshed nor signed in again (see "Under mcpproxy").
A client_id from `/register` is the registration itself, its name and redirect URIs in base64url
JSON, so it outlasts a restart with nothing stored. mcpproxy keeps the client_id it registered,
and with a random one kept in memory it could not sign in at all after `serve` restarted ("ssoxy
does not know this client_id"). Registering is open to any program that may connect, so a
client_id made up the same way gets nothing a registration wouldn't.

### The sign-in page replaces the dialogs

The authorization endpoint shows a page: "Sign in to `<site>`", which client asks, a button that
opens the login page, and the method's own sign-in steps, the ones its dialog gives for `mcp`. The
button opens the login page in the browser ssoxy reads, which need not be the one showing the
page: `ssoxy-cookies --browser firefox` reads Firefox whatever the default browser is. Where that
browser must be quit after signing in (`ssoxy-cookies` with a Chromium browser on Windows), the
page says that if it is open in that browser, to copy its address first and open it in another
one, since ssoxy reads the session only while that browser is closed. The host's sign-in resumes
from a second page for the same request. The page asks ssoxy every 2 seconds whether the proxy has
the session, which re-reads it no more often than the method allows (3 seconds, or a minute for
`ssoxy-devtools`). It asks with a JSON-RPC `ping` without a session: the server answers it at once,
but checks the sign-in first, as it must for every request, where a GET can get a 405 before that.
Once the proxy has the session, the page shows Allow and Deny. Allow checks the session again
before it sends the host its code, and if the session went out meanwhile, it redirects to the page
again for the same request, so reloading it posts nothing; Deny sends `access_denied`. At most 64
pages are open at once, and a new one closes the oldest. The page has a strict CSP with a nonce for
its one script, cannot be framed, and its form and button only work with ssoxy's own `Origin`, or
with no `Origin` and `Sec-Fetch-Site: same-origin`, which no page can set; `null` never. It sends
`Referrer-Policy: same-origin`: with `no-referrer`, Chromium sends `Origin: null` on the form's
POST, and Allow and Deny never worked in a real browser.

The page names the client as the host of its metadata document describes it ("as vscode.dev
describes it"), or says that a registered client's name is the client's own word, which anyone can
pick ([CIMD §10.10](https://datatracker.ietf.org/doc/html/draft-ietf-oauth-client-id-metadata-document-03#section-10.10)).
It also says where Allow takes the user, the redirect URI's scheme and host, as MCP's
[Localhost Redirect URI Risks](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/security-considerations)
require. It shows no extra warning for a loopback-only redirect, which that section asks for
because a program listening on loopback can claim a well-known client's `client_id` and get the
code. Here nothing such a program gets can be redeemed by anyone ssoxy keeps out: `/token` refuses
a request with an `Origin`, so a web page can't, and other users' programs can't connect. The one
left is a program of the user's own, which the owner check lets in everywhere else too, and which
could take the session from the browser itself (see SECURITY.md).

When the session ends at the site, the proxy answers 401 `session_expired`. `serve` retries once a
401 whose `Retry-After` is 3 seconds or less, as the bridge does, and otherwise answers the host
401 `invalid_token` with the proxy's message in `error_description`. Until a call gets through
again, it refuses refresh tokens with `invalid_grant`, so the host can't renew its token and shows
that the server needs a sign-in, which leads back to the page. Before it refuses one, it checks the
session once more, so a host whose user has signed in again meanwhile renews without the page. The
proxy answers `serve` in JSON whatever the request's `Accept`, so a host's GET for the event stream,
which takes only `text/event-stream`, gets the same 401.

### No aggregator, no HTTP mode for `run`

[mcpproxy](https://mcpproxy.app) already gives agents one endpoint for many servers, starts stdio
servers itself, and signs in to HTTP servers with OAuth, measured below against `serve`: it showed
"Sign-in required" with `auth login --server=ssoxylab`, and its tools once signed in. A
configuration file of servers in ssoxy would duplicate that, and it cuts across ADR 0005: each
method is its own binary, so one ssoxy process cannot serve one site through `ssoxy-cookies` and
another through `ssoxy-extension`. What a user gets from mcpproxy today:

- A local stdio server behind ssoxy (`run`): mcpproxy starts `ssoxy-<method> run …` and serves it
  over HTTP. ssoxy has nothing to add there.
- A remote server: mcpproxy starts `ssoxy-<method> mcp <url>` as it does now, or, with `serve`,
  connects to `http://127.0.0.1:<port>/mcp` and shows the sign-in state in its UI.

A process per site costs little: an idle `ssoxy-cookies serve` debug build on Windows 11 had a
14 MB working set, 3 MB of it private. A single process would need routing per server, one
resource per server in the authorization server, and a session store per site.

### Under mcpproxy

Two open mcpproxy pull requests let it start `serve` itself: a server entry with a
`command` and an HTTP `url` ([smart-mcp-proxy/mcpproxy-go#2136](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2136)),
for a program that is the MCP endpoint, and a `services` entry that a server names in `depends_on`
([smart-mcp-proxy/mcpproxy-go#2128](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2128)), for
helpers such as a database. Both ran from private builds of their branches (`3e32741` and
`3e1ae89`) against the lab, with their own config and data directories, headless, on Windows 11:

| | `command` and `url` (#2136) | `services` and `depends_on` (#2128) |
|---|---|---|
| Entries | One | Two: the service and the server |
| Ready when | `url` accepts a TCP connection | `ready_url` answers below 500 (`/mcp`'s 401 counts) or `tcp://` connects |
| Signed out at start | "Sign-in required", with `serve` kept running for the sign-in | "Waiting for service ssoxy", then "Sign-in required" 3.3 s after mcpproxy started |
| Signed in through ssoxy's page | "Connected (5 tools)" 1.9 s after Allow | 1.8 s |
| `serve` killed (`taskkill /F`) | Shown as failed with its last output, relaunched, "Connected" 6.6 s later | Restarted after 1 s, "Connected" 3.3 s later |
| mcpproxy restarted | "Connected" 1.2 s after it started | Not measured |
| The server's `env` edited | Relaunched, "Connected" 3.3 s later | Not measured |
| What `serve` printed | Its last lines, in the server's error when it exits | The service's last 500 lines, in the API and Web UI |

The docs recommend `command` and `url`: one entry, and the sign-in state belongs to the server
whose process it is. mcpproxy also refuses to start it when something else answers on `url`.
`services` is for programs a server needs beside it. It came back from a kill faster only because
its first restart waits 1 second.

Before the tokens were kept, the same kill under #2136 left the server at "Authentication required"
45 seconds later: mcpproxy reused its access token, got 401, logged "OAuth authorization error
during MCP init but valid token exists - skipping browser flow", stopped `serve` and waited for the
user. With the tokens kept, every row above came back without a sign-in.

What mcpproxy needs from `serve`, and how it gets it:

- Readiness: the port is bound before the proxy starts, and `/mcp` without a token answers 401 at
  once, without reading the session. mcpproxy's probe runs as the user, so the owner check lets it
  in. So `serve` has no `/healthz` route.
- Stopping: mcpproxy stops `serve` with `TerminateProcess` on Windows, and with SIGTERM to its
  process group, then a kill, on macOS and Linux. Each token is saved when it is issued, so there is
  nothing to flush.
- Restarts: a start that fails, such as a busy port, exits non-zero with one line saying why, which
  mcpproxy shows and retries with its backoff.
- Logs: one line when `serve` starts, one when it stops, one per sign-out, and a refused connection
  at most once a minute, with how many were left out. Under #2128, a kill and restart logged only
  the "serving …" line and one re-read of the session for each start.

### `mcp` asks the host to sign in

A stdio server has no 401, but MCP 2025-11-25 gave every server a way to say that the user must
open a page first: the error `-32042` (`URLElicitationRequiredError`), for a request that "cannot
be processed until an elicitation is completed"
([Elicitation](https://modelcontextprotocol.io/specification/2025-11-25/client/elicitation#url-elicitation-required-error)).
2026-07-28 replaces it with an `input_required` result that carries an `elicitation/create` request
([Multi Round-Trip Requests](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr)).
Signing in to the site is what URL mode is for: third-party authorization on the user's behalf,
which never passes through the host. The bridge now answers with them while the session is out,
and the page is `serve`'s, served by the proxy:

| The host speaks | Request | The bridge answers |
|---|---|---|
| 2025-11-25 or older | `initialize` | Itself, with `tools.listChanged`, the host's protocol version if the bridge knows it (2025-03-26 to 2025-11-25) or else 2025-11-25, and no instructions, which hosts keep (Claude Code puts them in the model's prompt). The server's own `initialize` waits until the session is there. |
| 2025-11-25 or older | Anything else | `-32042` with one URL elicitation: the page, a message naming the site, and one `elicitationId` per sign-in |
| 2026-07-28, with `elicitation.url` in the request's client capabilities | `tools/call`, `prompts/get`, `resources/read` | `input_required` with a URL-mode `elicitation/create` for the page, and `requestState` |
| 2026-07-28 | Anything else, or from a host without `elicitation.url` | `-32000`, with the page's address in the message. The spec allows `input_required` only on those three, and only for a client that declares the mode. |

The page is at `<proxy>/.ssoxy/sign-in?id=<random>` and gets `serve`'s checks: only the user's own
programs connect, `Host` must be the proxy's address, the id must match, its button takes a post
only as `serve`'s form does, and its check refuses other sites' pages. It gives the method's steps
and opens the login page in the method's browser, as `serve`'s does. Once the session is there it
says to go back to the host. It has no Allow step, since the host gets nothing from the page.

The bridge takes a sign-in page only on the proxy's own address, so a server's error can't send the
host elsewhere.

Once the bridge has refused a request, it checks the session 3 seconds later, backing off to every
30, for as long as the host is connected (the page checks every 2 seconds). Its checks read the
session only where a read costs the user nothing, as for `ssoxy-cookies`. A method that reads at
most once a minute because a read takes the screen or asks for Allow gets the proxy's last read
instead: only the page's checks and the host's own requests read, and those come while the user is
there. When the site answers, the bridge initializes the server for real if it hadn't yet, then
sends `notifications/elicitation/complete` with the elicitation's id to a host that declares
`elicitation.url` and got it, and, if the host's tool list was refused,
`notifications/tools/list_changed`. If that `initialize` fails, it tries again on the same schedule.
Meanwhile a request after a signed-out `initialize` gets one check of the session, which the proxy
answers from its last read: still out, the bridge answers at once, without the server's handshake;
back, it starts the server's session, and a failure there that isn't a sign-in, such as a server
that is down, is the answer. A read the user declined ("Not now" to the screen) is no sign-out: the
host gets the proxy's words as an error, and no page that would ask again.

A 2026-07-28 retry that echoes the `requestState` waits up to 15 seconds for the session before it
goes on, which the spec allows ("It may need to block until the request is fulfilled"): well under
the 60 seconds the TypeScript SDK gives a request (`DEFAULT_REQUEST_TIMEOUT_MSEC`), which the call
itself needs too. Without the session by then it gets `input_required` again with only the
`requestState`, so the host retries without asking the user again: without `inputRequests` a client
"MAY retry the original request immediately", and a retry that lacks an answer gets a new
`InputRequiredResult` rather than an error, as the spec's SHOULD asks
([MRTR](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr)). A retry
that declined or cancelled gets an error naming the page at once. The `requestState` is a fixed
string and only makes the request wait for the session: a
forged one can delay a request and do nothing else, so it needs no integrity protection (the spec
requires it unless "tampering can cause nothing worse than request failure").

#### The capability decides who guides the sign-in

The capability rules cover requests the server sends: "Servers MUST NOT send elicitation requests
with modes that are not supported by the client", and 2026-07-28's `inputRequests` must be declared.
None covers `-32042`, an error the server returns, and the spec's error handling says servers
"MUST return" it for such a request. So every 2025-era host gets `-32042`, whatever it declares.
One that doesn't open URLs still shows the error's message, which has the page's address: the
TypeScript SDK turns `-32042` into a `UrlElicitationRequiredError` without checking its own
capabilities, and mcpproxy shows the page either way (measured below).

`elicitation.url` decides who guides the user instead, and only for `tools/call`, `prompts/get`
and `resources/read`, the requests 2026-07-28 allows `input_required` on. A host that declares it
shows the page for those, so ssoxy opens no dialog (ADR 0011), login page or notification (ADR 0008)
for them: the bridge marks them with a header, `ssoxy-sign-in`, which the proxy strips before the
site. So does the `DELETE` that ends the server's session at exit, since the host has left. Every
other request, `initialize` and the listings included, goes without it, and ssoxy guides the
sign-in as for any host: its dialog, or the login page and a notification. Not every host shows a
refused listing: Claude Code 2.1.334 declares `elicitation: {form, url}` by default but handles
`-32042` only on `tools/call`, and for `tools/list` logs "Failed to fetch tools" and keeps none
(read from its binary's strings). Marking those too would leave a signed-out start under it with
no tools and nothing shown. mcpproxy does show one, so its user gets ssoxy's prompt as well as
mcpproxy's "Sign-in required", at start and after a refused call, which mcpproxy follows with a
listing (measured below). A host that doesn't declare `elicitation.url` gets ssoxy's guidance on
every request, and the page in the error as well.

A signed-out start shows the dialog, as `run`'s does. Before, `mcp` showed none until a request had
gone through, because a host stopped ssoxy when the bridge's `initialize` failed, closing the
dialog with it; the bridge now answers that `initialize` itself.

#### What a signed-out start costs

Until this change, a signed-out `initialize` failed and the host dropped the server, or, as
mcpproxy does, retried it at waits of up to 5 minutes. Answering it locally keeps the server, but
until the session is there the host sees ssoxy's name, version and capabilities instead of the
server's, and none of its instructions, prompts or resources. Only the tool list is announced again
once it is back. Host notifications sent before then are dropped, since the server has no session
to send them to. The server's own `initialize` may settle on another protocol version than the one
the bridge answered with; the host keeps speaking the bridge's, and the bridge sends the server's
in `MCP-Protocol-Version`. Within 2025-03-26 to 2025-11-25 the transport is the same.

A host that speaks both 2025 and 2026-07-28 probes a stdio server with `server/discover`, falls back
to `initialize` on an error, and keeps that choice for the life of the process. Signed out, the
probe gets the bridge's `-32000`, so the host falls back to 2025. The bridge doesn't answer the
probe itself, as it does `initialize`: `supportedVersions` must be the server's, which the bridge
can't ask while signed out, and the bridge forwards each era as it is without translating. Naming
2026-07-28 would break a 2025-only server, which is what most remote servers are today; naming only
2025 versions is what the fallback already gets. So a dual-era host that starts signed out stays on
2025 until it restarts, and a server that speaks only 2026-07-28 then fails until it does.

### `run`

This ADR covers `serve` and the `mcp` bridge only. Doing the same for `run` needs a wrapper that
reads the stdio stream between the host and a local server, which is left for a follow-up.

## Hosts, measured

A lab, a throwaway example program, put core's fake MCP server behind a gate that answers
401 while signed out, with `/login` and `/logout` standing in for the browser sign-in, and ran
`serve` in front of it. A Python stand-in for the browser opened the authorization URL each host
printed, polled the page, signed in and clicked Allow or Deny. Hosts ran with scratch config and
home directories, headless, on Windows 11.

| Host | Registration and redirect | Signed out | After Allow | After the session ended at the site |
|---|---|---|---|---|
| Claude Code 2.1.334 (`claude mcp add --transport http`, `mcp list`, `mcp login --no-browser`, in a hidden pseudo-console) | CIMD, `client_id=https://claude.ai/oauth/claude-code-client-metadata`, redirect `http://localhost:<port>/callback` on a new port each time; sends `resource`, no `scope` | `mcp list`: "! Needs authentication", no browser opened. `mcp login` printed the URL 0.8 seconds in. | "Authenticated with "ssoxy-lab". Its tools are now available in Claude Code."; `mcp list`: "✔ Connected" | Next call 401 `invalid_token`, refresh refused, "! Needs authentication" again. Signing in again worked. Deny: "OAuth error: access_denied". After a `serve` restart, before step 5 kept the tokens: "! Needs authentication"; not measured since. |
| TypeScript SDK 2.4.0 (`@modelcontextprotocol/client`) | DCR, loopback redirect | `connect` threw `UnauthorizedError` and called `redirectToAuthorization` at 0.1 seconds | Tokens saved at 4.5 seconds, `tools/list` and `echo` worked | The call failed with `OAuthError` carrying ssoxy's message. The SDK did not start a new authorization by itself; that is up to the host's provider. |
| MCP Inspector CLI 2.17.0 (`MCP_AUTO_OPEN_ENABLED=false`) | DCR, redirect `http://127.0.0.1:6276/…` | Printed "Please navigate to: …" at 2.6 seconds | "Authorization complete." at 4.8 seconds, tools listed | Not measured |
| mcpproxy v0.74.0-dev, a private instance with its own config and data directory, `HEADLESS` | DCR | "Sign-in required", `auth login --server=ssoxylab`; `auth login` printed the URL | Online, 5 tools | The call failed with an authentication error ("no valid token available, authorization required" in the first run), and the server showed "Sign-in required" again |

From their documentation, not measured:

| Host | What it does | Source |
|---|---|---|
| VS Code | CIMD (`https://vscode.dev/oauth/client-metadata.json`), with DCR as fallback; redirects `http://127.0.0.1:33418/` and `https://vscode.dev/redirect`; asks before it opens the browser | [MCP developer guide](https://code.visualstudio.com/api/extension-guides/ai/mcp), [Keycloak's MCP guide](https://github.com/keycloak/keycloak/blob/main/docs/guides/securing-apps/mcp-authz-server.adoc), [microsoft/vscode#257277](https://github.com/microsoft/vscode/issues/257277) |
| Cursor | DCR; "Needs login" in Settings → Tools & MCP, then the browser; redirect `cursor://anysphere.cursor-mcp/oauth/callback` | [Zato's Cursor guide](https://zato.io/docs/ai/mcp/clients/cursor.html), [Cursor forum](https://forum.cursor.com/t/vercel-mcp-oauth-fails-app-configuration-error-redirect-url-is-invalid/159005) |
| Claude Desktop and claude.ai | Custom connectors connect from Anthropic's cloud, so `127.0.0.1` is out of reach; local servers in `claude_desktop_config.json` are stdio only | [Custom connectors](https://support.claude.com/en/articles/11175166-get-started-with-custom-connectors-using-remote-mcp), [anthropics/claude-ai-mcp#9](https://github.com/anthropics/claude-ai-mcp/issues/9) |

All four ran again with the owner check on, with the same results and no connection refused.

Every host that connects to a local URL showed the sign-in state in its own UI, where `mcp`'s 401
reaches the host as a tool error. Claude Code opened no browser until asked to sign in; the
Inspector and mcpproxy ran with their browser opening turned off, so whether they open one by
themselves was not measured.

### `mcp`'s URL sign-in

A second lab ran `mcp` the same way, against the same gate, with dialogs, notifications and the
browser off; a script stood in for the browser on ssoxy's page, and the lab's `open_login` only
logged each opening of the login page. Windows 11, headless, scratch config and data directories.
The rows ran at this PR's head, with mcpproxy built from #2134's `36ced41`. Earlier versions of
this PR marked every request of a host that declares `elicitation.url`, and ssoxy then opened
nothing under mcpproxy with `client_features`.

| Host | Signed-out start | Signing in on the page | Session ended at the site |
|---|---|---|---|
| mcpproxy built from [#2134](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2134), `client_features: ["elicitation"]` | ssoxy opened the login page as it started. "Sign-in required", with the page as its sign-in URL, 5.8 seconds after mcpproxy started | "Connected (5 tools)" 5.2 seconds later | The call failed with "URL elicitation required", and ssoxy opened nothing for it; "Sign-in required" again 2 seconds later. mcpproxy listed the tools again right after the call, then 3 to 30 seconds apart: ssoxy opened the login page at the first listing and again a minute later |
| The same, without `client_features` | The same, 4.1 seconds after mcpproxy started | 4.7 seconds | The same, but ssoxy opened the login page for the call itself |
| mcpproxy v0.74.0-dev (released, no URL elicitation) | Connected, no tools; "URL elicitation required" on each listing | Tools listed 1.5 seconds after the sign-in, on `list_changed` | Not measured |
| Claude Code 2.1.334, `claude mcp list` | ssoxy opened the login page. `! Connected · tools fetch failed — ssoxy: Sign in to … : <page>`, in 6.1 seconds | | |
| Claude Code 2.1.334, `claude -p` (Haiku) | Connected, and the model was told that listing the tools failed. ssoxy opened the login page | | |
| The same, with an `Elicitation` hook that does what the user would on the page | | | `-32042` for the call, once the bridge had waited a second for the proxy's next read. The hook got mode `url` and the page; Claude Code retried and the call returned "hi" 0.3 seconds after the refusal. ssoxy opened the login page only when the hook pressed the page's button |
| The same, without the hook | | | Claude Code cancelled the elicitation, and the model got "URL elicitation was canceled by the user", without the page. ssoxy opened nothing, nor when Claude Code left |

Before this change (`mcp` at the head of `serve`'s steps), Claude Code showed
`✘ Failed to connect — -32000: ssoxy: the session for … expired; log in at …`,
and mcpproxy marked the server failed with the same message and retried later;
[Run ssoxy under MCPProxy](https://ssoxy.felipecrs.com/guides/mcpproxy/) measured 38 seconds from the login to the tools that way.

A client of mcpproxy's own endpoint, declaring URL elicitation or not, got a tool error with "URL
elicitation required: 1 elicitation(s) needed" and no page: mcpproxy keeps the sign-in in its own
UI. Each tool listing from a host without `elicitation.url` took about 3 seconds while signed out,
the wait for the proxy's `Retry-After` before the bridge started the server's session. The bridge
now answers it from one check of the session, in under a second in its tests.

## Alternatives considered

- Stay with `mcp` only. It works with every host, needs no long-running process, and the dialogs
  of ADR 0011 already guide the sign-in. But the host never learns that a sign-in is pending, and
  mcpproxy treats a logged-out start as a failure. `serve` would sit next to it.
- A fixed secret in the host's configuration, sent as a static header, with no authorization
  server. Claude Code, VS Code and mcpproxy can send static headers. It would be much smaller, but
  the host would see an expired session as one more error and show no sign-in state.
- An OAuth crate for the authorization server. ssoxy needs only public clients with PKCE, with no
  scopes, users or stored consent, and that fits in `serve.rs` next to the front and the page. The
  only new dependency is `ring` for SHA-256, already in every binary through rustls; `Cargo.lock`
  gains one edge. [`rmcp`](https://docs.rs/rmcp/latest/rmcp/transport/auth/struct.AuthorizationManager.html)'s
  `transport::auth` is the client side of the flow: it discovers and uses an authorization server
  and is not one.
- A secret path in the URL instead of the owner check. See "Only the user's own programs".
- An aggregator with a configuration file. See above.
- `-32042` only for hosts that declare `elicitation.url`, and `-32000` for the others. The spec
  doesn't ask for it, and mcpproxy without `client_features` showed "Sign-in required" only because
  it got `-32042`.
- An `elicitation/create` request in the middle of the call, as 2025-11-25 also allows. It needs
  the capability, and a host that answers it while its call waits; the error ends the call, and
  the host retries once the user is back.
- Failing a signed-out `initialize`, as before: the hosts above drop or retry the server, and
  mcpproxy took up to minutes to list its tools after the sign-in.

## Consequences

- A host that runs as another user, or that ssoxy cannot open on Windows, is refused. That
  includes, untested, an elevated host when `serve` is not elevated.
- A host on the other side of WSL is refused: a Windows host connecting to `serve` in WSL, or the
  other way. Its connection reaches `serve` through WSL's forwarding, whose socket isn't the host's,
  so ssoxy can't tell whose program it is. The log line says so; the host and `serve` have to run
  on the same side.
- The tokens' hashes live in a file in the state directory. Deleting it signs every host out; a
  copy of it gets no one in.
- On Windows, `ssoxy-cookies` can't read Chrome or Edge, and reads the other Chromium browsers only
  while they're closed. If the sign-in page is in that browser, quitting it closes the page, and the
  user opens its copied address in another browser. `ssoxy-devtools` and, once it has `serve`,
  `ssoxy-extension` read the running browser.
- A host that runs in a web page sends `Origin` and is refused. None of the hosts above does.
- A host whose client metadata document is on a private network, such as a company's own
  document server, is refused. None of the hosts above is.
- Hosts that only take stdio servers, or that connect from the cloud, keep using `mcp`.
- Under mcpproxy, an `mcp` user who is signed out gets two prompts: ssoxy's, and mcpproxy's
  "Sign-in required" with ssoxy's page. Without dialogs, ssoxy opens the login page again about once
  a minute while mcpproxy keeps listing the tools, as `mcp` did before this change.
- A host that declares `elicitation.url` but can't show the page right now, as `claude -p`
  without a hook, gets no dialog or notification from ssoxy for a tool call either. Its user sees
  what the host shows, which in Claude Code's case doesn't include the page.
- With `ssoxy-devtools` and no dialog to click Continue in, nothing reads the session by itself
  after a signed-out start: the bridge's checks don't, so the sign-in shows at the host's next
  request, or when the page, if the host showed it, checks. A host that lists no tools sends none
  until it reconnects.
- `ssoxy-capture` without dialogs still stops when it starts signed out, under `mcp` too (ADR
  0007). The bridge's own `initialize` would keep the host, but each host request a minute apart
  would take the screen again while the user signs in, with no Continue to say when they're done.
  With dialogs on it starts, since it reads at the first request, which asks first.
- Until a signed-out `mcp` has the session, the host doesn't see the server's own capabilities,
  instructions, prompts or resources.

## Plan

The work lands as two pull requests, in steps: 1 to 5 for `serve`, and 6, stacked on them, for
`mcp`.

| Step | What | Files |
|---|---|---|
| 1 | Hidden prototype for `ssoxy-cookies`, the flow test, this ADR | `crates/core/src/serve.rs`, `crates/core/src/lib.rs`, `crates/core/Cargo.toml`, `crates/cookies/src/main.rs`, `crates/core/tests/serve.rs` |
| 2 | The owner check on each connection, and its section in SECURITY.md | `crates/core/src/serve/peer.rs`, `crates/core/src/browser.rs`, `crates/core/Cargo.toml`, `SECURITY.md` |
| 3 | Texts and logging for `serve`: an expiry message that says to sign in through the MCP host, and one stderr line per sign-out instead of one per request; a re-read that fails as the last one did prints nothing, for every method | `crates/core/src/proxy/mod.rs`, `crates/core/src/serve.rs`, `crates/core/src/upstream.rs` |
| 4 | Show it: `serve` in `ssoxy-cookies` and `ssoxy-devtools`, the page opening the login in the method's browser with its steps, a section in the README and in docs/mcpproxy.md, this ADR accepted | `crates/cookies/src/main.rs`, `crates/devtools/src/main.rs`, `crates/core/src/serve.rs`, `README.md`, `docs/mcpproxy.md` |
| 5 | Run under mcpproxy: tokens kept across restarts, the port bound first, a stop on SIGTERM and Ctrl-Break, refused connections logged at most once a minute, and docs/mcpproxy.md starting `serve` from mcpproxy | `crates/core/src/serve.rs`, `crates/core/src/expiry/login.rs`, `docs/mcpproxy.md`, `README.md`, `SECURITY.md` |
| 6 | `mcp` asks the host to sign in: `-32042` and `input_required` with the page, the page in the proxy, a local `initialize` while signed out, the completion and `list_changed`, the `ssoxy-sign-in` header | `crates/core/src/bridge.rs`, `crates/core/src/bridge/sign_in.rs`, `crates/core/src/proxy/mod.rs`, `crates/core/src/proxy/page.rs`, `crates/core/src/serve.rs`, `crates/core/src/run.rs`, `crates/core/src/upstream.rs`, `README.md`, `docs/mcpproxy.md`, `SECURITY.md` |

Later, each on its own:

- `serve` for `ssoxy-extension`: the same few lines as `ssoxy-devtools`. Added with ADR 0025.
- Not `ssoxy-capture`: each read takes the screen, and the page re-reads once a minute while it is
  open, without the question `serve` turns off with the other dialogs.
- How to keep `serve` running at login for hosts that start nothing (a Task Scheduler task, a
  launchd agent, a systemd user unit), as documentation, so ssoxy itself still registers no
  service (ADR 0001).

## Verification

`crates/core/tests/serve.rs` drives the flow a host does against a site that answers only with
the session: the 401 and its metadata, registration, the page while signed out (Allow goes back to
a new page for the same request), the sign-in noticed by the page, the code (refused the second time), a call that
reaches the site with the session, and, once the session ends there, 401 `invalid_token` with the
refresh token refused, with "sign in again from your MCP host" in `error_description`. The page
names the method's browser and its step after signing in, its button opens the login page through
the method, and the button and the form refuse a POST without the page's `Origin` (or, with no
`Origin`, without `Sec-Fetch-Site: same-origin`). A call to `/mcp`, `/register` or `/token` with
another site's `Origin` gets 403. A host's GET for the event stream gets the same 401 once the
session ends, and a refresh after the user signed in again goes through. A client registered with
one `serve` signs in with another, as after a restart. That the page's checks print nothing while
the session is out, and that a sign-out logs one line, was measured in the lab, not tested.

Each check that keeps others out has a test that fails without it; each was removed once to see
that test fail: PKCE (a wrong or empty verifier), the code's binding to its `client_id` and
`redirect_uri`, `resource` in the authorization and token requests, `Host` (another host name,
another port, no port), the form's `Origin` (none, `null`, another origin) and `Sec-Fetch-Site`
without one, the button's page id, the `Origin` refusal on `/register` and `/token`, the owner check (a
connection from `127.0.0.2` gets no answer), the `127.0.0.1` rule and the whole-address lookup in
`/proc/net/tcp` (a fixture row from `127.0.0.2` on the user's port), the CIMD address check
(`127.0.0.1`, `localhost` and `::ffff:7f00:1` refused with no connection made), its 5 KB cap (a
body that never ends is cut off) and its 64 documents, authorization errors never redirected (also
for a made-up `client_id` with an `https://evil.example` or `vscode://` redirect), the event
stream's 401, the refresh after signing in again, `Bearer` in any case, and the root metadata's
`resource`. Also tested: the CIMD URL rules (an `http` URL, no path, a `..` segment, a user name, a
`client_id` over 4096 bytes), the special-use ranges, a refused fetch kept for a minute, the oldest
page closing past 64, and a token kept across a restart of `serve` on the same port still working
on `/mcp`. `crates/browser/tests/browser.rs` drives the page in headless Chrome, and
`crates/cookies/tests/firefox.rs` in headless Firefox over WebDriver BiDi: Allow sends the host its
code. In Chrome with `Referrer-Policy: no-referrer`, it gets ssoxy's 403 instead.

The session check sends a `ping`, checked against the TypeScript SDK 1.29.0 behind a session
cookie the site can end. With the session ended, a stateful server that checks it for every method
answered GET and the ping 401; a stateless one written as the SDK's README writes it answered GET
405 (its GET handler has no session check) and the ping 401. With the session valid, the ping got
400 ("No valid session ID") and 200. Through `serve`'s proxy, the page said signed out and then
signed in for both.

`src/serve/peer.rs` tests that a connection from the test's own process passes the owner check, on
every OS in CI, that one from `127.0.0.2` doesn't (Linux and Windows), and reads the uid from
`/proc/net/tcp` lines captured in WSL. In WSL (Ubuntu 26.04), the Linux build of `ssoxy-cookies
serve` answered the user's `curl` (200 on the metadata). `curl` run as `nobody`, `nobody` connecting
from `127.0.0.2` on the port of the user's own open connection, and Windows' `curl.exe` through
WSL's localhost forwarding each got "Connection reset", with "refused a connection from
127.0.0.1:…: ssoxy could not tell it comes from a program of this user's" on ssoxy's stderr.

After steps 3 and 4, again on Windows against the lab: Claude Code went from "! Needs
authentication" to "✔ Connected" and back after a logout at the site. The TypeScript SDK's call
after the logout failed with `OAuthError ssoxy: the session for … expired; sign in again from your
MCP host`. mcpproxy signed in, and after a restart of `serve` signed in again with the client_id it
had kept and called a tool. With the sign-in page open and signed out for 60 seconds, the log got 17
"could not re-read the session" lines before and one after.

After step 5, unit tests check that tokens kept in the file still work after a reload, that the
file holds no token, that an expired one is dropped, that a refresh token works once and only for
its client, that the file is 0600 on Unix, and that a busy port gets its message. The mcpproxy rows
above are step 5's, on Windows. `ssoxy-cookies serve` on a port another program held printed the
port line and exited 70. Ctrl-Break in a console with no window, and SIGTERM in WSL, each printed
"ssoxy: stopped serving … on Ctrl-Break" (or `SIGTERM`) and exited 0.

For step 6, `src/bridge.rs` tests a host that opens URLs through the whole sign-in: the local
`initialize`, `-32042` with the page, the page and its check, the button refused without the
page's `Origin`, then the completion with the same `elicitationId` and `list_changed` once the
session is there, and the tools. A host that doesn't open URLs gets the page too but no completion,
and neither gets instructions. For a host that opens URLs, the proxy opens no login page for a
refused `tools/call` and opens it for a refused `tools/list`, and the server never sees the
`ssoxy-sign-in` header. The bridge's checks don't read a source that reads at most once every 4
seconds, and the host's next request does. A read the user declined is an error, at a request and
at a check after a signed-out `initialize`. A request answered from a read older than it waits for
the proxy's `Retry-After` and goes through. A second `initialize` after the site ended the session
gets a new server session once signed in, and a server that fails its `initialize` after the
sign-in is reported as such. A 2026-07-28 host gets `-32000` naming the page for `tools/list` and
`input_required` for `tools/call`; a retry that accepted, or that answered nothing, waits for the
session or after 15 seconds gets `input_required` with only the `requestState`, and a declined one
fails at once naming the page. Removing each of these made its test fail. The lab results are in
"`mcp`'s URL sign-in" above, from before ssoxy guided `initialize` and the listings itself. The
2026-07-28 path ran only in tests: the hosts measured negotiated 2025-11-25.

The hosts above ran against the lab on Windows. Not tested: a real site with a real browser, macOS
(beyond CI), a connection from another user on Windows (no second account to test with), an
elevated host, VS Code and Cursor (documentation only), and `ssoxy-devtools serve` against a real
browser.
