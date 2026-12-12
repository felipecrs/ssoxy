---
title: "Gmail, Calendar and Tasks"
description: "Google's own routes for agents first (connectors, remote MCP servers, gwscli), then what ssoxy adds: Calendar's REST API on your browser's session with a signed header, and what it can't reach. What was tested and what wasn't."
---

Google has supported routes for agents on Gmail, Calendar and Tasks, and every one needs an OAuth
client in a Google Cloud project, or a connector your AI app already has. ssoxy adds one thing: it
can sign a request the way Google's own web apps do, with your browser's session, so a tool can read
**Calendar** with no OAuth client and no Cloud project. It does not reach Gmail's mail, Tasks or
Drive that way. Read [Which route](#which-route) first, and [What was tested](#what-was-tested) for
what is still unchecked.

## Which route

| You want | Use | Needs |
|----------|-----|-------|
| Gmail, Calendar or Tasks in Claude | The connectors your Claude app already offers | Nothing more. ssoxy has no part in them |
| The same in a host with no connectors (Copilot CLI, opencode, ...) | [Google's remote MCP servers](https://developers.google.com/workspace/guides/configure-mcp-servers): `https://gmailmcp.googleapis.com/mcp/v1`, `calendarmcp.googleapis.com`, `tasksmcp.googleapis.com` | A Google Cloud project and an OAuth client, once ("Personal mode" in the console). Google lists Claude and Antigravity as hosts; others work with Streamable HTTP and OAuth |
| A command line | [`gwscli`](https://developers.google.com/workspace/guides/workspace-cli), Google's own | The same OAuth client, or an access token with `--oauth_token` |
| Calendar events, read-only, any iCal reader | Calendar's "secret address in iCal format" | One click in Calendar's settings. It needs no session, so ssoxy has no part in it |
| Calendar, with your browser's session | [`ssoxy request` with `--sapisid-origin`](#calendar-on-your-browsers-session) | Allowing a host in ssoxy and `*.google.com` in the extension, and the web app's key |
| The newest unread Gmail, nothing else | [`ssoxy web fetch`](#the-gmail-unread-feed) | The extension's permission for `mail.google.com` |

Google's routes are the supported ones: prefer them where you can use them. The remote servers and
`gwscli` check an OAuth bearer, and your browser holds no cookie for `googleapis.com`, so ssoxy
cannot lend them your session (checked, see [What was tested](#what-was-tested)).

## Calendar on your browser's session

Google's web apps call their own API hosts, `clients6.google.com` among them, with your session
cookies and a header that proves the page can read the `SAPISID` cookie. That host serves the public
Calendar v3 API too, and it accepted the signed header with the web app's API key on 2026-12-12.
`--sapisid-origin` makes ssoxy send that header
([ADR 0060](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0060-sign-requests-as-a-google-web-app.md)).
The header is a hash of the cookie: the command never sees the cookie.

1. Allow the host in ssoxy: `ssoxy allow add clients6.google.com`. Then open
   `https://clients6.google.com` in the browser, click the ssoxy icon and allow the host **and
   `*.google.com`**: the popup's "Allow \*.google.com instead" or "Also allow \*.google.com". Google
   keeps its login cookies on `google.com`, and the extension reads only the cookies of a domain
   you allowed: with just the host, ssoxy answers "the browser has no cookies for
   clients6.google.com".
   This is wide: the extension can then read every Google cookie of that browser profile, those of
   Gmail, Drive and your account pages included. `ssoxy request`, `run`, `mcp` and `cookies` still
   need each host in `ssoxy allow`, but `ssoxy web` with the extension reads only the extension's
   permission ([ADR 0040](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0040-one-allow-list.md)), so an agent that can run `ssoxy web`
   can load Google pages with your session. Remove `*.google.com` in the popup when you are done.
2. Take the web app's key. On 2026-12-12 Calendar's own requests to `clients6.google.com` carried
   the one below, and it worked for `calendarList` (below). It is Google's key for its own web app:
   it was not tied to the account as far as seen, and Google can change it. If it stops working,
   find the current one: open Calendar, press F12, open the Network tab, filter on `clients6`, and
   copy the `key=` value of any request.

```sh
KEY=AIzaSyA7GKm43l8WNxlLTjsldq9z9n80CL6KW4U
```

3. Call the API, the web app's origin in `--sapisid-origin`:

```sh
ssoxy request --sapisid-origin https://calendar.google.com \
  "https://clients6.google.com/calendar/v3/users/me/calendarList?fields=items(id,summary)&key=$KEY"
```

```sh
ssoxy request --sapisid-origin https://calendar.google.com \
  "https://clients6.google.com/calendar/v3/calendars/primary/events?timeMin=2026-12-14T00:00:00Z&timeMax=2026-12-21T00:00:00Z&singleEvents=true&orderBy=startTime&key=$KEY"
```

The path and the parameters are those of the
[Calendar v3 reference](https://developers.google.com/calendar/api/v3/reference): `events.list`,
`events.insert` and the others take the same arguments, and `-X POST --json '{...}'` writes. Writes
change your calendar: have the agent ask you first. If you have two Google accounts signed in, add
`-H 'X-Goog-AuthUser: 1'` for the second.

A tool that speaks Calendar v3 and lets you set its base URL, an extra header and the key can use the
same setting with `ssoxy run https://clients6.google.com --sapisid-origin https://calendar.google.com
...`. I know of none that does without its own OAuth: the community Calendar MCP servers
([google-calendar-mcp](https://github.com/nspady/google-calendar-mcp) 2.8.1, 2026-10-29, and the
rest) build their Google client from OAuth tokens. So today the way in is a shell command, which an
agent with a shell can run.

Things to know:

- **It is not a supported route.** The host, the key and the header are Google's web app internals,
  and may change without notice. Google's [terms](https://policies.google.com/terms) bar "automated
  means" against a site's instructions and say nothing about cookies; your own session on your own
  data is a gray area. Nothing found reports an account locked for it, and none was tried.
- **Device-bound cookies** (DBSC, Chrome 146 on Windows, [announced 2026-05](https://workspaceupdates.googleblog.com/2026/05/prevent-account-takeovers-with-DBSC-now-generally-available-in-the-Chrome-browser-for-Windows.html))
  make a cookie copied out of the browser useless within minutes. ssoxy's `extension` method reads
  the live cookies, which should keep working while the browser itself is signed in, and the
  `cookies` method may not. Brave's status is unknown.
- **Tasks and Gmail are out of reach this way.** Tasks' web API (`tasks-pa.clients6.google.com`)
  accepted the signed header but speaks undocumented protobuf, and Gmail's web app has its own
  protocol. Neither has a maintained client.

## The Gmail unread feed

`https://mail.google.com/mail/feed/atom` lists the newest unread messages of the inbox: up to 20,
each with a title, a summary, the sender and a link. No body, no search, no other label. A
[browser load](/web/) gets it:

```sh
ssoxy web fetch https://mail.google.com/mail/feed/atom
```

Google's [docs](https://developers.google.com/workspace/gmail/gmail_inbox_feed) list the feed with
OAuth and say it is for Workspace; it answered a consumer account on 2026-12-12. `ssoxy request` and
`ssoxy run` do not get it: a client that sends only the cookies reads as an expired session (and
`403` with browser-like headers), so use `ssoxy web fetch`.

## What was tested

2026-12-12, Windows 11, Brave (the browser reports itself as "Google Chrome"), ssoxy built from this
branch (`0.0.0-development`), a consumer account. Statuses and shapes only; no message, event or task
text was read.

- **Calendar, in the page, by script.** The call above on `clients6.google.com/calendar/v3`
  answered `401 UNAUTHENTICATED` with cookies only and `200`, one calendar, with the signed header
  and the page's key. It is the call `--sapisid-origin` sends; this run was in a Calendar tab, not
  through ssoxy.
- **Calendar through ssoxy: worked once.** 2026-12-12, Windows 11, Chrome, ssoxy 0.12.1, signed in to a
  Google account: `ssoxy request --sapisid-origin https://calendar.google.com` on `calendarList`
  with the key above answered `200` and four calendars (counted, no name read; the in-page run above
  was another browser and possibly another account, and listed one). It needed `*.google.com`
  allowed in the extension: with only `clients6.google.com`, the extension saw three cookies and
  `ssoxy request` said the browser had no cookies for the host. The header derivation is also covered by tests
  against known hashes, and the proxy's request, origin and header against a fake site.
  Not tried: events, writes, a second account, another browser, Tasks, a changed key.
- **The remote MCP servers.** Without credentials, `initialize` and `tools/list` answer `200` and a
  tool call answers `401` with an OAuth challenge. Through ssoxy, with both permissions given,
  `ssoxy request` stopped at "the browser has no cookies for gmailmcp.googleapis.com", and the same
  for the Calendar and Tasks servers.
- **The unread feed.** `ssoxy web fetch` returned 20 entries. `ssoxy request` was refused, as above.
- **Not run:** `gwscli`, any community server, Google's Gmail and Tasks APIs with a token.

### Live check for Calendar

After step 1 and 2 above, this prints the number of your calendars and nothing else:

```sh
ssoxy request --sapisid-origin https://calendar.google.com \
  "https://clients6.google.com/calendar/v3/users/me/calendarList?fields=items(id)&key=$KEY" \
  | jq '.items | length'
```

A `401` says the signed request didn't pass (Google may check more than the header from outside a
page), a `403` says Google turned the client away, and a number says it works. If you get a `401` or
a `403`, please report it on the [issue tracker](https://github.com/felipecrs/ssoxy/issues).

ssoxy's request is not the page's. The in-page script sent no `X-Requested-With`: `request` leaves it
out when it signs, and `run` sends it unless you add `--no-xhr-header`. ssoxy's `User-Agent` and
`Sec-Fetch-*` headers are its own, not matched to the page's, and the one real call above passed
with them; if Google refuses yours, they are a place to look.
If ssoxy warns "no SAPISID cookie", the browser's session for `clients6.google.com` holds none of
the three cookies that sign a request: sign in to Google in that browser, or look at
[Supported browsers](/reference/browsers/).
