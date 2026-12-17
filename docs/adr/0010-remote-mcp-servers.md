# ADR 0010: Bridge remote MCP servers to stdio

Status: accepted (2026-12-02). Amended by ADR 0014 (2026-12-03): while signed out, `mcp` answers `initialize` itself and asks the host to open ssoxy's sign-in page.

## Context

Some MCP servers run on a web server instead of the user's machine, behind the same browser login
as the rest of their site: Google IAP, oauth2-proxy, Cloudflare Access, or the
app's own login, as for TeamCity's `/app/mcp`. MCP hosts reach a remote server over the Streamable
HTTP transport, authenticated with OAuth (MCP's authorization spec) or with static headers from
their configuration. None of them can send a browser session.

`run` already puts the session on a local proxy, but it needs a command to start, and a host's own
HTTP client cannot be that command. The proxy's port and token change on every run, so no static
host configuration can point at it.

## Decision

Every method binary that can send any HTTP method gets `mcp <url>`. It is a stdio MCP server that
sends each message to the remote endpoint through the proxy and writes back what the server answers.
The logic lives in `ssoxy-core` (`src/bridge.rs`), and each method's `main.rs` only adds the
subcommand.

### `mcp` is a `run` of ssoxy's own bridge

`mcp` builds the `RunArgs` that `run` would get and runs it, with the binary itself as the command
(`<exe> mcp-bridge`, intercepted first thing in `main`). The proxy URL and token reach the child in
`SSOXY_MCP_URL` and `SSOXY_MCP_TOKEN`, through `run`'s usual `--env`, with `{url}` and `{token}`
replaced.

So everything `run` does applies unchanged and keeps applying as `run` changes: the first read of
the session and its errors, the 401 when the session expires, the re-read, the login page opened once
per site and minute, notifications, signal handling and exit codes. The cookies stay in the proxy
process, and the bridge only ever holds the per-run token. ssoxy already starts itself as a child
this way for the hidden `probe` client and for the extension's native host.

The cost is a second process. On the Linux debug build, which overstates both, the bridge used
17 MB RSS next to `run`'s 26 MB, and it takes 19 ms to start and exit against 3 ms for `--version`,
once per session.

### What the bridge does

The bridge leaves messages as they are, but for `ping`, which it answers itself; the host and the
server negotiate the protocol between themselves. It does what the transport asks of a client,
both in its versions with sessions
(2025-03-26 to [2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports))
and in the stateless
[2026-07-28](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http):

| Concern | What the bridge does | Source |
|---------|----------------------|--------|
| Order | Requests go out at once and concurrently. Notifications and responses go out one at a time, in the order the host wrote them, each waiting up to 10 seconds for the server to accept it. One that takes longer (a slow re-read of the session, an SSO hop) keeps going, and the next message goes out without waiting for it. | A server that gets `notifications/initialized` after the next request may refuse it: [mcp-remote#310](https://github.com/geelen/mcp-remote/issues/310). |
| Answers | `application/json` and `text/event-stream` (parsed as the [HTML standard](https://html.spec.whatwg.org/multipage/server-sent-events.html#event-stream-interpretation) says). Each message becomes one stdout line: a raw CR or LF in JSON can only be whitespace, so the bridge drops them. | 2025-11-25 "Sending Messages to the Server" |
| Session | Records `Mcp-Session-Id` from the `initialize` answer and sends it on every request. On a 404 to a request that carried it, replays the host's own `initialize` and `notifications/initialized` once, then retries the request. Other requests get the new session only once the server accepted `notifications/initialized`; those that found the old one gone meanwhile wait for it. A failed attempt keeps the old session, so the next request tries again. The host sees no error. | 2025-11-25 "Session Management"; mcp-remote does the same in [`utils.ts`](https://github.com/punkpeye/mcp-remote/blob/edf15ef30b86492b598a437ed9967abb3ca58e80/src/lib/utils.ts) (`isSessionExpired`, `reinitializeSession`). |
| Ping | Answers the host's `ping` itself, with an empty result. Forwarded, a host's health checks (mcpproxy's, every 30 seconds) would read the session every time, and while logged out open the login page and notify once a minute. | Either side may ping, and the receiver answers at once: 2025-11-25 ["Ping"](https://modelcontextprotocol.io/specification/2025-11-25/basic/utilities/ping) |
| Version header | `MCP-Protocol-Version` with the version the `initialize` answer negotiated, or a 2026-07-28 request's own version from its `_meta`. | 2025-11-25 "Protocol Version Header" |
| Origin | ssoxy's proxy sends none for the bridge, where `run` gets the site's own. `ssoxy-browser` can't leave it out, since the browser adds the tab's origin to its `fetch`. mcp-grafana 2.4.0, by default, answers any request that carries one with a 403. | 2025-11-25 "Security Warning": servers must validate `Origin` and answer 403 when it is present and invalid |
| Server messages between calls | Opens the GET stream after `notifications/initialized` is accepted. It accepts only `text/event-stream`, so ssoxy's proxy passes a web page there on instead of taking it for an expired session, which would re-read the browser and open the login page. A 401 (an expired login) or 404 (a lost session) closes it until a request succeeds again. A 405, another 4xx, a redirect or an answer that is no event stream means the server has no stream for this client, and the bridge stops asking. Other failures retry with backoff up to 30 seconds. | 2025-11-25 "Listening for Messages from the Server"; the TypeScript SDK's [`streamableHttp.ts`](https://github.com/modelcontextprotocol/typescript-sdk/blob/main/packages/client/src/client/streamableHttp.ts) also opens it after `initialized`, treats 405 as normal, and gives up on any other error status (`_startOrAuthSse`). |
| Broken streams | Resumes a 2025-era response stream that ends or breaks before its answer with a GET carrying `Last-Event-ID`, the id of the last event dispatched, after the server's `retry`, which the bridge never takes below half a second (the same for the GET stream it opens again): a server that sends `retry: 0` and closes the stream again would be asked in a tight loop. Three failed attempts in a row fail the request, and a stream that connects starts the count again, so a server may close the stream after every event. An answer that is no event stream fails it at once. These GETs also accept JSON, though a server only answers them with a stream or an error, so that ssoxy's proxy takes a login page in place of the stream for an expired session and the host is told to log in. | 2025-11-25 "Resumability and Redelivery"; the TypeScript SDK counts the same way (`_scheduleReconnection` in `streamableHttp.ts`). |
| Shutdown | On stdin EOF, closes long-lived streams and opens no new GET stream, gives the requests in flight 1 second, sends `DELETE` with the session (1 second limit), and exits 0 through `run`. | 2025-11-25 "Session Management"; 2026-07-28 stdio "Shutdown": servers "SHOULD exit promptly" when stdin closes. The TypeScript SDK's stdio client sends SIGTERM 2 seconds after closing stdin (`close` in `stdio.ts`). |
| HTTP errors | A JSON-RPC error body that answers the request, such as the 2026-07-28 `HeaderMismatch`, goes to the host as it is. Anything else becomes a JSON-RPC error `-32000` for that request: the proxy's own message (its expiry message says to log in), from its text or the `message` of its JSON, or else only the status and the media type, since an error page may echo the request, cookies included. The bridge follows no redirect, as the proxy follows none. The proxy reads the session again at most once every 3 seconds (a minute for `ssoxy-devtools` and `ssoxy-capture`) and answers from its last read meanwhile. When that read is older than the request, its 401 carries `Retry-After` with the time until the next read. A request whose 401 says 3 seconds or less waits that long and goes once more, so a login that finished in between (an SSO with a live session at the identity provider takes about as long) works on that call. That needs a method that reads the browser's live cookies, which is `ssoxy-extension`. `ssoxy-cookies` reads the cookie store on disk, which a Chromium-based browser writes up to 30 seconds after the login, so the retry gets the same 401 there: in the SSO lab the first call that worked came 24 to 30 seconds after the login. `ssoxy-devtools` and `ssoxy-capture` read once a minute, so their 401 says more than 3 seconds, and `ssoxy-browser` sends each request through the browser and its 401 carries no `Retry-After`. A notification or response doesn't wait, since it would hold up the next one; a longer wait reaches the host as the proxy's "retry in" message. | |
| 2026-07-28 | Sends `Mcp-Method`, `Mcp-Name`, and `Mcp-Param-*` for tool arguments whose schema in the last `tools/list` carries `x-mcp-header`, base64-encoded with the `=?base64?…?=` sentinel where the spec requires it. Drops from `tools/list` the tools whose annotations break the spec's constraints, with a warning on stderr. On `HeaderMismatch` to `tools/call`, lists the tools again and retries once. Cancels a request by closing its stream instead of forwarding `notifications/cancelled`, knowing the request's version from the request, since the spec's cancel carries none. Keeps `subscriptions/listen` open until EOF. | The 2026-07-28 transport: clients "MUST exclude the invalid tool from the result of `tools/list`", and on `HeaderMismatch` "SHOULD call `tools/list`" and retry. |

## Alternatives considered

- `run` could start [mcp-remote](https://github.com/punkpeye/mcp-remote), the common stdio-to-HTTP
  bridge, and pass it the token with `--header`. But mcp-remote answers a 401 by starting its own OAuth sign-in against the server (`isUnauthorized` in
  `utils.ts`: "The SDK has already opened a browser by the time this surfaces"), which collides with
  ssoxy's 401 for an expired session. It also needs Node.js and a third-party package on every
  machine.
- The bridge could run inside `run`'s process, saving the second one. It would need `run.rs`'s
  session-reading and signal code, which is private to it, so that code would be copied or
  refactored. Starting ssoxy again reuses `run` as it is, for the cost measured above.
- The bridge could be built on the official Rust SDK, [`rmcp`](https://crates.io/crates/rmcp)
  (3.12.0), whose `StreamableHttpClientTransport` is a Streamable HTTP client. But the bridge
  passes messages on unchanged, and a typed SDK would tie it to the methods and versions that SDK
  knows and handle the session its own way. The SDK served as a reference instead.
- A host's own HTTP client cannot be pointed at the proxy: no static configuration can hold a port
  and token that change on every run.
- The bridge does not also speak the HTTP+SSE transport of 2024-11-05. Streamable HTTP replaced it
  in 2025-03-26, and the 2026-07-28 changelog lists it as deprecated. A server that offers only
  HTTP+SSE fails with its own HTTP error, which reaches the host as a JSON-RPC error.

## Consequences

- `ssoxy-ui` has no `mcp`: it can only make GET requests, and a Streamable HTTP client must POST.
- `ssoxy-browser`'s relay hands back a response only once it is complete, with a 5 minute limit. A
  call's SSE answer still works, but its progress notifications arrive with the result, closing the
  stream does not stop the browser's request, and the GET stream would never deliver anything. That
  method sets `SSOXY_MCP_NO_STREAM`, so the bridge never opens it. A 2025-era server that asks the
  host something during a call (sampling, elicitation, roots) sends the question on that call's
  stream, which the relay holds until it ends, so the call fails at the 5 minute limit. A
  2026-07-28 server asks by answering the call instead, which works.
- The bridge holds a server's event until its end arrives, however large; a server that streams one
  endless event grows the bridge's memory.
- A 2026-07-28 stream that breaks before its answer fails the request; that version has no
  resumption, and re-sending with a new id is left to the host.
- JSON-RPC batches (removed in 2025-06-18) are sent on as they are, in order, with no special
  handling.

## Verification

`crates/cookies/tests/mcp.rs` runs the real `ssoxy-cookies mcp` against a fake server in core's
test harness that speaks both versions.

A lab in Docker on WSL put `@modelcontextprotocol/server-everything` 2.4.0 behind oauth2-proxy
7.15.6 and Dex 2.46.1. A real Chromium (Debian trixie, driven by `playwright-core` 1.65.2) logged in
through Dex, and the Linux debug build of `ssoxy-cookies mcp ... --browser chromium` read its
profile:

| Scenario | Result |
|----------|--------|
| No login yet | `run` stops, exit 70, with "Log in to … in chromium" |
| 2025-11-25 session | `initialize`, `tools/list` (31 KB on one line), `echo`; the server's `roots/list` and `sampling/createMessage` reached the host mid-call and the host's answers went back; four progress notifications streamed before the result |
| Server restarted (session lost) | The next call started a new session and returned its result, and so did the one after, with no error to the host; the GET stream, refused with a 404, opened again on the new session |
| Host closes stdin with a 30 second call in flight | `DELETE` 200, exit 0 after 1.02 seconds |
| 2026-07-28 | `server/discover`, `tools/list` (40 KB); `get-header-params` reported `Mcp-Param-Region: eu-west` arriving through both proxies; a cancel without `_meta`, as in the spec's example, stopped a 20-step operation at step 3 with no POST for the cancel; `subscriptions/listen` delivered `tools/list_changed`, and EOF exited at once |
| SSO session expired mid-session (oauth2-proxy cookie lifetime 1 minute) | The call got `-32000` "ssoxy: the session for http://127.0.0.1:18200 expired; log in at http://127.0.0.1:18200/ in your browser, then retry" and the bridge kept running; after a new login in Chromium, the next call worked in the same MCP session |
| Browser cookie the server no longer accepts | `initialize` got the same error; after a new login, the host's next `initialize` and calls worked |
| MCP Inspector CLI 2.17.0 | `tools/list`, `echo`, `get-header-params` |
| `claude -p --mcp-config` | Called `echo` and returned "Echo: hello from claude through ssoxy" |

Not tested against a real server: the `ssoxy-devtools`, `ssoxy-extension`, `ssoxy-capture` and
`ssoxy-browser` binaries (they share the bridge and only differ in how `run` reads the session),
Windows and macOS, and resuming a 2025-era stream. The fake server covers resuming a stream it
closed, one whose connection broke, and one it closes after every event.
