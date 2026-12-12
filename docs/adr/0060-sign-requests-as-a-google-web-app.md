# ADR 0060: Sign requests as a Google web app

Status: accepted (2026-12-12). Narrows what `connect-a-tool` says about apps that refuse cookie-only
calls, and sits beside the CSRF tokens of `proxy/csrf.rs`. Comes from a research session on Gmail,
Calendar and Tasks.

## Context

An agent that wants the owner's Gmail, Calendar or Tasks has three supported routes, and each needs
an OAuth client in a Google Cloud project: Google's remote MCP servers, `gwscli`, and the community
tools on the public REST APIs. Their hosts (`gmailmcp.googleapis.com`, `gmail.googleapis.com`, ...)
check an OAuth bearer, and a browser holds no cookie for `googleapis.com`, so ssoxy's session cannot
reach them (tested 2026-12-10 and 2026-12-12: `ssoxy request` stops at "the browser has no cookies
for gmailmcp.googleapis.com").

Google's own web apps call other hosts: `clients6.google.com` and `<service>-pa.clients6.google.com`.
There the session cookies alone answer `401 UNAUTHENTICATED`, and the cookies plus a header that
proves the page could read the `SAPISID` cookie are accepted:

```text
Authorization: SAPISIDHASH <unix seconds>_<sha1("<unix seconds> <SAPISID> <origin of the app>")>
```

yt-dlp (`_make_sid_authorization`), YouTube.js and ytmusicapi build the same header for YouTube.
Google sends up to three hashes, one per cookie (`SAPISID`, `__Secure-1PAPISID`,
`__Secure-3PAPISID`), as `SAPISIDHASH`, `SAPISID1PHASH` and `SAPISID3PHASH`, space-joined.

## Evidence (2026-12-12)

Script in a `calendar.google.com` page of the owner's browser, about 12 read-only requests, only
statuses and shapes printed:

| Request | Cookies only | With the header |
|---|---|---|
| `GET clients6.google.com/calendar/v3/users/me/calendarList?maxResults=1&fields=items(id)&key=<the page's key>` | `401`, "API keys are not supported by this API" | `200`, one item: the public Calendar v3 shape |
| `POST tasks-pa.clients6.google.com/$rpc/google.internal.tasks.v1.TasksApiService/Sync`, empty body | `401 CREDENTIALS_MISSING` | `500`, the Tasks service's own "Internal error" for the empty body: authentication passed |
| `GET www.googleapis.com/calendar/v3/...` | | `401` |
| `GET tasks.googleapis.com/tasks/v1/...`, `clients6.google.com/gmail/v1/...` | | `400 INVALID_ARGUMENT` |

The Gmail atom feed (`mail.google.com/mail/feed/atom`) is another matter: a browser navigation gets
it with cookies alone, and a client that sends only the cookies does not (`ssoxy request`: "session
expired", and `403` with browser-like headers). That feed is not covered by this ADR.

## Decision

**A run or request may name the Google web app whose session it borrows**, `--sapisid-origin
https://calendar.google.com` (the site key `sapisid-origin`, ADR 0039's naming). Then the proxy, in
`CookieReplayUpstream::send`, for each request:

- derives `Authorization: SAPISIDHASH ...` from the session's `SAPISID` cookies for the target, and
  sends none when the session holds none of the three: ssoxy says so on stderr once per run
  (the host, never a value), and the request answers `401`, which ssoxy takes for an expired session
  and handles as ever;
- sends the app's origin as `Origin` and `Referer`, which the hash is bound to;
- adds `X-Goog-AuthUser: 0` unless the request carries one (a second signed-in account is `1`).

`request` also leaves out `X-Requested-With: XMLHttpRequest` when it signs, since the web app's own
calls to its API host do not send it (`run` keeps its default, and `--no-xhr-header` drops it). The
rest of the header set, the `User-Agent` and the `Sec-Fetch-*` headers, is not matched to the page's:
that is one reason a live request could still be refused.

The target is the API host the app calls, `https://clients6.google.com`; the origin names the app.
The site must be in `allow` and in the extension as for any other. The command keeps sending its
own `{token}` in `Authorization`, which core removes first, so the header the site sees is ssoxy's.

**The cookie value never leaves the proxy.** The command, the log and the files see only the hash,
which is good for the app's origin and about a day and says nothing about the cookie. This keeps the
rule of AGENTS.md.

**It is data, not a code path for a site.** `sapisid-origin` names no site: any Google web app's
origin goes in it, as `login-cookie` takes any cookie name. The scheme is one vendor's, like the
double-submit and crumb tokens in `proxy/csrf.rs`, and a second vendor's scheme would be a second
value of the same kind, not a branch on a host. `no_site_in_code.rs` has nothing to flag.

**ssoxy gives no key.** The Calendar page's API key is Google's, shipped to every browser that opens
the page, and a hard-coded copy in ssoxy would be a use Google never offered and a file to update
whenever Google rotates it. The recipe says where the user finds it (the `key=` of a request in the
page's network tab) and the tool takes it as an argument.

## Considered

- **Computing the hash in the extension** (it can read the cookie, a page can't set `Origin`): no.
  The extension stays small and every change waits for a store review (ADR 0029), and the binary
  already has the cookie.
- **A catalog entry for Calendar.** Not in this change: catalog kinds are searches (products,
  stays, flights), and a calendar is a list of events with writes. A tool that speaks Calendar v3 and
  takes its base URL, extra headers and key is the way in (see the recipe).
- **Tasks, Gmail, Drive.** Tasks and Drive answer on `$rpc` protobuf-JSON endpoints with message
  layouts nothing documents and no maintained client speaks. Gmail's web app has its own protocol.
  The header works for them, since it is Google-wide, but ssoxy ships no client for them.

## Risks, said plainly

- Google's terms bar "automated means" against a site's instructions and name no cookie rule. Using
  your own session on your own data is a gray area, and not a supported route. Nothing found reports
  an account lock for it; none was provoked.
- DBSC (device-bound cookies, Chrome 146 on Windows, general availability announced 2026-05) would
  make a cookie copied out of the browser worthless within minutes. Under the `extension` method
  ssoxy reads the browser's live cookies, so it keeps working while the browser itself signs in, and
  only a bound `SAPISID` in a copied store would defeat it. Brave's DBSC status is unknown.
- The API key and the host (`clients6.google.com/calendar/v3`) are Google's web app internals:
  they can change without notice. The recipe says "worked on <date>", never more.

## Consequences

- `ssoxy request --sapisid-origin https://calendar.google.com 'https://clients6.google.com/calendar/v3/users/me/calendarList?key=...'`
  should list the owner's calendars with no OAuth client and no Cloud project. It is untested through
  ssoxy: the in-page script proved the header, and the recipe has the live check that proves the
  proxy's request.
- A site entry sets it for `run` and the shims (the key is `sapisid-origin`), like any flag of `run`.
  `mcp`, which bridges a remote MCP server, has no such flag: those servers check an OAuth bearer.
- The `connect-a-tool` page no longer says cookie-only is all ssoxy sends: it says what this one
  exception adds.
