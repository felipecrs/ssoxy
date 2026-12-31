# ADR 0094: A page that needs no session loads without asking

Status: accepted (2026-12-27). Extends [ADR 0066](0066-anonymous-first-under-the-extension.md),
which it follows on what stays true: the first try carries no session, and a check is never routed
around ([ADR 0058](0058-quiet-fetch.md)).

## Context

An agent that researches meets dozens of sites. Under the `extension` method each one the user
hasn't allowed could end as a request for a click. Research across many sites piles up these
requests, nobody is always there to click, and the agent then answers with less than it could
have, sometimes without the user knowing
([#398](https://github.com/felipecrs/ssoxy/issues/398)). Many such pages need no login. Reading
the code, a refused page got no answer without the session when:

- the built-in catalog reads its site with the session: ADR 0066 tried the session-less load only
  for a page with no business with the session;
- its page needs scripts, as a search engine that renders with them does: the quiet client runs
  none;
- the quiet client got an error status (404 included), a mark, or a response that isn't HTML. A
  failed try was silent, so nobody could tell which.

## Decision

1. **Every page the extension refuses is tried without the session** (catalog sites included),
   except: an action's, a probe, a picture, a `"browser": "user"` site, and a site whose entry says
   `"sign_in": true`.
2. **The quiet client first, then ssoxy's own browser.** A page that needs its scripts, or whose
   site says `render` or `scroll`, loads in ssoxy's own headless browser, in a private context with
   no cookies.
3. **The answer says how it loaded**: `via.tiers`, and `started_by: ssoxy` for the own browser.
4. **An answer is a page nothing questions**: no captcha, sign-in, consent, subscription or block
   mark, no password field, some text, a 2xx status, and, when a site entry reads it, something the
   entry can read. A 404 is not an answer: a private page (a private repository, say) answers it to
   a visitor with no session. Anything else asks for the click, as before. The own browser is
   never tried against a check the quiet client met.
5. **The own browser is kept off private addresses** by a proxy inside ssoxy (`guard.rs`). The
   browser sends every connection to it, and it resolves each name itself and connects only to the
   public addresses it got, with the same address table as the quiet client.
6. **What wasn't read is said.** The error says why the page couldn't be read without the session,
   `ssoxy log` gets an `unread` event with the host and the reason, and the extension's popup lists
   only those sites: the first look sends `listed: false`, which an older extension ignores (it
   then lists every site, as before).
7. `web.quiet: false`, or a proxy set on the machine, turns the whole try off. `ssoxy web catalog
   check` never reads without the session, so that it keeps testing the configured way.
8. **[`limits`](0092-read-only-hosts-and-paths.md) hold for these reads too**, though they carry no
   session: under the extension every page load is checked, before it and where it ended.

## Amendment: a page that isn't there is an answer (2026-12-31, [#470](https://github.com/felipecrs/ssoxy/issues/470))

Point 4 said a 404 is no answer, as a private page answers it to a visitor with no session. A guessed
or mistyped address then asked the user to allow its site, only to answer HTTP 404 all the same (seen
on a store: four clicks, and a plain GET had already answered 404). So a 404 or 410 that no mark
questions is now the answer, with a page that says nothing as much as with one. It is a failure of
the load itself, not of `fetch`, so no reader of results turns it into an empty list: searches, a
stay's page and `probe` fail the same way. The failure says the page was read without the user's
session and to ask them to allow the site if it should exist, which keeps the private-page case one
call away: `request_access`, then the same call again. A 401, 403, 429 or
5xx still asks, as before.

## The guard, and why a proxy

The quiet client checks addresses in its own resolver. A browser resolves names itself, so a check
made before the request (CDP's `Fetch` pause, or resolving in ssoxy first) can be answered
differently when the browser looks again (DNS rebinding). With a proxy, the proxy is the only thing
that resolves. The flags, each read from Chromium:

- `--proxy-server=127.0.0.1:<port>`: with an HTTP proxy, the proxy resolves host names.
- `--proxy-bypass-list=<-loopback>`: removes the implicit rules that send localhost, `*.localhost`,
  `127.0.0.0/8`, `[::1]` and link-local addresses past the proxy
  ([Chromium's proxy rules](https://chromium.googlesource.com/chromium/src/+/HEAD/net/docs/proxy.md#implicit-bypass-rules)).
- `--webrtc-ip-handling-policy=disable_non_proxied_udp`: WebRTC sends no UDP around it. Chrome
  maps the switch to its preference
  ([`chrome_command_line_pref_store.cc`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/prefs/chrome_command_line_pref_store.cc));
  `--force-webrtc-ip-handling-policy`, which Chromium's content layer declares, is not in Chrome.
- WebTransport fails when a proxy is set (`DedicatedWebTransportHttp3Client::DoCheckProxyComplete`).

A policy could override the proxy flags. So at each start the browser is sent to
`https://ssoxy-guard.invalid/`, and if the proxy did not see that request, the browser is killed
and nothing loads.

The guard only tunnels (`CONNECT`): a plain `http` page that needs scripts is not read without the
session.

## Evidence

Five public documentation pages, one run of each path on one Windows machine (2026-12-27, headless
Chrome, through the guard, no session):

| Page | Quiet client | ssoxy's own browser |
|---|---|---|
| github.com/felipecrs/ssoxy | 200 in 1.1 s | 200 in 11.1 s |
| docs.rs/serde | 200 in 0.1 s | 200 in 5.1 s |
| developer.chrome.com (`chrome.tabs`) | 200 in 1.1 s | 200 in 3.4 s |
| en.wikipedia.org (Web scraping) | 200 in 0.5 s | 200 in 1.4 s |
| react.dev/learn | 200 in 0.4 s | 200 in 1.8 s |

The browser column forces `render`; the first load includes starting it and checking the guard.

Also, with a real headless browser and a server on this machine: by `127.0.0.1` and `localhost`,
over http and https, the server got no connection; told that the address is a test's, the same
browser connected.

With listeners on this machine and a headless Chrome:

- A UDP listener heard a STUN request from a browser with no guard and nothing from the guarded
  one. With `--force-webrtc-ip-handling-policy` in place of the switch above, it heard the guarded
  one too.
- A response served as `application/octet-stream` was saved when downloads were left at the
  default: in the profile's context, not in a private one. Both are denied.

Not measured: how many of an agent's refused pages this answers. That depends on the sites, and
shows in `ssoxy log` as `unread` lines from now on.

## Downloads

Headless Chrome saves a download to the user's Downloads folder, and a page read without asking
must leave no file there. ssoxy's own browser denies downloads, in the profile and in each private
context, and a PDF the quiet client fetched is not loaded again in the browser, which would only
download it.

## The other loads of ssoxy's own browser

`cookies`, `capture`, `web.render` and `screenshot` load whatever address an agent passes, and
`screenshot` needs no click ([ADR 0069](0069-screenshot.md)), so they reached `127.0.0.1` and the
LAN. Now a host outside `allow` loads there only from the public internet. ssoxy checks the address
written and the addresses the name resolves to, for every document: the page, each redirect hop and
each frame, in the own browser and in the quiet client. A local development server therefore needs
`ssoxy allow add localhost`.

These loads don't go through the proxy: it forwards no plain `http`, which a development server
usually is, and it would replace a company proxy the browser needs. So in the browser this check is
weaker than the proxy's in two ways. A name that answers with a public address first and a private
one on the browser's own lookup gets through (DNS rebinding). And only documents are checked, not
what a page then fetches. The quiet client has neither gap: it resolves such a host through the
same filter as it connects, and fetches one document.

## What is left

- DNS rebinding and subresources, above.
- A window a page opens is not checked there either. Nothing in it is read or pictured, outside an
  action.
- An action's pages are not checked: each run is confirmed by the user, with its sites.
- A site that answers a signed-out visitor with a page that looks complete (other prices, an empty
  list) reads as an answer. The warning on every such answer says it was read without the session.
- A headless browser with no cookies meets bot checks more often than the user's. Those ask for
  the click.

## Alternatives

- **`web.render`** ([ADR 0068](0068-the-browser-that-loads-the-pages-is-not-the-one-the-session-is-in.md)) already loads an unallowed page in ssoxy's own
  browser without asking. It also moves every other load there, fails `"browser": "user"` sites and
  has no address guard, so it isn't the default.
- **Allow every site for a while** ([ADR 0049](0049-wait-for-the-allow.md)): opens the session to
  all of them.
- **A second search engine when the first is refused**: ssoxy never changes engine on its own
  ([ADR 0038](0038-one-output-contract.md)).
