# ADR 0020: Drive the user's browser through a companion extension's `chrome.debugger`

Status: proposed (2026-12-04)

## Context

Actions (ADR 0019) and the reads that need the user's own browser drive it over the DevTools
protocol (`Via::User` in `crates/webtools/src/browser.rs`). To get there the user turns on
remote debugging at `chrome://inspect/#remote-debugging`, and the browser asks "Allow remote
debugging?" each time ssoxy-webtools connects. Claude in Chrome needs neither: its extension
holds the `debugger` permission and drives the tabs it opens with
[`chrome.debugger`](https://developer.chrome.com/docs/extensions/reference/api/debugger). ssoxy
already has an extension in the user's browser and a native messaging channel to it (ADR 0002),
so the same channel could carry DevTools commands.

### What ssoxy-webtools sends today

Every DevTools method in `crates/webtools/src/` on `development/more-actions`:

| Where | Methods |
|---|---|
| Browser level | `Target.createTarget` (a background tab), `Target.attachToTarget` (the tab, a cross-site frame, a tab a click opened), `Target.setDiscoverTargets` and `Target.targetCreated` (to follow that tab), `Target.getTargetInfo`, `Target.activateTarget`, `Target.closeTarget`, `Target.createBrowserContext` and `disposeBrowserContext` (isolated reads), `Browser.getVersion`, `Storage.setCookies` (ssoxy's own profile) |
| In a tab | `Page.navigate`, `Page.createIsolatedWorld`, `Runtime.evaluate`, `DOM.describeNode`, `Input.dispatchMouseEvent`, `Fetch.enable`, `Fetch.disable`, `Fetch.requestPaused`, `Fetch.continueRequest`, `Fetch.failRequest` |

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
| B. A companion extension, "ssoxy actions" | Installs a second extension | Infobar on every tab | Only on the companion | A second listing in each store; the main one is untouched | The same relay, a second manifest from the same folder, a second host name and endpoint |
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

## How it would work (B)

- **The extension enforces the bound, not ssoxy-webtools.** It attaches only to tabs it made for
  ssoxy, only while their address is on a site the user allowed in the popup (the same
  `permissions.contains` check reads use), and forwards only the methods actions use:
  `Page.navigate`, `Page.createIsolatedWorld`, `Runtime.evaluate`, `DOM.describeNode`,
  `Input.dispatchMouseEvent`, `Fetch.enable`, `Fetch.disable`, `Fetch.continueRequest`,
  `Fetch.failRequest` and `Target.setAutoAttach`, and their events. It refuses everything else,
  `Network.*` and `Storage.*` first, so the debugger reaches no cookie the user didn't allow.
- **Tabs come from the tabs API.** `Target.createTarget` and the `attachToTarget` after it become
  `tabs.create` plus `debugger.attach`, in the ssoxy tab group; `setDiscoverTargets` becomes
  `tabs.onCreated` with `openerTabId`; `activateTarget` and `closeTarget` become `tabs.update`
  and `tabs.remove`. A cross-site frame is reached through `setAutoAttach`'s child session.
- **Isolated reads stay where they are.** `Target.createBrowserContext` is not allowed, so a read
  that must not carry the user's session keeps using ssoxy's own profile.
- **Hand-off.** At an action's `expect: away` hand-off (Méliuz to the store) the extension
  detaches and lets the tab go, as `Tab::keep` does today.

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
| Who can drive it | Any program the user runs, once they click Allow | Any program the user runs that reaches the host's pipe (owner-checked, ADR 0002), without a click |

The last row is the real loss. Today a program running as the user gets the browser only if the
user clicks Allow. With the companion it can drive ssoxy's tabs on the allowed sites without
asking. The same program can already read those sites' pages and cookies through the main
extension's pipe and replay them, so the step from reading to clicking is small, and the bar
shows that it happens. Payment safety doesn't change: a recipe can't pay because ssoxy-webtools
refuses the click, and the browser never enforced that.

## Consequences

- Not in v0.9.0. The companion is a new listing, so it doesn't touch the main extension's
  review or its users.
- `ssoxy-extension install` learns to register the companion's host and write its folder.
- Actions through the companion show a browser bar on every tab while they run. ssoxy says so
  where it tells the user to install it.
- Edge supports the API; Brave, and how the bar looks in each browser, are untested.
- To measure while building: the native messaging round trip per command (a click is about ten
  of them), and that Cancel on the bar ends a run cleanly.
