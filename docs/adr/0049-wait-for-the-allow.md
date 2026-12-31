# ADR 0049: Wait for the user to allow a site in the extension, and list what ssoxy asked for

Status: accepted (2026-12-10). The popup it left out opens by itself since
[ADR 0061](0061-open-the-popup-for-the-allow.md). Amended by [ADR 0103](0103-two-clicks-to-allow.md)
(2026-12-31): the MCP host is asked 20 seconds into the wait. `request` and `run` wait too since 2026-12-14
(see "Amendment: `request` and `run` wait"). Comes from [#248](https://github.com/felipecrs/ssoxy/issues/248)
and item 2 of [#247](https://github.com/felipecrs/ssoxy/issues/247). Builds on
[ADR 0043](0043-ask-through-the-host.md) (ask, wait, go on), [ADR 0040](0040-one-allow-list.md)
("Accepted": under the extension its per-site permission is the only gate) and
[ADR 0029](0029-cheap-to-maintain.md) ("The binary and the extension update apart").

## Context

With the `extension` method, `ssoxy web` stopped at once when the extension had no permission for a
host, unless the MCP host could ask (ADR 0043). A terminal, a notification-only desktop and every MCP
host without elicitation got `site_not_allowed`; the user clicked Allow and told the agent to try
again, one round trip a host. Where the host could ask, the question needed an Accept after the
click, and the click needed the user to open the site first, since the popup offered only the current
tab's site.

## Decision

### The call waits, and polls the permission

When the extension refuses a host and somebody can be told (the MCP host asks, or `Web::attended`:
a terminal, dialogs or notifications, as for a page check, unless `--ask never`), the call keeps
going:

1. It tells the user: `ssoxy_core::notify::tell` (a line on stderr, and the desktop notification
   unless `--notify never` or `CI` turned notifications off; `SSOXY_NO_OPEN` doesn't, it only keeps
   login pages from opening) with the extension's own words for the click, and the MCP host's
   question as before. Not again for the same host within a minute, so a call that was cancelled
   and made again doesn't tell twice; a later call does. Two calls waiting on one host share the
   one question.
2. It loads the page again every `POLL` (2 s). The extension answers a refusal before it opens a
   tab or reads anything, so a poll costs one native message; the load that finds the host allowed
   is the real one. No new request type: nothing was added to the protocol for the wait.
3. It goes on with the same call the moment the extension serves the host. The MCP host's question
   is only the way to say "no": an open question never keeps a call waiting once the host is
   allowed.
4. Each call's own `ANSWER_WITHIN` (5 minutes from when it began, as for a bot check, question
   included) ends it with `site_not_allowed` and today's words. A call that began later keeps its
   own five minutes: the question is shared, its clock is not. The user's no, or a silence, is
   remembered for the run, as before: the next call fails at once instead of waiting again.

When nobody can be told, the call fails at once with `site_not_allowed`, as before, and loads
nothing again. That is: no MCP host that asks, and either `--ask never`, or no terminal and no
notifications (`--notify never`, or `CI`). **`--ask never` wins over a terminal**: a terminal is
not a person who agreed to be asked, and scripts and tests pass `--ask never --notify never` so
that nothing waits. The wait for a *page check* (ADR 0038, 0043) is unchanged and still counts a
terminal or a notification as somebody there; this one is new, and takes the stricter reading.
Nothing in the repository's tests or CI runs `ssoxy web` against a refused host (the tests use
fakes for the extension, with nobody to tell unless the test says so), and `CI` turns the
notification and dialogs off. A redirect to a site the
browser doesn't name (below) is not waited for either: there is nothing to allow, and polling would
repeat the redirect.

Polling by loading again was chosen over a probe message (`read` of an impossible tab, whose answer
differs for an allowed host): the probe needs the extension to answer a certain way for a request
nobody makes, and the load needs nothing.

### The extension remembers what was asked

When `allowed()` in `background.js` refuses a host it records `want:<host>` =
`{host, allow, first, last, count}` in `storage.session`: the host, the pattern its popup button
would grant (the host, or the parent domain that holds the session, as `grant()` already worked it
out), when it was first and last asked, and how many separate requests that was (polls less than 10
seconds apart count once). The popup lists them at the top under "Requested by ssoxy", newest first,
each with **Allow** (the click supplies the gesture `chrome.permissions.request` needs, as in
`sites.js`); when the button allows a parent domain, the row says so. An entry goes when its pattern
is allowed (`permissions.onAdded` removes it); the popup also leaves out any entry the browser says
is allowed already, without removing it, and an entry goes after a day. At most 20 are kept, and a
name longer than a host can be is not kept.

**Why `storage.session`, not `storage.local`:** it stays in memory, so the host names never reach the
disk, the sync list or another device; the browser clears it on restart, which is right for
something that can't outlive a five-minute wait; it survives the service worker stopping, which is
what the list needs; and the popup and the worker both reach it. `storage.local` would keep
host names of the user's internal sites on disk for no gain. It needs no permission beyond
`storage`, which the extension has; no content script, and never `debugger`.

**What it costs in trust:** any program that can run `ssoxy` can add a host to the list. The list
only offers; nothing is granted without the user's click, and the popup says to allow only the sites
they expect. It is capped, host names only (never a path), and a pattern on a public suffix is never
offered (ADR 0047). The click is the same decision the popup already asked for on the site's own tab.

### Naming the host of a redirect: not possible, and said so

#248 asks the extension to name the host a redirect ended on. It can't: a tab's address, even its
pending one, is given to an extension only with the `tabs` permission or a host permission for the
site ([chrome.tabs.Tab](https://developer.chrome.com/docs/extensions/reference/api/tabs#type-Tab)),
and a site the user didn't allow is exactly the one it has neither for. That is what `guard()` in
`background.js` already relies on (`hidden()`), and why the rule closes the tab unread. The other
channels were looked at and don't name it either: the `declarativeNetRequest` permission gives
implicit access to `block` and `allow` rules only, and a block says a request was stopped, not where
([docs](https://developer.chrome.com/docs/extensions/reference/api/declarativeNetRequest)); a
`redirect` rule would need host access to the request, which is the missing piece; and Chromium
words the error of a script that may not run on a page with the page's address only when the
extension holds the `tabs` permission
([`permissions_data.cc`](https://github.com/chromium/chromium/blob/main/extensions/common/permissions/permissions_data.cc)).
Naming it would
take the `tabs` permission, whose install warning is "read your browsing history", or
`webNavigation`, which is the same warning: a change of what the extension is that is the owner's to
decide, not part of this. So the error still says the host that redirected and that the browser
doesn't name where it went, and a redirect that ssoxy can read from the link (the catalog's `unwrap`
rules, as Google's `/url?q=`) names the target already, because it loads that address as a page of its
own.

Since [ADR 0066's amendment](0066-anonymous-first-under-the-extension.md#amendment-a-hidden-redirect-is-looked-up-with-no-session-2026-12-27-394),
ssoxy looks the target up itself, with no session.

### Versions

Nothing in the messages changed. A new ssoxy with the 0.11 extension waits and polls the same way:
it never needs the list or any new field, and the extension's refusal text (the click to make) is
the notification. A new extension with the 0.11 ssoxy lists what was asked and offers the clicks;
that ssoxy still fails at once, and the popup list shows the host it asked for.

### Not built

- **Allow once** (a button that grants a host and takes the permission back when the call ends).
  Left out: the extension doesn't know when a call ends, so it was the first finished page read of
  the host. Two calls waiting on one host share one grant, so the first read removes the permission
  under the second; a call that reads a host twice is refused on its second read; a "no" in the
  browser's prompt can leave a mark that later removes a grant the user made for good; and the
  worker side, which needs a real browser to test, would have shipped untested. Each is a way to
  lose a permission the user gave, or to ask again for no reason. The list and the wait already
  make the click cheap. A version that is right needs the binary to say when a call is done, which
  is a new message and a protocol decision: not here.
- **`chrome.action.openPopup()` from the refusal, to bring the popup forward.** The docs say it is
  available to every extension from Chrome 127 (policy-installed ones only from 118 to 126; the
  manifest's minimum is 119) and are silent on whether it needs a user gesture or a focused window.
  It could not be tried here (no real browser is allowed locally), and nothing is known of Edge or
  Brave. It would also put the popup over whatever the user is doing each time an agent asks, from a
  worker with no gesture, while the notification already tells them. A notification click can't open
  it in any browser. Left out until someone measures it in the three browsers.
- **"Allow all websites for 5 minutes".** During those minutes anything that can run `ssoxy` reads
  every site with the user's session, which is the gate (#225, ADR 0040) removed for a while, and
  the worker would have to accept the `*://*/*` permission that ADR 0047 made it ignore. A button
  only the user can press makes it no safer: the window is open to everything running meanwhile, not
  just the agent that was waiting. The wait and the list make the per-site clicks cheap enough.

## Evidence

All of it headless: no browser, MCP host or desktop was used.

- `tools.rs` tests (paused time, no real sleeps): the call goes on 8 s in when the user allows the
  host at 7 s (looks at 0, 2, 4, 6 and 8 s); an open question that never ends doesn't hold it;
  two loads wait together, and one that began later keeps its own five minutes; the call fails
  after exactly 5 minutes with 151 looks, and the next call fails at once; a no during the wait
  ends it there; a cancelled call leaves nothing behind and doesn't tell the user twice in a
  minute; with nobody to tell, or with `--ask never` at a terminal, it fails at once with one load;
  a redirect to a host the browser hides is not waited for.
- `crates/extension/tests/wanted.mjs` (node): one request however many polls, the day's limit, the
  cap, the host length, and what an allowed pattern clears.
- `crates/extension/tests/popup.rs` (a real browser, CI only, not run here): the list's order,
  counts and ages, the parent domain's note, and Allow.

## Amendment: `request` and `run` wait (2026-12-14, [#293](https://github.com/felipecrs/ssoxy/issues/293))

Only `ssoxy web` waited. `request` and `run` stopped at once with `site_not_allowed`, even with the
popup open (ADR 0061), so the user clicked Allow and then ran the command again: a round trip per
host (a real test on 2026-12-12 cost one for each of three hosts). The reasons given above for
the wait apply to them as much, so they now wait the same way, with the same constants.

- **When.** The extension refuses the site (`NotAllowed`), the command is not an MCP server
  (`run --mcp`, `mcp`, which start anyway and answer with the click, ADR 0043: their refusal is
  `NotReady`, not waited for), and somebody can be told: `--ask never` was not given, and there is a
  terminal on stderr, or a dialog can show, or notifications are on (`ssoxy_core::ask::attended`,
  the rule of `Web::attended`, now shared). `--ask never` wins over a terminal, as it does for
  `web`. Otherwise the command fails at once, as before: an agent through pipes, `--ask never`,
  and CI are unchanged.
- **How.** `ssoxy_core::allow::load_waiting` wraps the read at the start of `run_with_cookie_source`
  (which `request` also calls). It tells the user once, on stderr and as a notification unless
  `--notify never`, in the extension's own words (they name the site and the click) followed by
  that ssoxy goes on by itself; reads again every
  `POLL` (2 s); goes on with the same call the moment the extension serves the host; and after
  `ANSWER_WITHIN` (5 minutes) ends with the refusal, `site_not_allowed` and exit 1, its message
  starting with that the user didn't allow the host within 5 minutes. Each look carries `prompt`
  as before, so the popup opens as ADR 0061 says. Nothing is added to the protocol or the
  extension. `POLL` and `ANSWER_WITHIN` moved to `ssoxy_core::allow` and `web` takes them from
  there, so the two cannot differ.
- **What it doesn't do.** A later re-read of the session in a running command (after a 401) does
  not wait: the command is up, and a site allowed at start that the user then revokes is not worth
  holding a request for five minutes. A shim (`read_on_request`) reads at its first request, which
  has no start to wait at, so it doesn't wait either. Neither opens the question of the MCP host
  that `web` has: a `run` has no host to ask, only the person at the terminal or the desktop.
- **Cost.** A command that can tell the user and is run by a program with no one watching (an
  agent through pipes on a desktop that shows notifications) now holds up to five minutes
  instead of failing at once, as `web` does. They say `--ask never` (the docs for agents say so).

Evidence: `allow.rs` tests with paused time and a source that refuses until its n-th look: the
user allows the site 7 s in and the call goes on at 8 s (looks at 0, 2, 4, 6 and 8 s); never
allowed, it ends after exactly 5 minutes with 151 looks and the refusal; unattended, it fails at
once with one look; a failure that isn't the refusal is not waited for. `crates/ssoxy/tests/extension.rs`
runs the binary against the fake extension (the host and the fake upstream of the other tests,
no browser, no window): `run` and `request` refused twice and served on the third look go on
after 4.06 s and 4.10 s (looks at 0, 2 and 4 s), and send the cookies, and with `--ask never` (even
with `--notify always`) `run` still exits 1 after one look. The real browser's popup and click
were not exercised.


## Amendment: only what ssoxy asked for is listed (2026-12-17, [#287](https://github.com/felipecrs/ssoxy/issues/287))

`allowed()` listed the host of every refusal, including the address a page chose: a click's link
(`act.js` checks it as any other, and stops with `blocked` when it is on the run's sites and the user
didn't allow it). Nothing waits for that host, since ssoxy fails the click, so it was not a request
of ssoxy's, and a page on an allowed site could put a host of its choice under "Requested by
ssoxy" (a host of the run's sites, the scope the caller named), from where "Allow all N sites"
(ADR 0061) would take it in with the rest.

Chosen: `allowed()` takes a fourth argument, `asked` (false unless said otherwise, so that a caller
that forgets it lists nothing), and the callers that carry ssoxy's own URL pass true. A click's
check passes false, so that a page's host is never written to the list. It was simpler and safer
than the other way the issue offers, listing such a host as asked for by the page: that needs a new
field in the entry, a second kind of row in the popup, and a rule for "Allow all", where this
removes the row. With nothing listed there is nothing for `tell` to show, so the badge cannot lag
for this path: it never counts it. The other callers (`cookies`, `read` and a `goto` of the run)
carry a URL of ssoxy's own request, which ssoxy waits for, and are listed as before.

`allowed()` also answers `invalid_url` for a name with a `*`, and lists nothing: `new
URL("https://*/").hostname` is `*`, a message of the endpoint can say so, and the row's Allow would
ask the browser for every site. `wide` leaves `*://*/*` alone on purpose (a grant of all sites the
user made is shown as "All sites"), so the name is refused where it comes in, not where it is
allowed.

`wanted.mjs` runs the worker's `background.js` and `act.js` against fakes of `chrome.*` and checks
each: a click whose page opens an address on the run's sites that the user didn't allow lists
nothing, and so does a call that says nothing about `asked`; a `goto` to the same host lists it,
and so do the cookies of another host and the read of a page of a third (each of those two is
checked on a host of its own, so that one losing its `asked` shows); and `https://*/` lists nothing.
