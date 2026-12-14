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
gateways call that page. It is a heuristic: `login.html`, `login.jsp` or `/session/new` are not
matched, a known limit.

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
