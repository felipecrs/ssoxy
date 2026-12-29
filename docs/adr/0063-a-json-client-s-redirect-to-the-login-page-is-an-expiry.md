# ADR 0063: A redirect to the site's own login page answers a JSON client as an expired session

Status: accepted (2026-12-14). Reproduced with a local fake site; the reporter's Grafana behind an
SSO perimeter is not measured, and the issue stays open for that check. Builds on [ADR 0013](0013-proxy-authorization.md) (what a 401 means)
and [ADR 0049](0049-let-the-site-renew-first.md) (what happens once a response is judged expired).

## Context

[Issue 309](https://github.com/felipecrs/ssoxy/issues/309): mcp-grafana (Go, `Accept:
application/json`) got a login page as HTML, failed with `invalid character '<'`, and ssoxy said
nothing. Grafana's own session had gone stale while the SSO perimeter in front of it still let
requests through. `judge` called every redirect to the same host `Fine`, so the client followed the
`302 /login` by itself.

Measured in the proxy's tests, with a fake site that answers every path but `/login` with a `302`
to it and `/login` with an HTML `200`:

| Client | Before | After |
| --- | --- | --- |
| JSON, follows the redirect (Go and reqwest copy `Accept` to the follow-up) | `401 session_expired` from the follow-up | the same, from the first request |
| JSON, does not follow | `302` passes, ssoxy silent | `401 session_expired`, session re-read, login page guided |
| `text/html` or `*/*` | `302` passes | `302` passes |

So when the follow-up reaches ssoxy with the client's `Accept`, the rule "an HTML page served with
`2xx` to a client that asked for JSON" already catches it. This change fixes one shape that fits
the report: a same-host redirect to a login page, for a JSON client, which the client then follows
out of ssoxy's sight (for example when `rewrite_location`, which compares the whole origin while
`judge` compares host and port, leaves `http://host/login` for an `https://host` target alone).
The reporter's exact answer was not reproduced. The HTML in the issue may also come from the SSO
perimeter or the sub path setup, since Grafana may answer an unauthenticated `/api/*` with a `401`
itself and redirect only page paths. It needs the owner's live check.

## Decision

A `3xx` whose `Location` is on the same host and names a login page is `Expired` when the client
asked for JSON. A login page is a path with a segment `login`, `signin`, `sign-in`, `sign_in`,
`log-in` or `logon`, or ending in `oauth2/start`: whole segments, compared in lower case, so
`/loginfo` and `/docs?next=/login` don't match. No site is named; the words are what apps and
gateways call that page. It is a heuristic: `/session/new` is not matched, a known limit
(`login.html` and `login.jsp` were not either, until the second amendment below).

- **Only for a JSON client.** A browser's page load and a scraper that takes `*/*` are sent to
  `/login` by the site, and following it is their job: those answers pass as before. This also
  keeps the tunnel as it was: there, a redirect counts only when it goes to the `--login-url` host,
  and the follow-up through the tunnel is judged by the 2xx rule.
- **Not from a login page.** A request whose own path is a login page (`/login` sent on to
  `/login/`) is not an expiry.
- **The rest is ADR 0049's flow**, unchanged: re-read the session, retry once, then the login page,
  the dialog, the line on stderr and `401 session_expired` within the usual time.

## Alternatives

- **`Suspect` instead of `Expired`.** It never opens the login page, which is the guidance the
  report asked for. Rejected: a JSON client redirected to the login page has no session, and the
  answer is never an API's own.
- **Judge every same-host redirect to a login path, whoever asks.** A page load that the site
  sends to `/login` would open the login page for a page the user is looking at. Rejected for lack
  of a bug to fix.
- **Note on stderr when a 2xx HTML page passes to a non-browser client.** A client that sends
  `*/*` (curl, Node's `fetch`) fetches HTML on purpose, so each page would be a line, and the
  stale session of a client that sends no JSON stays unnoticed either way. Not done.
- **Reuse `tunnel::to_login`.** It matches the login host of `--login-url`, another host, and never
  a path, so it can't say anything about a same-host redirect.

## Not measured

A real Grafana behind an SSO perimeter, and what the reporter's client got.
The owner's setup tells.

## Amendment: an MCP server that asks for no type (2026-12-27)

The server of [issue 309](https://github.com/felipecrs/ssoxy/issues/309) is mcp-grafana, and some of
its calls name no type. Read at v2.7.0: the
[Loki client](https://github.com/grafana/mcp-grafana/blob/v2.7.0/tools/loki.go) sets no `Accept`,
follows redirects and parses the body as JSON, which gives the reported
`invalid character '<'`. Its Prometheus client is
[client_golang](https://github.com/prometheus/client_golang/blob/v1.25.0/api/prometheus/v1/api.go),
which sets none either. So the rule above missed them, and they got the login page with one line on
stderr ([ADR 0075](0075-a-login-page-is-noted-and-a-write-is-not-sent-again-on-a-guess.md)).

**Decision.** With `run --mcp`, a request that names no type (no `Accept`, or `*/*`) counts as a
JSON client's for the redirect rule. `--mcp` says the command is an MCP server, which reads the
answer and never shows a person the site's login page. A browser the server drives is not affected:
`{url}` refuses a request with `Sec-Fetch-Site`, and the tunnel keeps its own rule. The 2xx HTML
rule is unchanged, since such a server may fetch a page on purpose.

Cost: a server that fetches a page whose redirect to the login page means "not allowed" rather than
"signed out" now opens the login page, as a JSON client already does.

Not covered: a server run without `--mcp`, the tunnel, and a login page served in place with `2xx`
on a path that is no login page. No live Grafana was measured.

## Amendment: a sign-in form served in place, and login pages named as pages (2026-12-28)

Two shapes of [issue 309](https://github.com/felipecrs/ssoxy/issues/309) were left.

**A sign-in page in the place of the answer.** Some apps don't redirect. A Java servlet's
[form login](https://jakarta.ee/specifications/servlet/6.0/jakarta-servlet-spec-6.0.html#form-based-authentication)
sends the sign-in form as the answer, `200 text/html` at the path that was asked for.
A JSON client is covered by the 2xx rule; an MCP server that names no type got the page, and not even
the note of ADR 0075, since the path is no login page's. Measured in the proxy's tests with a local
site.

**Decision.** With `run --mcp`, for a request that names no type and is not a browser's, a `2xx`
answer is an expired session (a write: unsure, ADR 0075) when all of these hold:

- the path has an `api`, `apis`, `rest` or `graphql` segment,
- it is `text/html` with no `Content-Disposition`,
- what comes of it within 2 seconds, up to 256 KiB, plain or gzipped, holds an `<input>` of
  `type=password` or `name=SAMLRequest`
  ([SAML's POST binding](https://docs.oasis-open.org/security/saml/v2.0/saml-bindings-2.0-os.pdf),
  which posts itself to the identity provider) outside comments, scripts, styles and templates.

A wrong verdict opens a login tab, so each condition is there to rule out an answer that is data:

| Answer the rule must not take | Ruled out by |
| --- | --- |
| A page with a password field that is no API's: account settings, a forum's header | the path |
| A single-page app's `index.html` served for an unknown API path, with dialogs in scripts | no field in the markup |
| API documentation drawn by scripts (Swagger UI) | no field in the markup |
| An HTML file downloaded through an API | `Content-Disposition` |

What it can still misread: a page under an API path that shows a password field to a signed-in
client, such as a settings form rendered there, the sign-in page of a data source that the site
passes through its own API (Grafana's data source proxy), or a stored HTML form served raw with no
`Content-Disposition`. A JSON client's request already takes all of these for an expiry.

The body is read ahead only when the path and headers match, and goes to the command unchanged.
The command waits for those 2 seconds at most: a page that trickles in or stays open is judged by
what came.

**Naming no type** is no `Accept`, or `*/*` alone, for this rule and the redirect rule above. The
redirect rule also took a list that holds `*/*`, such as `text/html, */*`, which names types.

**Login pages named as pages.** ASP.NET redirects to `login.aspx`, Jira to `login.jsp`, Confluence
to `login.action`. A segment of the login words with a page's extension (`action`, `aspx`, `do`,
`htm`, `html`, `jsp`, `jspa`, `php`) is a login page too; `login.js` and `login.png` are not.

Not for a write. A `POST` answered `302` to another host's `login.do`, or to `/login.jsp` after a
password change, may have been handled, and `Expired` sends it again. So a write keeps the words
without extensions: the other host's page is unsure (ADR 0075), and the site's own passes through.
`mcp` and `serve` count no request as a write here (a JSON-RPC call is not one a site handles and
sends on to pay), so theirs take the extensions too.

**Not chosen.**

- **Any `2xx` HTML page at an API path.** Apps serve `index.html` with `200` for unknown API paths,
  and a server that calls an endpoint its app doesn't have would open the login page.
- **A password field at any path.** Signed-in pages hold one too.
- **`Suspect`, which never opens the login page.** The guidance is what the issue asks for, and
  these conditions leave little to doubt.
- **A new key in a site's definition for what its sign-in looks like.** Every user with a stale
  session would have to know to set it first. Add it when a sign-in page shows that this rule misses.

Still not covered: a server run without `--mcp`, a sign-in page drawn by scripts or asking for a
user name alone, one at a path that names no API, `br`, `deflate` and `zstd` answers, and a redirect
to a page no login word names (`/session/new`, `/sso/start`). No live app was measured.
