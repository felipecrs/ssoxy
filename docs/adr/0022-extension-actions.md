# ADR 0022: Run actions in the user's browser through the ssoxy extension, without `debugger`

Status: accepted (2026-12-05).

## Context

Actions (#91, #118) load a site's pages, read them, and click. They drive a browser over the
DevTools protocol (`act.rs`), and since ADR 0025 ssoxy reaches only its own browser that way: the
user's browser, where they are signed in, would need remote debugging on and an "Allow remote
debugging?" click each time ssoxy-webtools connects. ssoxy already has an extension in that
browser and a native messaging channel to it (ADR 0002), and it reads pages that way (ADR 0017).

What an action needs from the browser (`actions::run::Tab` and `Acts`): open a tab, load a URL,
read the page or one of its frames, click one element after checking what it is, follow a tab the
click opens, and a guard: a top-level load in the action's tab must not reach a host outside the
action's sites, redirects included. That guard is what keeps a recipe from paying or buying on
another site (a payment host is never one of an action's sites).

### Why not `chrome.debugger`

`chrome.debugger` gives all of the above with trusted input, and a first version of this ADR
used it in a companion extension. Both ways to ship it are out:

- In the ssoxy extension: its install warnings are "Access the page debugger backend" and "Read
  and change all your data on all websites", it can't be optional
  ([Permissions API](https://developer.chrome.com/docs/extensions/reference/api/permissions)),
  it reaches every site's cookies whatever the host permissions say (measured: an `HttpOnly`
  cookie of a site the extension had no access to), and attaching shows a bar on every tab. A
  company's extension review would not pass it, which ends adoption there.
- In a second extension: ssoxy has exactly one extension (owner's rule).

## Decision

Actions run through the ssoxy extension with what it already has plus `declarativeNetRequest`,
and `storage`, which has no install warning
([permissions list](https://developer.chrome.com/docs/extensions/reference/permissions-list)):

- The guard is a `declarativeNetRequest` session rule per tab.
- Pages are read and clicked with `chrome.scripting` in the extension's own (isolated) world, as
  page reads are.
- A hook in the page's world hands the extension each tab a click would open, so the extension
  opens it, guarded before it loads.

No `debugger`, `webNavigation` or `tabs`. The protocol is in `crates/extension/extension/act.js`'s
header and in `ssoxy_extension::act`: a run (`open`), then `goto`, `read`, `url`, `frame`, `aim`,
`click`, and `close`, one host request each, `{type: "act", id, act}` since
[ADR 0036](0036-extension-protocol-v2.md), whose error `code`s (`tab_gone`, `tab_handed`) `ssoxy`
matches in place of the extension's words.

ssoxy's own headless Chrome stays as an explicit, configured webtools backend, driven over
DevTools as before. This ADR covers the extension backend only.

### The guard

Each tab of a run gets a session rule: block its `main_frame` requests (`condition.tabIds`) to any
host outside the run's sites (`excludedRequestDomains`). Chrome checks every redirect hop.

Two more rules close the ways around it. They can't name a tab, so each is scoped as tightly as
the measurements allow:

- While any run is open, the tab-less rule blocks `POST`, `PUT`, `PATCH` and `DELETE` with no tab
  (`TAB_ID_NONE`) that the runs' sites start (`initiatorDomains`) to hosts outside them. A service
  worker that passes a run page's form on fetches it with no tab, so the tab rule misses it, but
  the fetch keeps the page's initiator. A worker's own requests (a background sync, a page of the
  other site asking its worker) have that site as initiator and pass. Both kinds are typed
  `xmlhttprequest`, so `resourceTypes` can't tell them apart (measured below). What it touches of
  the user's own browsing, while a run is open: any POST, PUT, PATCH or DELETE (a form, or a
  script's `fetch` or XHR) that the user's own tab on one of the run's sites sends through that
  site's worker to another host, and that worker's own such requests to other hosts (a
  background sync, a push). The run's sites match by host and their subdomains, so a run on
  `store.example.com` blocks its worker's POST to `api.example.com`.
- During a click (not a hand-off), the click rule blocks top-level loads that pages on the run's
  sites start towards other hosts, in tabs that weren't open when the click began
  (`excludedTabIds`). A page whose own listener stops the click before ssoxy's hook sees it gets
  a tab Chrome opens itself, with no rule of its own; this rule keeps that tab's load from
  leaving, and the extension closes the tab and fails the click. The rule goes as soon as the
  click has its answer, before any load is waited for: usually a second, at most about five when
  the page opens a window before it sets its address. What it touches of the user's own
  browsing: a new tab the user opens from one of the run's sites to another site during that
  time.

A hand-off click (`leaves`) is the run's one way to another site. It aims and checks the text first;
the tab's rule goes right before the click is dispatched, and comes back if the click is refused or
fails. When the click opens a tab, that tab is the user's and the clicking tab gets its rule back
and stays the run's. When it opens none, the clicking tab is the user's. A tab handed to the user
leaves the run and the ssoxy group, has no rule, and every later step on it fails ("ssoxy handed
this tab to the user"), but `close`. A run whose last tab is handed over ends there, so its tab-less
rule doesn't stay up to `idle_ms` and block the site's return from a 3-D Secure check; a `close`
after that answers `{}`. Every other tab of the run keeps its guards (tested).

A tab the page opens by itself during a click is told apart by the `onCreated` snapshot: its
`openerTabId` is the clicking tab, a tab of the run, or (Chrome 158, for a background tab) the
window's active tab, and it opens in the clicking tab's group. A `rel=noopener` or `noreferrer`
link's tab has that opener too, on the action's site or off it (measured, tested). A tab the
user adds to that group from the tab strip has no opener, and the tabs this extension makes (a
run's, a page read's, the group's first tab) are recorded as they are created, so neither is
closed (tested).

The hook goes after each click: the page gets its own `window.open` and `_blank` links back, so
a page handed to the user works as the site meant (a sign-in or 3-D Secure popup).

A run ends, and its rules go, on `close`, after `idle_ms` without a step (6 minutes by default,
past a 5-minute wait for the user), when its last tab closes, when the native host disconnects,
and when the extension's service worker starts. Each run tab, and each page read's tab, is listed
in `storage.local` as `act:<tab id>`, which outlives the worker and an update, reload or
disabling of the extension (`storage.session` doesn't). Every new worker clears every session
rule, after closing the tabs it may. Tab ids start over when the browser does, so it trusts the
list only when it is from this browser session. When an earlier worker of this session left a
marker in `storage.session`, the listed tabs close wherever they are: they are all ssoxy's.
Otherwise the worker relists them as `unsure:<tab id>`, and waits. If `runtime.onInstalled`
says the extension was updated or reloaded, those still in a group titled ssoxy close. On
`runtime.onStartup` (a browser start) it drops them and closes nothing. After a disabling and
enabling neither comes, and the list waits for the next. Tabs kept for the user to answer a captcha are listed in
`storage.session` (`keep:<tab id>`), since their alarms can outlive a browser restart; after an
update such a tab stays open for the user. The tabs close before the rules go, so no tab is left
unguarded.

`crates/extension/tests/act.rs` checks each end but a real worker, extension or browser restart:
it closes the listed tabs in a live worker with a run open and a user's tab beside it, again with
the user's tab listed as a stale id, and checks that an old `keep:` alarm leaves a user's tab with
that id alone. Which of `onInstalled` and `onStartup` a new worker waits for isn't tested.

Plain `declarativeNetRequest`, not `declarativeNetRequestWithHostAccess`: the latter acts only on
hosts the extension has access to, so it can't block the host it needs to block (measured below).

### Clicks

The extension finds the element, scrolls it into view and hit-tests its centre, as `act.rs` does,
and returns the text of what a click there activates. The client vets that text; then `click`
aims again and clicks only if it still reads the same: `pointerdown`, `mousedown`, `pointerup`,
`mouseup`, then `click()` on the element hit.

These events are `isTrusted: false` and carry no user activation, so Chrome blocks the page's
`window.open`. Before each click, a script in the page's own world replaces `window.open` with one
that returns a stand-in window (its `location` setters record the address too) and takes
`a[target=_blank]` clicks. The page wrote that address, so the extension checks it as it checks
`goto`'s: a web page and, unless the click hands off, on the action's sites and allowed. One that
isn't opens nothing, and the click answers `{opened: null, blocked: true, url}`. Otherwise it
opens in a new tab of the run, with its rule in place before it loads, and the click answers
`{opened: <tab>}`. A tab the page still opens by itself during the click is closed, and the click
fails. A click that opens no tab answers `{opened: null}`; a hand-off's waits up to 20 s for its
tab to leave the action's sites (a page that fetches first, or one on the sites that redirects by
script), and answers `{opened: null, stayed: true}` if it hasn't (a dialog, a click the page
ignored).

### Frames

`chrome.runtime.getFrameId` isn't available to content scripts (Chrome 158: "not a function"), so
the extension finds the frame by a handshake: a listener in every frame (`allFrames`), a message
from the top page to the iframe's window, and the frame id of the one that got it. `scripting`
then runs in that frame with `frameIds`, out-of-process frames included. Reading a frame on another
host needs that host allowed in the extension too. A click in a frame also checks that the frame
is on top at that point in the page.

### What a blocked load reports

Chrome shows its error page, and `read` answers `{blocked: true, url}`. The rule can't say what it
blocked (`onRuleMatchedDebug` is for unpacked extensions only), and a tab on a host the user never
allowed has no visible address, so `url` is the address only when the extension can see it, else
`null`. Actions read `null` as "the page left the action's sites".

### Page reads

The same tab rule guards the extension's page reads (`read_page`, `ssoxy web`'s `extension`
backend). Before, the tab opened at the page's URL, and the extension only watched it: a
redirect, a script navigation or a meta refresh to a host outside the read's scope had already
sent the request with the user's cookies when the extension closed the tab. Now the tab opens
blank and gets rules for the read's scope (none when the scope is `*` or absent): one blocks
every top-level load in the tab, and one per host at a higher priority allows that exact host, by
a `regexFilter` on the URL's host (`*.example.com` takes its subdomains too). A domain condition
such as `excludedRequestDomains`, which the action rules use, would also match the hosts'
subdomains, so a hop to `sub.b.test` on a read scoped to `b.test` would go out. One rule can't
hold them all: Chrome caps a rule's expression at 2 KB of memory, and `isRegexSupported` answers
`memoryLimitExceeded` from four hosts of about 25 characters on (five exact ones). A single host
fits up to at least 60 characters but not 120; a host that doesn't fit is allowed by domain
(`requestDomains`), its subdomains with it. Then the page loads. From the moment it starts, the extension also watches the tab and closes it at the first
address outside the scope, or one it can't see. A page that left the scope reads as
`{escaped: true}`, and webtools loads its target in a private context as before.

What still goes out with the user's cookies:

- A hop to a scope host the user hasn't allowed in the extension. It is in the scope, so the rule
  lets it through. The extension can't see its address, so the watch closes the tab at once. In
  the lab, the document request went out and none of the requests its script makes.
- Requests other than the tab's top-level loads: the page's images, scripts, frames and fetches,
  and those of its service worker. The rule covers `main_frame` only.
- Anything from a tab kept for the user to answer a captcha or sign-in. The rule goes before the
  tab is kept, so the user can sign in anywhere.

A read's page can't open a tab of its own: nothing clicks in it, and the popup blocker stops a
`window.open` without a user gesture (no tab and no request in the lab). The rules go with the
tab. Read tabs are listed with the run tabs, so a new worker closes one an old worker left
mid-read, whatever its group, before it drops the old worker's rules.

Measured in the lab of `crates/extension/tests/act.rs` (headless Chrome, a read with scope
`127.0.0.1`, the other site `localhost`, 10 tries each). For the subdomain row the scope is
`127.0.0.1` and `b.test`, and the hop goes to `sub.b.test`:

| From a read's page to the other site | Before (watch only) | Domain rule (`excludedRequestDomains`) | Exact-host rule |
|---|---|---|---|
| A 302 | 10 reached | 0 | 0 |
| `location.href` from a script | 10 reached | 0 | 0 |
| `<meta http-equiv=refresh>` | 10 reached | 0 | 0 |
| A 302 to a subdomain the scope doesn't list | not run | 10 reached | 0 |

## Measured

Headless Chrome 158 on Windows, a throwaway profile, the ssoxy extension loaded unpacked, the user
allowing `127.0.0.1` and `b.test`; `localhost` is the other site. 10 tries per row.

Requests from the action's tab to the other site:

| Way out | `tabs.update` + `webNavigation` watch, no blocking | DNR `WithHostAccess`, tab rule | DNR, tab rule | DNR, tab rule + tab-less rule | `chrome.debugger` `Fetch` |
|---|---|---|---|---|---|
| `location.href` from the page | 9 reached | 10 reached | 0 | 0 | 0 |
| A 302 from the allowed site | | 10 | 0 | | 0 |
| A frame sent to the other site (a lab rule that also covered `sub_frame`) | | 10 | 0 | | 0 |
| A form POST | | 10 | 0 | | 0 |
| A form POST through the other site's pass-through service worker | | | 10 reached | 0 | 0 |
| A GET navigation through that worker | | | 10 reached | 10 reached | 0 |
| A page that worker answers itself (no request) | | | 10 landed | 10 landed | 0 |

Scoping the rules that reach past the run's tabs (`tests/act.rs`, one try per run of the suite,
12 runs; the `resourceTypes` variants one try each):

| Case | Rule | Result |
|---|---|---|
| A run page's form POST through the other site's worker | tab-less, `initiatorDomains` | blocked 12 of 12 |
| The user's tab on the other site, its worker POSTing with `fetch` | tab-less, `initiatorDomains` | reached 12 of 12 |
| Both | tab-less, `resourceTypes: ["main_frame"]` or `["other"]` | the run's form reached |
| Both | tab-less, `resourceTypes: ["xmlhttprequest"]` | both blocked |
| The user's tab on the run's site moving to the other site while a click waits 5 s | click, `excludedTabIds` | reached 12 of 12 |

Clicks from `chrome.scripting`:

| | Plain | With the hook | `chrome.debugger` `Input.dispatchMouseEvent` |
|---|---|---|---|
| `event.isTrusted` | false | false | true |
| `navigator.userActivation.isActive` | false | false | true |
| `window.open(url)` | blocked | 1 tab, through the extension | 1 tab |
| `w = window.open("about:blank")`, then `w.location.href = url` | blocked | 1 tab | 1 tab |
| `<a target=_blank>` | 1 tab, unguarded | 1 tab, through the extension | 1 tab |
| `location.href = url` (same tab) | loads | loads | loads |

Install warnings (`management.getPermissionWarningsByManifest`, store manifest, no host granted):

| Manifest | Warnings |
|---|---|
| Before | "Communicate with cooperating native applications"; "View and manage your tab groups" |
| + `declarativeNetRequest` | adds "Block content on any page" |
| + `declarativeNetRequestWithHostAccess` | none added |
| + `webNavigation` | adds "Read your browsing history" |
| + `debugger` | adds "Access the page debugger backend" and "Read and change all your data on all websites" |

## Known limits

| Hole | What still holds |
|---|---|
| A GET navigation through another site's service worker, and a page that worker answers itself, aren't stopped (10 of 10 above) | Nothing leaves with the action's tab as its source: the worker must already be installed for that site, and the page that lands is off the action's origins, so `aim` and `click` refuse it (`origin`) and the guards hand it to the user |
| Clicks are `isTrusted: false` without user activation; a site that checks either ignores them | The action reads the page after each step, so an ignored click fails the step rather than doing something else. None of the saved action fixtures checks `isTrusted`; the live sites are untested |
| Anything else gated on user activation (clipboard, fullscreen, Payment Request) | Payment Request failing is safe |
| A blocked address is often unknown (`url: null`) | The run stops at "left the action's sites" |
| A tab opened through a `window.open` the page saved before the hook, a form with `target=_blank`, or a link whose click the page stops before the hook | Without user activation the popup blocker stops the first; the click rule stops the load of any other, and the extension closes the tab and fails the click (tested) |
| Frames aren't guarded: the tab rule covers `main_frame` only, as `act.rs`'s guard does, since a checkout frame from another site has to load. A frame on a host the user didn't allow can't be read | Reading or clicking in a frame needs its host allowed, and the click's origin check applies there too |
| A background tab is hidden: its animation frames don't run, and timers fire about once a second | Events dispatch at once, so the click lands; a page that updates in an animation frame shows the change only once the user looks at the tab. Measured for DevTools clicks on headed Chrome 159 (0 frames/s); not yet for this path |
| A rule's domain covers its subdomains, so `example.com` lets `evil.example.com` through | The click's origin check still refuses a page off the action's origins |
| Once a run's tab is on another site through that site's worker (the first row), a form it sends through the same worker has that site as initiator, so the tab-less rule lets it go | The GET that took the tab there already reached that site, with whatever the page put in its address |
| The tab-less and click rules touch the user's own browsing while a run is open: a POST, PUT, PATCH or DELETE that the user's tab on one of the run's sites sends through that site's worker to another host, that worker's own such requests to other hosts, and a new tab the user opens from one of those sites during a click | All need the user on, or a worker of, one of the action's own sites; the click rule lasts the click |

## Consequences

- The extension asks for `declarativeNetRequest`: "Block content on any page" at install, and an
  update from a version without it disables the extension until the user accepts. The store
  listings had no users yet, so the cost was the warning alone. The store justification and
  `PRIVACY.md` say what the rules can block of the user's own browsing, and only while the action
  runs.
- `storage` lists the extension's own tabs, so cleanup after a worker restart or an update closes
  them and never a user's tab.
- Actions need each of their sites allowed in the extension popup, as page reads do.
- The extension now clicks, which the store text for `scripting` must say.
- No bar, no "Allow remote debugging?", and no reach beyond the sites the user allowed.
- `ssoxy web` runs actions in the user's browser through this protocol when the config's method
  is the extension (ADR 0019); ssoxy's own browser stays on DevTools. A hand-off click whose tab
  stays on the action's sites answers `stayed: true`, so the run fails rather than reporting the
  hand-off done.
