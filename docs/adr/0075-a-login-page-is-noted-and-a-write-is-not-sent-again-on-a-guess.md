# ADR 0075: A login page served to a client that asked for no type is noted, and a write is not sent again on a guess

Status: accepted (2026-12-17). Adds to [ADR 0063](0063-a-json-client-s-redirect-to-the-login-page-is-an-expiry.md),
which left the first case open, and to [ADR 0049](0049-let-the-site-renew-first.md), whose flow
sends a request again. Measured with a local fake site; a real SSO perimeter is not.

## Context

[Issue 309](https://github.com/felipecrs/ssoxy/issues/309) is still open for a live check. Two
things turned up while closing the gaps ADR 0063 left.

**A login page reaches a client that asked for no type, and nothing says so.** ADR 0063 makes a
same-host redirect to a login page an expiry for a client that asked for JSON, and a 2xx HTML page
was one already. A client that sends no `Accept` (Go's HTTP client) or `*/*` (curl, Node's `fetch`,
Python's requests) gets neither: its `302` passes, it follows the redirect, and the login page
reaches it as the answer. ADR 0063 rejected a stderr line for "a 2xx HTML page passed to a
non-browser client", because such a client fetches HTML on purpose and each page would be a line.
That holds for HTML in general. It does not hold for one whose request path is a login page: a
client with a session has no reason to ask for the site's login page except by following a
redirect to it.

**The expiry flow sends a write twice.** A request that gets a non-`Fine` verdict is sent again
once the session has been read again, whatever its method, and again after the sign-in dialog. A
`401` says the site refused the request. The other verdicts are guesses from the answer's shape: a
redirect to another host, a redirect to a login page, an HTML page served with `2xx` to a client
that asked for JSON. A write the site handled can get any of them: a redirect on to a payment
provider, a logout, a confirmation page. Measured in the proxy's tests, with a site that answers a
`POST`, `PUT` or `DELETE` that way and a session read that is `Renewed`:

| The site answers a write with | Requests the site got, before | After |
| --- | --- | --- |
| `302` to another host | 2, the client got `401 session_expired` | 1, the client got the `302` |
| `302` to `/login` | 2, the same | 1, the `302` |
| `200 text/html`, client accepts `application/json, text/plain, */*` | 2, the same | 1, the `200` |
| `401` | 2 | 2: a refusal is sent again |

Reading the code had the same result: `Refresh::Renewed`, the wait for the site's own renewal and
the sign-in dialog all go back to the top of the loop with `request.clone()`.

## Decision

- **A login page served as HTML with `2xx`, to a `GET` of a login path, from a client that asked
  for no type (`Accept::Any`), passes through, with one line on stderr** that says the site
  answered with its login page and where to log in. At most once a minute across wrappers
  (`login::claim`, like the other notices). Nothing is read again, retried or opened: the client may
  have wanted the page. Not through the tunnel, where a browser loads the login page for the person
  signing in, nor for a client that named only other types (`text/html`), nor for a write.
- **A write is sent again only after a `401`.** A write answered with a `2xx` or a `3xx` passes
  through as the site sent it, with the same kind of line (the status, that it was not sent again
  and where to log in). It opens nothing and reads nothing. A `403` keeps its flow: the site
  refused it, so nothing ran.

No site is named, no new failure code or event, and the output contract is unchanged.

## Alternatives

- **`Suspect` for the login page.** It re-reads the session and sends the request again. A page
  fetched on purpose would cost a session read (a Keychain prompt on macOS with the cookies method)
  for a hint. Revisit with live evidence that the read heals this shape.
- **`Expired` for the login page.** It opens the login page and the dialog for a page the client
  asked for. Rejected, as in ADR 0063.
- **A note for every HTML page.** The noise ADR 0063 rejected.
- **Carry the method into `judge` and answer `Fine` for a write's guesses.** The same
  requests-sent count, but silent: the person would not learn that the answer was a login. The
  policy is about what to do with a verdict, so it sits where the request is sent again.
- **Open the login page and answer `401` for a write, without sending it again.** The client reads
  "expired, retry", and retries a write that may have run.

## Cost

A write whose session really expired, answered by the gateway with a redirect, no longer gets
`401 session_expired` and the login page opened for it. The client gets the gateway's redirect, and
stderr says where to log in. The next read (a `GET` or an MCP call that asks for JSON) takes the
documented flow.

## Not measured

A real Grafana behind an SSO perimeter, and whether the reporter's client sends an `Accept`.
