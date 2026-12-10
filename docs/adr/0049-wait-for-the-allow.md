# ADR 0049: Wait for the user to allow a site in the extension, and list what ssoxy asked for

Status: accepted (2026-12-10). Comes from [#248](https://github.com/felipecrs/ssoxy/issues/248)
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
a terminal, dialogs or notifications, as for a page check), the call keeps going:

1. It tells the user once per wait: `ssoxy_core::notify::tell` (stderr and the desktop
   notification, which `--notify never` and `SSOXY_NO_OPEN` turn off) with the extension's own
   words for the click, and the MCP host's question as before.
2. It loads the page again every `POLL` (2 s). The extension answers a refusal before it opens a
   tab or reads anything, so a poll costs one native message; the load that finds the host allowed
   is the real one. No new request type: nothing was added to the protocol for the wait.
3. It goes on with the same call the moment the extension serves the host. The MCP host's question
   is only the way to say "no": an open question never keeps a call waiting once the host is
   allowed.
4. After `ANSWER_WITHIN` (5 minutes, as for a bot check, question included) it fails with
   `site_not_allowed` and today's words. The user's no, or a silence, is remembered for the run, as
   before: the next call fails at once instead of waiting again.

When nobody can be told (no MCP host that asks, no terminal, `--ask never --notify never`), the call
fails at once with `site_not_allowed`, as before, and loads nothing again. A redirect to a site the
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
`sites.js`) and **Once**. An entry goes when its pattern is allowed (`permissions.onAdded`), when
the popup finds the permission already there, and after a day. At most 20 are kept.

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

### Allow once

**Once** grants the pattern and takes it back with the first page read of the host that ends (not a
tab kept for a captcha: its alarm), or after ten minutes. The popup closes for the browser's
prompt, so it can't note "once" after the answer: it writes `once:<pattern>` in the same click, before
the prompt, and a **Allow** for good clears it. A site allowed once is not written to the sync list.
If the mark outlives a "no", it runs out by itself after ten minutes, and removing a permission the
user gave for good needs a fresh mark and a read inside that window: the worst case is a permission
taken back that the user gave through the browser's own settings within ten minutes of a "no".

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

### Versions

Nothing in the messages changed. A new ssoxy with the 0.11 extension waits and polls the same way:
it never needs the list or any new field, and the extension's refusal text (the click to make) is
the notification. A new extension with the 0.11 ssoxy lists what was asked and offers the clicks;
that ssoxy still fails at once, and the popup list shows the host it asked for.

### Not built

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
  two loads wait together; the call fails after exactly 5 minutes with 151 looks, and the next call
  fails at once; with nobody to tell it fails at once with one load; a redirect to a host the browser
  hides is not waited for.
- `crates/extension/tests/wanted.mjs` (node): one request however many polls, the day's limit, the
  cap, what an allowed pattern clears, and the once marks.
- `crates/extension/tests/popup.rs` (a real browser, CI only, not run here): the list's order,
  counts and ages, Allow and Once.

Not measured: a real browser's prompt for Once, and that the worker takes the permission back (the
`chrome.permissions` calls are the documented ones).
