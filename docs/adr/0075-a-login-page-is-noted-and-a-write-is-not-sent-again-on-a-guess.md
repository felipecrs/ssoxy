# ADR 0075: A login page served to a client that asked for no type is noted, and `run` does not send a write again on a guess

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
that asked for JSON. A write the site handled can get one of them: a redirect on to a payment
provider, a confirmation page. Measured in the proxy's tests, with a site that answers a `POST`,
`PUT` or `DELETE` that way and a session read that is `Renewed`, the site got the write twice and
the caller got `401 session_expired` for a write that had run. Reading the code gives the same
result: `Refresh::Renewed`, the wait for the site's own renewal and the sign-in dialog all go back
to the top of the loop with `request.clone()`.

The same guesses are also what a gateway in front of the site answers, before the site has seen the
write. `ssoxy mcp` and `serve` send every call as a `POST` that accepts JSON, and read
`401 session_expired` to start the sign-in. A JSON-RPC call is no write that a site handles and
then sends on to a payment page. So the hazard is `run`'s (and a plain `{url}` client's), and the
gateway case has to keep its flow for the two others.

## Decision

- **A login page served as HTML with `2xx`, to a `GET` of a login path, from a client that asked
  for no type (`Accept::Any`), passes through, with one line on stderr** that says the site
  answered with its login page and where to log in. At most once a minute across wrappers
  (`login::claim`, like the other notices). Nothing is read again, retried or opened: the client may
  have wanted the page. Not for a browser (a request with `Sec-Fetch-Site`, or one `quiet` finds in
  a browser's request), nor for a client that named only other types (`text/html`), nor for a write.
- **In `run`, a write the site may have handled is `Unsure`, and passes through unchanged with a
  line on stderr.** That is a redirect to another host that is no login page, or an HTML page
  served with `2xx` to a client that asked for JSON. A login page here is what `is_login_path`
  matches in the redirect's path, or the host of `--login-url`. `ssoxy mcp` (`args.bridge`) and
  `serve` (`state.serve`) keep the flow for every verdict, as before. The line says that the answer may be a sign-in
  page or the site may have handled the write, that it should be checked before it is sent again,
  and where to log in. It does not say that nothing was sent again, since a `401`, a CSRF `403` or
  a token rotation may have sent it before. A sign-in dialog that is open is told the session
  works, as for any answer that passes.
- **Everything else keeps its flow, replay included.** A `401`, a non-JSON `403`, a same-host
  redirect to a login page for a client that asked for JSON, and a redirect to a login page of
  another host stay an expired session, for a write too: an auth layer in front of the site
  answers before the site handles the write.

This amends [ADR 0013](0013-proxy-authorization.md), which says that a redirect to the identity
provider still opens the login page: for `run` and plain `{url}` writes, only when the redirect
names a login page or `--login-url`.

PUT and DELETE are treated like POST. RFC 9110 calls them idempotent, so a client may repeat them,
but a handled DELETE answered with a redirect is the same hazard: the second one deletes what was
created since, or fails and hides that the first ran. `!method.is_safe()` also covers `PATCH` and
the WebDAV methods.

| `run`: the site answers a write that asks for JSON with | Requests the site got, before | After |
| --- | --- | --- |
| `401` | 2 | 2 |
| `302` to a login page, on the site's host or another, or to the host of `--login-url` | 2, the write handled once | the same: the session is read again and the write goes again |
| `302` to another host, no login page (a payment page) | 2, the caller got `401 session_expired` | 1, the caller got the `302` and a line |
| `200 text/html` | 2, the same | 1, the `200` and a line |

No site is named, no new failure code or event, and the output contract is unchanged.

## Alternatives

- **No flow for any write that gets a guess.** It breaks the gateway case, the common one, for
  `ssoxy mcp`, `serve` and any `POST` API that reads `401 session_expired`.
- **The same rule for `mcp` and `serve`.** A gateway that redirects to an identity provider with no
  login page in its URL (`/oauth2/v2.0/authorize`, `/openid-connect/auth`) would leave them with the
  bare redirect, and no sign-in.
- **`Suspect` for the login page.** It re-reads the session and sends the request again. A page
  fetched on purpose would cost a session read (a Keychain prompt on macOS with the cookies method)
  for a hint. Revisit with live evidence that the read heals this shape.
- **`Expired` for the login page.** It opens the login page and the dialog for a page the client
  asked for. Rejected, as in ADR 0063.
- **A note for every HTML page.** The noise ADR 0063 rejected.
- **Open the login page and answer `401` for a write that is unsure, without sending it again.**
  The client reads "expired, retry", and retries a write that may have run.
- **Tell a payment redirect from an identity provider's by more words** (`authorize`, `saml`,
  `sso`). A payment provider has `/authorize` too, so the double run would return.

## Cost

- A write that a logout answers with a redirect to `/login` is a gateway's answer by this rule, and
  is still sent again after the session is read again. Nothing tells a logout from a gateway.
- In `run`, a gateway that sends a write to an identity provider whose URL has no login page
  (`/authorize`, an IdP's SAML endpoint) and is not `--login-url` no longer gets the flow for that
  write: the client gets the redirect and a line on stderr. Setting `--login-url` to the provider
  restores it. The next read goes through the flow as before.

## Not measured

A real Grafana behind an SSO perimeter, and whether the reporter's client sends an `Accept`. The
bridge and `serve` are not run against the proxy in a test: the proxy's tests start it as each
fronts it, and send the `POST` with the bridge's `Accept`.

## Amendment: a click with no answer is unknown (2026-12-27, [#358](https://github.com/felipecrs/ssoxy/issues/358))

An action's click is a write too. The extension gives one script in a tab 10 s (`RUN_MS`), and the
host gives a request 45 s; a script can run after its answer was given up on (a real run answered
"the tab didn't answer in time" and the frame read the clicked state right after). ssoxy reported that
item as `failed`, which reads as "not done", and an agent that runs it again clicks twice.

**Decision.** `failed` means nothing was clicked. An item that ends short of `done` or `needs_user`
after a click went out, or may have, ends `unknown`, and its `why` says to read the page before
trying it again. A click went out unless the `click` op says otherwise: a refusal before it
(`tab_handed`, a target that moved or is covered). The errors the extension raises after its click
(`tab_unguarded`, `not_a_web_page`), a popup off the action's sites, a hand-off that stayed, a
DevTools error from the mouse press on, a later step that errors or runs out of time (a slow server
and a click the page ignored look the same) and a run cancelled during or after a click are all
`unknown`. A hand-off with no answer leaves its tab open.

The decision lives in ssoxy, not in the extension (ADR 0029): every extension, old or new, already
answers these as errors, so nothing waits for a store review. The cost: an error inside the `click`
op before it dispatched (the hook, the last aim, a tab already gone) reads `unknown` too, as the
extension answers it with the same code, and so does a failure after a harmless first click, such as
the button that only opens a checkout. The agent then reads a page it needn't have.

Not chosen:

- A new extension code for "dispatched". It waits for a store review, and old extensions would still
  need the rule above.
- Reading the page after a timeout and answering done or not done. The script may still be queued, so
  a page that shows nothing yet doesn't prove the click won't happen. A recipe's `expect` still
  reads the page when the click answered.
- `failed` for a step that ran out of time after a click. An agent that retries it clicks twice when
  the server was only slow.
