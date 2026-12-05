# ADR 0022: Run actions in the user's browser through the ssoxy extension, without `debugger`

Status: accepted (2026-12-05).

## Context

Actions (#91, #118) load a site's pages, read them, and click, in the user's own browser so they
run signed in. Today they drive it over the DevTools protocol (`act.rs`), which needs remote
debugging on and an "Allow remote debugging?" click each time ssoxy-webtools connects. ssoxy
already has an extension in that browser and a native messaging channel to it (ADR 0002), and it
reads pages that way (ADR 0017).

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

Actions run through the ssoxy extension with what it already has plus one permission,
`declarativeNetRequest`:

- The guard is a `declarativeNetRequest` session rule per tab.
- Pages are read and clicked with `chrome.scripting` in the extension's own (isolated) world, as
  page reads are.
- A hook in the page's world hands the extension each tab a click would open, so the extension
  opens it, guarded before it loads.

No `debugger`, `webNavigation` or `tabs`. The protocol is in `crates/extension/extension/act.js`'s
header and in `ssoxy_extension::act`: a run (`open`), then `goto`, `read`, `url`, `frame`, `aim`,
`click`, and `close`, one host request each.

ssoxy's own headless Chrome stays as an explicit, configured webtools backend, driven over
DevTools as before. This ADR covers the extension backend only.

### The guard

Each tab of a run gets a session rule: block its `main_frame` requests (`condition.tabIds`) to any
host outside the run's sites (`excludedRequestDomains`). Chrome checks every redirect hop. While
any run is open, one more rule blocks `POST`, `PUT`, `PATCH` and `DELETE` that have no tab
(`TAB_ID_NONE`) to hosts outside every open run's sites: a service worker's own `fetch`, which a
tab rule doesn't see.

During a click, a third rule blocks top-level loads that pages on the run's sites start towards
other hosts, in any tab. A page whose own listener stops the click before ssoxy's hook sees it
gets a tab Chrome opens itself, with no rule of its own; this rule keeps that tab's load from
leaving, and the extension closes the tab. It lasts as long as the click (a few seconds), and
stays off for a hand-off click.

The tab-less rule applies to the whole browser, so it never outlives the runs. A run ends, and its
rules go, on `close`, after `idle_ms` without a step (6 minutes by default, past a 5-minute wait
for the user), when its last tab closes, when the native host disconnects, and when the
extension's service worker starts. Each run tab has an alarm, `act:<tab id>`, a minute past the
run's idle time; alarms outlive the worker, so a new worker closes the tabs an old one left and
clears every session rule (`storage.session` would need the `storage` permission). The tabs close before the rules go, so no tab
is left unguarded. The test `crates/extension/tests/act.rs` checks each way.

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
`a[target=_blank]` clicks. The extension then opens the first address in a new tab of the run,
with its rule in place before it loads. A tab the page still opens by itself during the click is
closed, and the click fails.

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

## Consequences

- The extension asks for `declarativeNetRequest`: "Block content on any page" at install, and an
  update from a version without it disables the extension until the user accepts. The store
  listings have no users yet, so the cost is the warning alone. The store justification says it
  blocks only the tabs ssoxy opens for an action, and only while the action runs.
- Actions need each of their sites allowed in the extension popup, as page reads do.
- The extension now clicks, which the store text for `scripting` must say.
- No bar, no "Allow remote debugging?", and no reach beyond the sites the user allowed.
- Porting `act.rs` to this protocol is its own change.
