# ADR 0022: Drive the user's browser through a companion extension's `chrome.debugger`

Status: accepted (2026-12-04): option B, remote debugging kept as the fallback

## Context

Actions (#91, ADR 0019 there) and the reads that need the user's own browser drive it over the DevTools
protocol (`Via::User` in `crates/webtools/src/browser.rs`). To get there the user turns on
remote debugging at `chrome://inspect/#remote-debugging`, and the browser asks "Allow remote
debugging?" each time ssoxy-webtools connects. Claude in Chrome needs neither: its extension
holds the `debugger` permission and drives the tabs it opens with
[`chrome.debugger`](https://developer.chrome.com/docs/extensions/reference/api/debugger). ssoxy
already has an extension in the user's browser and a native messaging channel to it (ADR 0002),
so the same channel could carry DevTools commands.

### What ssoxy-webtools sends today

Every DevTools method in `crates/webtools/src/` with #91's actions:

| Where | Methods |
|---|---|
| Browser level | `Target.createTarget` (a background tab), `Target.attachToTarget` (the tab, a cross-site frame, a tab a click opened), `Target.setDiscoverTargets` and `Target.targetCreated` (to follow that tab), `Target.getTargetInfo`, `Target.activateTarget`, `Target.closeTarget`, `Target.createBrowserContext` and `disposeBrowserContext` (isolated reads), `Browser.getVersion`, `Storage.setCookies` (ssoxy's own profile) |
| In a tab | `Page.navigate`, `Page.createIsolatedWorld`, `Runtime.evaluate`, `DOM.describeNode`, `Input.dispatchMouseEvent`, `Emulation.setFocusEmulationEnabled`, `Fetch.enable`, `Fetch.disable`, `Fetch.requestPaused`, `Fetch.continueRequest`, `Fetch.failRequest` |

### What `chrome.debugger` allows, measured

Headless Chrome 158.0.8127.108 on Windows, a throwaway profile, a test extension with only
`debugger` and `tabs` and **no host permissions**, and local pages on `127.0.0.1` and
`localhost` (a cross-site frame, so it runs out of process):

| Check | Result |
|---|---|
| `attach({tabId})` to a background tab the extension made, on a host it has no permission for | Works |
| `attach` to a tab the user opened | Works too: nothing ties the debugger to the extension's own tabs |
| `Input.dispatchMouseEvent` in that background tab | The page's click handler ran |
| `Page.createIsolatedWorld`, `Runtime.evaluate` in it, `DOM.describeNode` | Work |
| `Fetch.enable` (documents), then `Page.navigate` to another host | `Fetch.requestPaused` before the request went out; `Fetch.failRequest` gave `net::ERR_BLOCKED_BY_CLIENT` |
| `Target.setAutoAttach` with `flatten`, then a page with a cross-site frame | `Target.attachedToTarget` for the frame; `Runtime.evaluate` with its `sessionId` ran in it (Chrome 125+, `DebuggerSession.sessionId`) |
| `Target.createTarget` | Works, but `Target.attachToTarget` to the new target is "Not allowed" |
| `Target.setDiscoverTargets`, `Target.getTargets`, `Target.attachToTarget`, `Target.activateTarget`, `Target.closeTarget`, `Target.createBrowserContext` | "Not allowed" |
| `Browser.getVersion` | "wasn't found" |
| `Network.setCookie`, then `Network.getAllCookies` | Wrote and read back an `HttpOnly` cookie for `accounts.example.com`, a site the extension has no permission for |
| `Page.navigate` to `chrome://settings` | Detached (`target_closed`) |

The docs list the domains it allows (Accessibility, Audits, CacheStorage, Console, CSS,
Database, Debugger, DOM, DOMDebugger, DOMSnapshot, Emulation, Fetch, IO, Input, Inspector, Log,
Network, Overlay, Page, Performance, Runtime, Storage, Target, Tracing, WebAudio, WebAuthn), and
Chromium filters `Target` further: `SendMessageToBackend` in
[`debugger_api.cc`](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/chrome/browser/extensions/api/debugger/debugger_api.cc)
answers "Not allowed" to an attach the extension may not make. The two cookie and attach rows
matter most: **`chrome.debugger` is not bounded by host permissions.** That is why its install
warning includes "Read and change all your data on all websites". The bound has to be the
extension's own code.

### The infobar

Attaching shows "\<extension\> started debugging this browser" with a Cancel button. From
Chromium's source (read, not seen: headless Chrome draws no infobars):

- It is one bar per extension, on every tab of every window (`GlobalConfirmInfoBar`), not only
  on the debugged tab.
- It closes 5 s after the extension's last detach (`kAutoCloseDelay`). Navigating doesn't close
  it.
- Cancel detaches all of the extension's sessions; the extension gets `onDetach` with
  `canceled_by_user`. The user always has it as a kill switch.
- Only `--silent-debugger-extension-api` or an enterprise-policy install hides it
  (`ExtensionDevToolsClientHost::Attach()`).

Claude in Chrome shows the same bar, and its users have asked for a way to turn it off.

### Permissions, updates and stores

- `debugger` can't be an optional permission
  ([Permissions API](https://developer.chrome.com/docs/extensions/reference/api/permissions)).
- Its install warnings are "Access the page debugger backend" and "Read and change all your data
  on all websites"
  ([permissions list](https://developer.chrome.com/docs/extensions/reference/permissions-list)).
- An update that adds a permission with a new warning disables the extension until the user
  accepts it
  ([permission warnings](https://developer.chrome.com/docs/extensions/develop/concepts/permission-warnings)).
  Unpacked installs skip this check (ADR 0002's review notes); store installs don't.
- The Chrome Web Store looks more closely at "dangerous permission requests" and "sensitive
  execution permissions", and says those take longer to review
  ([review process](https://developer.chrome.com/docs/webstore/review-process)). Edge supports
  `debugger` in MV3 ([Edge API support](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/api-support)).
- The store listings are about to go out with v0.9.0, without `debugger`. Adding it to that
  extension later disables it for every store user until they accept both warnings.

### Company machines

- `DeveloperToolsAvailability` = 2 blocks CDP "via chrome.debugger APIs" as well as remote
  debugging
  ([policy definition](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/components/policy/resources/templates/policy_definitions/Miscellaneous/DeveloperToolsAvailability.yaml)),
  so where remote debugging is blocked this is blocked too.
- Chrome 155 rejected every `attach` for an extension with `runtime_blocked_hosts` set; Chrome
  158 rolled that back while Google designs something finer
  ([Chrome blog](https://developer.chrome.com/blog/debugger-enterprise-policy-restrictions)).
  Expect it back in some form.

### The channel

Native messaging carries at most 1 MB per message from the host and 64 MiB to it
([native messaging](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging)).
Commands are small, and page reads go to the host, so both fit. An attached debugger keeps the
extension's service worker alive (`IncrementServiceWorkerKeepaliveCount(...,
kDoesNotTimeout, Activity::DEBUGGER)` in `debugger_api.cc`). Each extension that calls
`connectNative` gets a host process of its own, started with the caller's origin as its first
argument, so the host can tell two extensions apart.

## Options

| | What the user does once | Each run | Install warning | Store | Work |
|---|---|---|---|---|---|
| A. `debugger` in the ssoxy extension | Accepts the new warnings; store users after v0.9.0 re-enable the extension | Infobar on every tab | Adds "all your data on all websites" for everyone, cookie-only users too | Longer review for the one listing; the v0.9.0 listing's permission story changes | One extension, a relay in `background.js` |
| B. A companion extension, "ssoxy actions" | Installs it instead of ssoxy | Infobar on every tab | Only on the companion | A second listing in each store; the main one is untouched | The same files and host, a second manifest that adds `debugger` |
| C. Remote debugging only (today) | Turns on remote debugging | Clicks Allow each time ssoxy-webtools starts | None | None | None |

A and B both keep C as the fallback: when no extension offers the debugger, `Via::User` connects
over DevTools as today.

## Recommendation

B, with C kept as the fallback.

- B gives the owner what they asked for (no remote debugging, no Allow dialog) to the people who
  want actions, and leaves everyone else's extension as it is. A puts "read and change all your
  data on all websites" on an extension whose pitch is "only the sites you allow", for users who
  only want cookies, and disables the v0.9.0 store installs until each user accepts.
- B is little more code than A: the companion is the same `background.js` with a second manifest
  that adds `debugger`, and the relay runs only where `chrome.debugger` exists.
- If the owner would rather keep one extension, A is fine before v0.9.0 is submitted, and costly
  after.

## Design

### One extension or the other

"ssoxy actions" is the ssoxy extension plus `debugger` and `webNavigation`, with its own key and
so its own ID (`ACTIONS_EXTENSION_ID`). It reads cookies and pages as ssoxy does, so a user
installs it **instead of** ssoxy, not next to it: two extensions would each start a host, and the
second finds the endpoint taken. Both IDs are in the host manifest's `allowed_origins`, and the
host name stays the same. `ssoxy-extension install --actions` writes it to
`%LOCALAPPDATA%\ssoxy\extension-actions` (and the like) with the patched manifest. Its install
warnings, measured with `management.getPermissionWarningsByManifest`:

| Manifest | Warnings |
|---|---|
| ssoxy | Communicate with cooperating native applications |
| + `debugger` | Access the page debugger backend; Read and change all your data on all websites; Communicate with cooperating native applications |
| + `debugger`, `webNavigation` | The same three: `webNavigation`'s "Read your browsing history" folds into "all your data" |

### The relay

ssoxy-webtools opens a connection to the host whose first frame is `{"cdp":"open"}`, and speaks
the DevTools protocol over it, as it would over a WebSocket (`Mux::relay`). The host passes each
frame to the extension as `{cdp, msg}` and each answer back. Only "ssoxy actions" gets the frames:
the host reads its caller's origin from its first argument and answers anyone else's `open` with
"this ssoxy extension can't drive the browser: install ssoxy actions". The relay lives in
`actions/relay.js`, which only the companion ships: its service worker `actions/actions.js` loads
it before the ssoxy extension's own `background.js`, so the store package of ssoxy stays byte for
byte the same. `relay.js` wraps `chrome.runtime.connectNative` to ride on the port `background.js`
opens, answers with `chrome.debugger`, and holds the bound whatever the other end sends:

- **Its own tabs.** `Target.createTarget` becomes `tabs.create` (or `windows.create` with
  `newWindow`) and an attach; `attachToTarget` works only for those tabs, their cross-site frames
  (child sessions from `Target.setAutoAttach`) and tabs they open.
  `Target.setDiscoverTargets` and `targetCreated` come from
  `webNavigation.onCreatedNavigationTarget`, whose `sourceTabId` is the tab the click ran in. The
  tabs API's `openerTabId` names the active tab instead (measured, Chrome 158), so it can't tell.
- **Allowed sites.** Every command first reads the page it runs in (`Page.getFrameTree` on its
  session) and refuses one whose address the user didn't allow in the popup (`permissions.contains`,
  as reads check), or any page on `about:blank`. An empty page has the origin of whoever opened
  it: a cross-site frame's `window.open("")` gives an empty page of that site, which can read it
  with the user's cookies, and the browser reports its `securityOrigin` as `://`, as it does for a
  new tab's (measured), so only refusing every empty page holds. `Page.navigate` is checked against
  its target instead, so a tab on an error page can go back. A tab takes commands only once its
  guards below are on.
- **No command outlives its page.** A check and the command after it are two steps, and the page
  can change between them. Chrome holds a command sent to a frame whose navigation is paused and
  runs it in the next document: a client that floods `Runtime.evaluate` while its page navigates
  away got 5 to 39 results from the other site per run, through the tab and through a cross-site
  frame. So the extension holds its own `Fetch` guard on each tab's and each child frame's document
  requests, and nothing leaves while it can still be driven:
  - It sends each top-level request to ssoxy-webtools while that client guards the tab
    (`Fetch.enable`), and still fails one off the allowed sites that the client continues.
  - `Fetch.disable` lets the tab go (an action's hand-off, a tab held for the user). The next
    top-level request frees the tab: from then on only `Target.getTargetInfo` and `Page.navigate`
    to an allowed site work in it. If a command is still in flight at that moment, the request
    fails instead, so the command can't land on the other site. An action's hand-off only listens
    for events, so nothing is in flight then.
  - A frame on an allowed site can't navigate off the allowed sites while the tab is driven. The
    guard reads frame addresses from `Page` events, not from the frame, whose commands hang while
    its request is paused.
  - Some pages come without a request the guard sees (measured with a guard that fails every
    request it sees):

    | Way to the other site | Without more | What the relay does | Then |
    |---|---|---|---|
    | Its service worker answers the page | Lands, no request paused | `Network.enable` and `Network.setBypassServiceWorker` on the tab and each frame (without `Network.enable` the bypass does nothing) | Paused and failed |
    | Back to it, from the back/forward cache | Lands, no request paused, none sent | `Page.resetNavigationHistory` when it drives a tab and at each top-level page's `DOMContentLoaded` (at `frameNavigated` the new page isn't in the history yet, and the reset kept the old one) | Nothing to go back to: 5 of 5 stayed, through the relay (0 of 5 without) |
    | `about:blank` with its origin | No request | Nothing runs on an empty page | Refused |
    | A `blob:` page of it | Chrome refuses it, top-level and in a frame | | |
    | Speculation rules (prefetch, prerender) of a same-site host | Nothing preloaded under the guard (http, headless Chrome 158); the navigation went through the guard | | Failed |

  - Every `Runtime.evaluate` checks its page itself before it runs: the relay puts
    `if (location.origin !== "<the origin it checked>") throw …` in front of the script. `location`
    is the one thing a page can't replace, and a page's origin never changes, so a script that
    lands in another page stops there whatever way the page changed. A click has no such check:
    one in flight lands wherever the page went. The guards above leave that only to a page that
    goes back before it finishes parsing, in a tab a click opened on a site the user didn't allow.
  - `Fetch.continueRequest` and `Fetch.failRequest` take only a request the relay passed on to
    ssoxy-webtools: the ids are guessable (`interception-job-N.0`), and continuing one the relay
    was about to fail would let the page leave. `Fetch.disable` lets go the requests ssoxy-webtools
    still held, the first of them as the hand-off, so a tab held for the user doesn't hang.
- **Clicks go where the page shows them.** `Input.dispatchMouseEvent` is checked against the tab's
  top page only. A point over a cross-site frame clicks in that frame, as the user's click would:
  a sign-in or payment button of a site the user didn't allow, in a frame of one they did. What
  the click does there stays in that frame or opens a page, and neither can be driven. ssoxy-webtools
  hit-tests every click it sends (#91), so it doesn't aim at such a frame; the relay doesn't
  check that a client does.
- **The methods actions use, with the fields they use.** `Page.navigate` (`url`),
  `Page.createIsolatedWorld` (`frameId`, `worldName`), `Runtime.evaluate` (`expression`,
  `returnByValue`, `awaitPromise`, and a `contextId` from a world the relay made on that session),
  `DOM.describeNode` (`objectId`), `Input.dispatchMouseEvent`, `Emulation.setFocusEmulationEnabled`
  and `Fetch.*` in a tab. At browser level, the `Target` methods above; their target infos carry
  no titles. Every other method and field is dropped or refused, `Network.*`, `Storage.*` and
  `DOM.describeNode`'s `pierce` among them. `crates/extension/tests/relay.rs` checks it in
  Chrome: an `HttpOnly` cookie of a site the user didn't allow stays out of reach by every cookie
  method, at browser level and in the tab, and through that site's frame, its address and the
  user's own tab, and from the empty window that site's frame opens. Allowing
  `Network.getAllCookies` in `relay.js`, or the empty page, makes the test fail. A second test
  floods commands while the page leaves (by script, after a hand-off, from an allowed frame, to a
  page the other site's service worker answers) and request ids it guesses, and fails if a
  command lands on the other site, or the tab does where it may not. Taking out the empty-page
  refusal, the service-worker bypass or the request-id check makes one of the two fail; the check
  in each script stands behind the guards, and taken out with the bypass it lets the flood's
  commands run on the service worker's page.
- **Cancel** on the bar ends every connection with "the browser's "started debugging this browser"
  bar was cancelled, so the ssoxy extension stopped driving the browser. Run it again to go on." The
  Mux fails each waiting and later call with it (`Stop::Ended`).

ssoxy-webtools tries the relay first for the user's browser and falls back to remote debugging
when the host doesn't listen or the extension can't drive the browser (ssoxy, or an older version).
`Target.createBrowserContext` is refused, so an isolated page loads in ssoxy's own profile while
the relay drives the user's browser. A site the user didn't allow in the extension fails over the
relay with "may not drive", even where remote debugging is on: ssoxy-webtools doesn't fall back,
and the docs say to allow the site in the popup. The companion needs Chrome 125
(`minimum_chrome_version`), the first with `chrome.debugger`'s child sessions (`sessionId`).

### Measured

WSL, Chrome for Testing 159.0.8154.6, a throwaway profile with the host registered only in its own
`NativeMessagingHosts` folder, and a client on the host's socket. 100 runs each:

| Path | Median | p90 |
|---|---|---|
| `Runtime.evaluate` through the relay (client, socket, host, native messaging, extension, `chrome.debugger`) | 2.6 ms | 2.9 ms |
| The same in the extension, without native messaging (Windows, Chrome 158) | 0.8 ms | |
| `chrome.debugger.sendCommand` alone | 0.3 ms | |

A click is about eight commands, 30 ms through the relay, apart from what a hidden tab adds below.
Opening a tab and attaching took 40 to 140 ms.

Headed, on a private Xvfb display, the bar reads ""ssoxy actions" started debugging this browser"
with a Cancel button. It shows on the user's active tab, not only on the driven one, and stacks
behind other bars ("+1"). Clicking Cancel ended the client's connection with the message above.

### Hidden tabs

A background tab is hidden, and a browser with windows doesn't draw it. Headed Chrome 159 on Xvfb,
plain DevTools, a page with a button:

| Tab | `visibilityState` | Animation frames/s | `mouseMoved` | Click landed |
|---|---|---|---|---|
| Background tab (`createTarget {background}`) | hidden | 0 | 5003 ms | no |
| The same with `Page.startScreencast` | hidden | 0 | 5003 ms | no |
| A window of its own, unfocused (`newWindow`) | visible | 60 | 17 ms | yes |
| Background tab with `Emulation.setFocusEmulationEnabled`, through the relay | visible | | 1002 ms | yes |

Headless Chrome lands the click in the background tab, after the same 5 s on `mouseMoved`. A
window of its own works but opens a window on the user's desktop, and `Target.activateTarget`
puts the user's tab behind. Focus emulation, which Playwright uses for the same problem, makes the
background tab visible to its page while the user's tab stays in front. The agent-actions lab got
5 of 5 clicks with it and 0 of 5 without, and the remote-debugging path adopted it (#91). Its cost:
the hidden tab's timers still fire about once a second, so `mouseMoved` waits for the next one.

So the relay turns focus emulation on in every tab it drives: the tabs it opens and the tabs a
click in them opens. `newWindow` still works when a client asks for it.

## What the guards keep and lose

| | Remote debugging (today) | Companion extension |
|---|---|---|
| The user confirms each run (elicitation, dialog or terminal) | In ssoxy-webtools | Same, unchanged |
| Origins, purchase guard, `zero` total, isolated-world clicks with hit test | In ssoxy-webtools | Same, unchanged: every method they use is allowed |
| The fence: `Fetch` stops a top-level request off the origins before it goes out | Yes | Yes, measured above |
| A cross-site frame (Epic's checkout) | `attachToTarget` | A `setAutoAttach` child session, measured above |
| A tab a click opens | Its first load goes out before ssoxy attaches | Same |
| What a DevTools client can reach | The whole browser: every tab, every cookie (`Storage.getCookies`) | Only ssoxy's tabs on sites the user allowed, and only the methods above |
| Consent | "Allow remote debugging?" each time ssoxy-webtools connects | Once, at install; then the bar on every tab while ssoxy drives one, with Cancel as a kill switch |
| Private contexts (isolated reads) | `Target.createBrowserContext` | Refused: isolated pages load in ssoxy's own profile |
| A driven page opens another site (a click, `window.open`) | Reachable like any tab | The new tab loads with the user's cookies, as when the user clicks; the relay reads only its address. An action's hand-off to a store needs this |
| Who can drive it | Any program the user runs, once they click Allow | Any program the user runs that reaches the host's pipe (owner-checked, ADR 0002), without a click |

The last row is the real loss. Today a program running as the user gets the browser only if the
user clicks Allow. With the companion it can drive ssoxy's tabs on the allowed sites without
asking. The same program can already read those sites' pages and cookies through the main
extension's pipe and replay them, so the step from reading to clicking is small, and the bar
shows that it happens. Such a program can also rewrite `relay.js`, since the unpacked folder
(`%LOCALAPPDATA%\ssoxy\extension-actions`) is the user's to write, and Chrome loads the change on
its next start. The bound then is only what `debugger` allows. The same is true of the main
extension's unpacked folder today; store installs aren't writable this way. Payment safety doesn't change: a recipe can't pay because ssoxy-webtools
refuses the click, and the browser never enforced that.

## Consequences

- Not in v0.9.0. The companion is a new listing, so it doesn't touch the main extension's
  review or its users.
- `ssoxy-extension install --actions` writes the companion's folder; every install allows both
  IDs.
- Actions through the companion show a browser bar on every tab while they run. ssoxy says so
  where it tells the user to install it.
- Edge supports the API; Brave, and how the bar looks in each browser, are untested.
- Still to do: the companion's own store listings, the policy checks for its ID
  (`ExtensionSettings`, allow and block lists name only ssoxy's), and its tabs in the ssoxy tab
  group.
