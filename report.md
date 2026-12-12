# Google Workspace (Gmail, Calendar, Tasks) through ssoxy: research report

Dated 2026-12-10. Written by a research session; every web fact is from a Sonnet subagent that
read the primary page, and is marked "unverified" where it did not. Nothing third-party was
installed or run. No private data appears here (phase 3 rules).

## Phase 1: landscape

Google now ships its own routes, so the question changed: the supported route has no
"scrape a token" gap left for ssoxy to fill, apart from the Cloud project and OAuth client.

| Project | Version, date | Auth | License | Covers | Via ssoxy? |
|---|---|---|---|---|---|
| Google remote MCP servers (`gmailmcp.googleapis.com/mcp/v1`, `calendarmcp.googleapis.com/mcp/v1`, `tasksmcp.googleapis.com/mcp/v1`, Drive, Docs, Sheets, Slides, Chat, People) | listed GA, [configure-mcp-servers](https://developers.google.com/workspace/guides/configure-mcp-servers), seen 2026-12-10 | OAuth 2.0 and a Cloud project; a "quick setup for personal use" flow exists | Google service | Gmail, Calendar, Tasks, Drive | No: a remote server wants an OAuth bearer, not cookies |
| Google `gwscli` (official) | [workspace-cli](https://developers.google.com/workspace/guides/workspace-cli), release not shown | own OAuth desktop client in your Cloud project (`gwscli auth setup/login`), `--oauth_token`, or domain-wide-delegation service account | not shown | Gmail, Calendar, Tasks, with agent skills and JSON output | Only with a bearer token it is given |
| `googleworkspace/cli` (`gws`) | v0.22.5, 2026-03-31, Apache-2.0, Rust, ~32.7k stars | own OAuth client (`gws auth setup`, needs gcloud), `GOOGLE_WORKSPACE_CLI_TOKEN`, service account | Apache-2.0 | all Workspace APIs | Same. Community, "not an officially supported Google product"; README points at `gwscli` |
| `taylorwilsdon/google_workspace_mcp` (`workspace-mcp`) | v2.10.0, 2026-12-08, MIT, Python, ~3.7k | OAuth 2.0/2.1, own Cloud project | MIT | Gmail, Calendar, Tasks, Drive, Docs, Sheets, Slides, Chat, Forms | OAuth only |
| `steipete/gogcli` (`gog`) | v0.49.0, 2026-12-09, MIT, Go, ~8.6k | OAuth desktop client | MIT | Gmail, Calendar, Drive, Tasks, Docs, Sheets, Contacts, Keep, Chat; `gog mcp` | OAuth only |
| `nspady/google-calendar-mcp` | v2.8.1, 2026-10-29, MIT, TS, ~1.2k | OAuth | MIT | Calendar | OAuth only |
| `zcaceres/gtasks-mcp` | ?, pushed 2026-12-04, ~180 | OAuth | ? | Tasks | OAuth only |
| `GongRzhe/Gmail-MCP-Server` | no releases, **archived** 2025-08 | OAuth | MIT | Gmail | skip |
| `insanum/gcalcli` | v4.5.1, 2024-10-04, MIT, Python, ~3.8k | OAuth | MIT | Calendar | OAuth only |
| `mbrt/gmailctl` | v0.13.0, 2026-09-28, MIT, Go | OAuth | MIT | Gmail filters | not an agent tool |
| `pimalaya/himalaya` | v3.0.0, 2026-11-26, Apache-2.0, Rust, ~7.8k | IMAP/SMTP, app password or OAuth | Apache-2.0 | mail only | IMAP is not HTTP: ssoxy can't carry it |

Facts that bear on the rest:

- Every maintained Google tool uses OAuth: an OAuth client in a Cloud project, or a bearer token you
  pass. None uses a browser session. A search for SAPISID/cookie-based Gmail tools found nothing
  above 2 stars (searched once; not proof that none exists).
- OAuth app in "Testing" status, External: refresh tokens expire in 7 days, unless the app asks only
  for `openid`, `email`, `profile`
  ([oauth2 doc](https://developers.google.com/identity/protocols/oauth2#expiration)). `gmail.readonly`
  and `gmail.modify` are restricted scopes, `gmail.send` is sensitive
  ([scopes](https://developers.google.com/workspace/gmail/api/auth/scopes)). Tokens also die after 6
  months unused, and after a password change when Gmail scopes are held. Not checked: Calendar and
  Tasks scope classes. Forum reports from 2026 say "Publish app" is disabled for personal-use apps
  (unresolved thread, link in the research notes below).
- Not run: `gwscli` release notes, license and MCP mode; checked by a later subagent (see phase 1b).

## Phase 2 (first part): what a browser session can do

Sources: yt-dlp `_base.py` (`_make_sid_authorization`), YouTube.js `Utils.ts` (`generateSidAuth`),
ytmusicapi `helpers.py` (`get_authorization`), a Photos gist. None was run.

- Scheme: `Authorization: SAPISIDHASH <ts>_<sha1hex>`, where the hash is SHA-1 of
  `"<unix-seconds> <cookie value> <origin>"`. yt-dlp sends up to three space-joined hashes
  (`SAPISIDHASH` from `SAPISID` or `__Secure-3PAPISID`, `SAPISID1PHASH` from `__Secure-1PAPISID`,
  `SAPISID3PHASH` from `__Secure-3PAPISID`), plus `X-Origin` and `Origin` equal to the hashed origin
  and `X-Goog-AuthUser` for the account index. Delegated/brand sessions add a prefix: unconfirmed.
- Fragile: a July 2026 comment says `SAPISID` was absent from `document.cookie` while the header still
  worked, which is why yt-dlp falls back to `__Secure-3PAPISID`.
- Cookie-only calls: no source found that confirms any Gmail/Calendar/Tasks internal endpoint works
  with cookies alone. Calendar's secret iCal URL carries its own secret. Google's docs still list the
  Gmail atom feed (`mail.google.com/mail/feed/atom`) with OAuth, say Workspace-only, and are silent
  on cookies or basic auth. Live probes in phase 3 decide these.

## Phase 1b: Google's own routes in detail

From [workspace-cli](https://developers.google.com/workspace/guides/workspace-cli) and
[configure-mcp-servers](https://developers.google.com/workspace/guides/configure-mcp-servers), read
2026-12-10 through a page summarizer, not verbatim.

- `gwscli` installs from a script or a prebuilt binary (Linux, macOS, Windows, x86_64 and ARM64). Two
  auth routes: your own Desktop OAuth client in a Cloud project (`gwscli auth setup`, `auth login`,
  browser redirect to `127.0.0.1`), or `--oauth_token` with an access token you already hold (no
  refresh). No auth environment variable, no proxy setting, no MCP mode documented. License, GA/preview
  label and release notes not shown on the page.
- The remote MCP servers (`<service>mcp.googleapis.com/mcp/v1`; Gmail, Calendar, Tasks, Drive, Docs,
  Sheets, Slides, Chat, People GA) accept OAuth, and a raw Bearer token works (`gcloud auth
  print-access-token`, valid 1 hour). A "Personal mode" quick setup in the Cloud console: pick or
  create a personal-mode project, name the client, add the host's redirect URI, accept the API Services
  User Data Policy, and the console enables the APIs. The page says personal mode needs no app
  verification or consent screen; whether this also lifts the 7-day refresh-token limit of Testing
  apps is not stated (unverified). Documented hosts: Antigravity, Claude (paid plans); others work
  with Streamable HTTP plus OAuth; Gemini CLI, Copilot, opencode: not stated. Online access is the
  default for web clients, so ask for offline access to avoid hourly sign-ins.
- Neither page mentions `HTTPS_PROXY`.

## Phase 2 (continued): terms, session lifetime, DBSC (from research, not tested)

- [Google Terms of Service](https://policies.google.com/terms) (effective 2026-07-30), "Don't abuse
  our services": bars "automated means to access content" against machine-readable instructions;
  suspension can follow "scraping content that doesn't belong to you". Own mail is the user's content,
  so the clause bites on the automation, not the ownership. [APIs Terms](https://developers.google.com/terms)
  2(c): use an API "by the means described in the documentation". Gmail/Workspace program policies not
  read (unverified).
- DBSC: [Google blog 2026-04-09](https://blog.google/security/protecting-cookies-with-device-bound-session-credentials/):
  public on Windows in Chrome 146, macOS "upcoming"; [Workspace Updates 2026-05-28](https://workspaceupdates.googleblog.com/2026/05/prevent-account-takeovers-with-DBSC-now-generally-available-in-the-Chrome-browser-for-Windows.html):
  GA for Chrome on Windows, personal and Workspace accounts, rollout up to 60 days from 2026-05-25. The
  [Chrome docs](https://developer.chrome.com/docs/web-platform/device-bound-session-credentials) show a
  short-lived (about 10 minutes) session cookie refreshed by the browser, bound to the device's TPM.
  Without a TPM it falls back to normal cookies. Brave support and macOS status: not found. The owner
  uses Brave: probably no DBSC there, but it may arrive.
- Rotation: `__Secure-1PSIDTS` rotates about every 10 minutes in a live browser
  ([notebooklm-py notes](https://github.com/teng-lin/notebooklm-py/blob/main/docs/auth-cookie-lifecycle.md));
  an exported snapshot can be superseded. yt-dlp's wiki warns an account used this way "run[s] the risk
  of being banned". No report of a lockout found. ssoxy re-reads the session from the browser, so
  rotation is its strength (see ADR 0044, rotation reader).

## Phase 3: live probes (metadata only, 2026-12-10, Windows 11, Brave, ssoxy `0.0.0-development` from `~/.cargo/bin`)

Rules kept: `SSOXY_NO_OPEN=1`, `--browser brave --ask never --notify never`, GET only, bodies written
to a scratch file outside the repo and reduced to counts, masked shapes and status codes by a script;
no subject, sender, label, event or task text was printed. Scratch files are deleted at the end.

| Probe | Result |
|---|---|
| `ssoxy request https://mail.google.com/mail/feed/atom` (the cookie-adding proxy path) | Refused: `site_not_allowed`, `mail.google.com` is not in ssoxy's `allow` (only the three Notion hosts are). I did not change it. So every `run`, `mcp` and `request` probe against Google stops here: **not tested** through the proxy |
| `ssoxy web fetch https://mail.google.com/mail/feed/atom` (extension in Brave, a real browser navigation, so the browser's own cookies and headers) | `ok`, via `extension`/`brave`, 0.6 s. 20 `<entry>` elements, one `<fullcount>`, tags `title summary link modified issued id author name email tagline`. Twenty is the feed's cap, so it is "latest unread, up to 20", no bodies. **The atom feed still works in 2026 with cookies alone**, no `Authorization` header, no OAuth |
| `ssoxy web fetch https://mail.google.com/mail/u/0/h/` (Gmail's basic HTML view) | Redirected to `/mail/u/0/`, the JavaScript app: the HTML view is gone. 125,766 characters of page text, session signed in (no redirect to accounts.google.com) |
| `ssoxy web fetch https://calendar.google.com/calendar/u/0/r/agenda` | `ok`, 4,046 characters, signed in. The page is the JavaScript app: readable text, not an API |
| `ssoxy web fetch https://tasks.google.com/tasks/` | `ok`, 105 characters: only the account chrome (the real UI sits in the Calendar and Gmail side panels) |
| `ssoxy web fetch https://tasks.googleapis.com/tasks/v1/users/@me/lists` | `site_not_allowed`: `googleapis.com` is not allowed in the extension. Stopped, not changed |
| `ssoxy web fetch https://calendar.google.com/calendar/ical/primary/public/basic.ics` | `http_status` error, as expected for a calendar that isn't public |

What this does **not** show, and could not with ssoxy's tools: whether Google's internal JSON endpoints
(Calendar's `clients6.google.com`, Gmail's `/sync/`, Tasks' batchexecute) answer cookie-only, or only
with the computed `SAPISIDHASH` header. That needs a script running inside a Google page, and ssoxy
has none (and Claude in Chrome is off limits here). The proxy path (cookies sent without a browser's
other headers) is also untested: it needs `ssoxy allow add mail.google.com`, the owner's step.

## Phase 4: risks and comparison

**Terms and account risk.** Google's ToS bars automated access that ignores a site's machine-readable
instructions and lists "scraping content that doesn't belong to you" as a ground for suspension. The
APIs Terms say to use an API only "by the means described in the documentation". Neither names cookies.
Using your own session against your own mailbox is a gray area, not a clear ban, and it is not a
supported route: Google can change an internal endpoint or tighten the session check without notice.
No source found reports an account locked for reusing a session (yt-dlp's wiki warns of the risk for
YouTube). ssoxy keeps the browser's own cookies in the browser's session and sends them from the same
machine, which is the lowest-risk way to reuse one. Nothing here was tested for lockouts.

**Session lifetime.** Google rotates `__Secure-1PSIDTS` about every ten minutes in a live browser, and an
exported snapshot can be superseded. ssoxy's extension method reads the live browser state, so rotation
doesn't bite it the way it bites a cookies.txt file (that is the cookies method's weakness). DBSC (Chrome
146 on Windows, GA 2026-05, TPM-bound, about ten-minute cookies) would make any cookie copied out of the
browser useless within minutes, whereas a request made by the browser itself (`ssoxy web fetch`, or a
page-context request) still works. Brave's support is not documented anywhere I found. If it arrives,
only the extension route survives. When a session dies, ssoxy's `judge` treats a `401` or a redirect to
another host (accounts.google.com) as expired, re-reads the session once and asks the user to sign in,
which fits Google.

**Comparison with supported routes.**

| Route | Needs | Limits | ssoxy's part |
|---|---|---|---|
| Claude desktop connectors (Gmail, Calendar, Tasks, already on the owner's account) | Nothing more | Only hosts that support the connector (Claude desktop, claude.ai). Copilot CLI and opencode lack them | None. This is the best answer inside Claude |
| Google remote MCP servers, personal mode | A personal-mode Cloud project and an OAuth client, once | OAuth tokens in the host; works in any host that does Streamable HTTP plus OAuth. Documented hosts: Antigravity, Claude. Whether a gmail.com account lifts the 7-day Testing-app limit: unstated | None: it is OAuth between the host and Google, and not an `https://` site ssoxy proxies |
| `gwscli` (official) / `gws` / `gog` / `workspace-mcp` | An OAuth client in your own Cloud project (or an access token) | 7-day refresh tokens for Testing apps outside personal mode; restricted Gmail scopes | None, unless fed a short-lived token that ssoxy cannot mint |
| IMAP with an app password (`himalaya`) | An app password (needs 2-step verification) | Mail only; no Calendar or Tasks | None: IMAP is not HTTP |
| Calendar's secret iCal URL | One click (owner) | Read-only; no auth at all, so `curl` or any iCal tool does it | None |
| Gmail atom feed over cookies | Extension permission for `mail.google.com` | Unread only, newest 20, metadata and snippet, no bodies, no Calendar or Tasks | `ssoxy web fetch` (tested). The proxy route is untested |
| Internal APIs (Calendar, Gmail, Tasks) with `SAPISIDHASH` | A computed header per request | Unsupported, undocumented, breaks silently, may violate the ToS; nothing found that does it for Gmail or Tasks with a maintained tool | Would need a new auth scheme in the proxy |

Where ssoxy adds value: avoiding a Cloud project and OAuth client for a **read of unread Gmail** and
for a **Calendar through its secret URL** (which doesn't need ssoxy). Where it does not: everything
that needs write access, search, bodies, Tasks or Contacts, and every host that already has the Claude
connectors. A tool that speaks the official REST API cannot simply be pointed at cookies: Google's docs
require an OAuth bearer for `gmail.googleapis.com`, `www.googleapis.com/calendar/v3` and
`tasks.googleapis.com` (I could not probe them: `googleapis.com` is not allowed in the extension).

## Phase 2 (end): internal endpoints with `SAPISIDHASH`

A last search for projects that read Google through the web app's own endpoints:

- **Calendar**: several do it, with `clients6.google.com/calendar/v3/...`, the web app's first-party
  API key (hard-coded or scraped from the Calendar page) and `SAPISIDHASH` with `Origin:
  https://calendar.google.com`: [GHunt](https://github.com/mxrch/GHunt) (last commit 2026-04, key in
  `ghunt/knowledge/keys.py`), [LumaBrowser](https://github.com/amurgola/LumaBrowser) (2026-12),
  [felipefdl/working](https://github.com/felipefdl/working) (2026). The same pattern covers
  `people-pa` (GHunt, purple-googlechat) and Drive (gdrivac). None reports an account warning; none is
  a maintained general MCP or CLI. Not run by me.
- **Gmail**: nothing uses `SAPISIDHASH`. The one cookie-based reader found (BasedHardware/omi) scrapes
  the `mail/u/0/` HTML and falls back to `mail/feed/atom`. gmail.js reads the page's DOM.
- **Tasks**: nothing found.
- The public `www.googleapis.com/calendar/v3` with `SAPISIDHASH` and your own key: no evidence it
  works; GHunt issue 453 reports `INVALID_ARGUMENT` (one user's report). So a stock Calendar MCP cannot
  be pointed at the browser session, even with a signed header: the key and the origin are the web
  app's own.

### Could ssoxy's proxy serve it?

- Cookie-only: the Gmail atom feed works in a browser navigation (phase 3). Through ssoxy's
  cookie-adding proxy it is untested (needs `ssoxy allow add mail.google.com`). Nothing else Google
  serves is known to work cookie-only.
- Signed header: the proxy would compute `Authorization: SAPISIDHASH <ts>_<sha1("<ts> <SAPISID> <origin>")>`
  (plus `X-Origin`, `X-Goog-AuthUser`) from the jar. That is a new "derived header" in the proxy,
  next to `csrf.rs` (which already reads a token from a site-specific issuer, so there is precedent
  for site-shaped logic in the proxy). It keeps the rule that cookie values never reach the child, the
  log or a file, since the child sees only a header it can't reverse. It could be catalog data
  (`auth: {scheme: "google-sapisid", cookies: [...]}`) but the scheme is one vendor's: AGENTS.md says
  core stays generic and prefers removing to adding. It would also need the child to speak the first-party
  protocol, and no maintained tool does. So it builds a lock with no key to put in it. Not recommended.

## Phase 5: verdict

Ranked, with what each needs.

1. **Do nothing in ssoxy for Gmail, Calendar, Tasks; point the owner at Google's own routes.**
   Inside Claude the desktop connectors already cover all three. For hosts without them (Copilot CLI,
   opencode), Google's GA remote MCP servers (`gmailmcp`, `calendarmcp`, `tasksmcp.googleapis.com/mcp/v1`)
   with a one-time personal-mode Cloud project and OAuth client give search, drafts, events and tasks,
   and are supported. Cost to the owner: about ten minutes in the Cloud console, once. Open
   question: whether refresh tokens in personal mode last past 7 days (the page says personal mode needs
   no verification or consent screen; it does not say what it does to the Testing-app expiry).
   The owner asked for no Cloud project; this is the honest answer: for read/write on all three,
   there is no supported way without one.
2. **A docs recipe, "Google Workspace", in the style of the Notion page** (effort: half a day). A
   route table (connectors, remote MCP, `gwscli`, calendar secret iCal URL, IMAP) plus the one
   thing ssoxy does: `ssoxy web fetch https://mail.google.com/mail/feed/atom`, tested above, 20 newest
   unread, metadata only. Risk: low; Google's own page says the feed is Workspace-only with OAuth, and
   it worked on a consumer account today, so say "worked on 2026-12-10, can change". Needs from the
   owner: `ssoxy allow add mail.google.com` and one run, to be able to say the proxy path works too.
   Not built: it is small, and the value is mostly the route table.
3. **A "derived header" auth scheme and a Calendar tool on `clients6.google.com`** (effort: days in
   Rust plus a new tool, and a first-party API key that Google can rotate). Risk: high (ToS gray area,
   DBSC, key rotation, no Gmail or Tasks). Not recommended.
4. **Gmail and Tasks internals** (batchexecute, `/sync/`): no evidence anyone does it, so research
   first, not build. Not recommended.

**Recommendation: option 1 now; option 2 only if the owner wants the doc, after the one allow-list
test.** No prototype was built: the evidence supports only a narrow unread-mail reader, and Google's
own supported routes and the owner's connectors cover the need better. Where ssoxy does not help:
Calendar, Tasks, Gmail search or bodies, and any write.

## Open questions for the owner (nothing waits on them)

1. Does ssoxy's proxy path work for the atom feed? Needs `ssoxy allow add mail.google.com` (owner's
   decision), then `ssoxy request https://mail.google.com/mail/feed/atom -i`.
2. Is the owner's Brave on DBSC? It would end the cookies route for Google but not the extension route.
3. Personal-mode Google Cloud project: do refresh tokens last past 7 days for a gmail.com account?
4. Does the owner want recipe 2, or is Claude's connectors enough?

## What was not done

No third-party package was installed or run. `gwscli` license, GA label and release notes: not shown on
the page. Brave's DBSC status, Gmail/Workspace program policies, and every claim marked "unverified"
above were not checked. The scratch files of phase 3 held private mail metadata and were deleted.

## Follow-up (2026-12-10, owner's question): can Google's official CLI or remote MCP use the browser session?

The owner asked to try the browser session against `gwscli` and the remote MCP servers, and ran
`ssoxy allow add` for `gmailmcp`, `calendarmcp`, `tasksmcp.googleapis.com` and `mail.google.com`.

- **Unauthenticated, plain `curl`, no private data.** `initialize` and `tools/list` answer `200` to
  anyone (the tool list is public). A `tools/call` (`list_labels`) answers `401` with
  `WWW-Authenticate: Bearer resource_metadata=".../.well-known/oauth-protected-resource/..."` and the
  text "Expected OAuth 2 access token, login cookie or other valid authentication credential". The
  last phrase is Google's stock message for all its APIs; the `WWW-Authenticate` challenge names OAuth
  only. `gmail.googleapis.com/gmail/v1/users/me/profile` answers `401` with `Bearer realm=
  "https://accounts.google.com/"`.
- **Through ssoxy, the three MCP hosts: not reached.** `ssoxy allow` now has them, but the extension
  refuses: "not allowed to read cookies for gmailmcp.googleapis.com" (ssoxy's `allow` and the
  extension's per-site permission must both hold, ADR 0040). The popup click is the owner's, and I
  did not ask for it, because the answer is already likely: a browser does not hold `google.com`
  cookies for `googleapis.com` hosts, so the jar would be empty, and the server's challenge is
  OAuth. `gwscli --oauth_token` takes only an access token, so it cannot take cookies either.
  **Verdict: cookies cannot authenticate the official CLI or remote MCP servers.** A `SAPISIDHASH`
  header is not accepted there either as far as found (GHunt issue 453 reports `INVALID_ARGUMENT` for
  the public API with the official key); not tested, ssoxy cannot send one.
- **Gmail atom feed through the proxy: does not work.** With both permissions in place,
  `ssoxy request https://mail.google.com/mail/feed/atom` ended in ssoxy's "session expired" verdict
  (exit 1; the log records no status). The same request with browser-like `User-Agent`, `Accept` and
  `Sec-Fetch-*` headers got `403`. The identical URL loaded through `ssoxy web fetch` (the browser
  itself) returns the feed. So the feed is **cookie-only for a browser, not for a client that only
  sends the cookies**: this corrects phase 3's hope and the "ssoxy adds value" paragraph in phase 4:
  ssoxy's value for Gmail here is only `ssoxy web fetch`, which loads a page in the browser. I did not
  try more variants, to avoid hammering the account's endpoint.
- Cleanup for the owner, if wanted: `ssoxy allow remove gmailmcp.googleapis.com
  calendarmcp.googleapis.com tasksmcp.googleapis.com mail.google.com`.

### Follow-up result (2026-12-12), after the owner allowed the hosts in Brave's extension

- `gmailmcp`, `calendarmcp` and `tasksmcp.googleapis.com`: `ssoxy request` now gets past both gates and
  stops with "the browser has no cookies for <host>". Brave holds no cookies for those hosts, as
  predicted: the session cookies belong to `google.com`, not `googleapis.com`. So the browser session
  has nothing to send them, and they ask for an OAuth bearer anyway. **Closed: not usable.**
- Gmail atom feed through the proxy, retried: "session expired" again, the same as on 2026-12-10.
  Only the browser's own navigation (`ssoxy web fetch`) gets the feed.
- Not tried, on purpose: a computed `SAPISIDHASH` (ssoxy can't send one) and more header variants.

## SAPISIDHASH test, in the page (2026-12-12, owner's go-ahead, Claude in Chrome)

The owner approved running script inside a Google page, which ssoxy can't do. Browser: the owner's
(the extension reports "Google Chrome" brands and no `navigator.brave`; the owner says it is Brave).
A new tab on `calendar.google.com`, closed afterwards. About 12 read-only requests; only statuses and
shapes were printed. No key, cookie, hash or private text is in this report. The web app's API key
was read from a `key=` parameter in the page's own requests and used in memory.

What the page itself calls: `calendar-pa.clients6.google.com/$rpc/...` and
`tasks-pa.clients6.google.com/$rpc/google.internal.tasks.v1.TasksApiService/Sync` (protobuf-JSON,
`$rpc`), plus `calendar.google.com/calendar/u/0/sync.sync` and `sync.prefetcheventrange`. It made no
`calendar/v3` call on load.

Header sent: `Authorization: SAPISIDHASH <ts>_<sha1("<ts> <SAPISID> https://calendar.google.com")>`
plus the two `SAPISID1PHASH`/`SAPISID3PHASH` forms from `__Secure-1PAPISID`/`__Secure-3PAPISID`,
space-joined, `X-Goog-AuthUser: 0`, cookies included, `?key=<the page's key>`, from a page whose
Origin is `https://calendar.google.com`.

| Request (all GET unless noted) | Cookies only | With the signed header |
|---|---|---|
| `clients6.google.com/calendar/v3/users/me/calendarList?maxResults=1&fields=items(id)` | `401 UNAUTHENTICATED` ("API keys are not supported...") | **`200`, `items` has 1 entry**: the real Calendar v3 API |
| `tasks-pa.clients6.google.com/$rpc/.../TasksApiService/Sync` (POST, empty body) | `401`, `CREDENTIALS_MISSING` | `500` "Internal error" from the Tasks service itself: auth passed, my body was invalid |
| `www.googleapis.com/calendar/v3/users/me/calendarList` | not run | `401`: the public host does not take it, as GHunt's issue 453 suggested |
| `tasks.googleapis.com` and `tasks.clients6.google.com/tasks/v1/users/@me/lists` | not run | `400 INVALID_ARGUMENT` (not valid for that key or host) |
| `clients6.google.com/gmail/v1/users/me/profile` | not run | `400 INVALID_ARGUMENT` |

So, as of today:

- **SAPISIDHASH is accepted** for Calendar (public v3 schema on `clients6.google.com`) and for the
  Tasks internal API. Cookie-only is refused on both. This closes "does a cookie-only call work":
  no, except the atom feed in a browser navigation.
- **Calendar has a stock-shaped API reachable with the browser session.** A tool that speaks
  Calendar v3 and lets you set its root URL, an extra `Authorization` header and a `key` could in
  principle use it. Tasks has no such surface (only `$rpc` protobuf); Gmail neither (the web app uses
  its own protocol; the key of the Calendar page is not valid for Gmail).
- **Not tested, and the real risk for ssoxy:** the same request from outside the page, through the
  proxy. The atom feed already failed through the proxy while the browser got it, so Google may check
  more than cookies and the header (TLS, `Origin`, `Sec-Fetch-*`, more cookies). Only a prototype of
  a derived-header scheme in the proxy answers it. Effort and risk as listed under option 3 above,
  now with evidence that the header itself is accepted.
- **Fragile by construction:** the key comes from the page, Google can rotate it, and the use may
  breach Google's terms (see phase 4).

## Built (2026-12-12): `--sapisid-origin`

The owner asked to build it. What is on this branch, no PR opened (`pr-body.md` is ready):

- `crates/core/src/sapisid.rs`: derives `Authorization: SAPISIDHASH ...` (one hash per `SAPISID`,
  `__Secure-1PAPISID`, `__Secure-3PAPISID`) from the jar; unit tests against SHA-1 values from Python.
- `--sapisid-origin <ORIGIN>` on `run` and `request`, and the `sapisid-origin` site key
  (`schema/config.schema.json` regenerated). `CookieReplayUpstream::send` sets the header, `Origin`,
  `Referer` and `X-Goog-AuthUser: 0` (unless given); a test against the fake site checks that the cookie
  never reaches the request.
- ADR 0060, the recipe `recipes/apis/google-workspace.md` (copied to the skill), a line in
  `connect-a-tool`, the regenerated CLI reference.
- Checks run: `cargo test -p ssoxy-core -p ssoxy -p ssoxy-webtools` green, `cargo clippy -D warnings`
  and `cargo fmt` clean, `pnpm build` in `site/` green with every internal link valid. Not run:
  the whole `mise run check`, the extension and browser tests.

**Open, needs the owner:** a real request through ssoxy. `ssoxy allow add clients6.google.com`, allow
it in the extension, find the web app's `key=` in Calendar's network tab, then the recipe's live check.
If Google answers `401` or `403` there, the signed header alone is not enough outside a page (the atom
feed already behaved that way) and the ADR should say so.

Windows build note for whoever repeats this: `btls-sys` needs `ASM_NASM` pointing at the real
`nasm.exe` (mise's shim fails), as `CONTRIBUTING.md` says, and a first build took about 40 minutes.
