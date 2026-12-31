# ADR 0061: The extension opens its popup when ssoxy waits for an Allow

Status: accepted (2026-12-12). The badge, the click and the popup opening by itself were tried in
Brave; Chrome and Edge were not, see "Tried in Brave" and "Not measured". Amended by
[ADR 0103](0103-two-clicks-to-allow.md) (2026-12-31): a wait that tells the user brings the browser
forward for the popup. Builds on [ADR 0049](0049-wait-for-the-allow.md), which left
`chrome.action.openPopup()` out "until someone measures it", on
[ADR 0030](0030-extension-loads-every-page.md) and [ADR 0040](0040-one-allow-list.md) (the
extension's per-site permission is the gate no agent can open), on
[ADR 0036](0036-extension-protocol-v2.md) and [ADR 0029](0029-cheap-to-maintain.md) (the binary and
the extension update apart) and on [ADR 0047](0047-no-public-suffix-in-allow.md).

## Context

A research session on Gmail, Calendar and Tasks got `site_not_allowed` three times in a row. The
user had run `ssoxy allow add <host>`, and the extension still refused: its permission is a
separate gate. The fix was a trip to the browser: find the ssoxy icon (it starts under the puzzle
piece), click it, click Allow. ADR 0049 already lists the refused hosts in the popup and makes the
call wait, and the binary tells the user with a card and a line, but the card can't open the
popup, and nothing on the browser says that something waits.

The goal is to make the approval as easy as possible without opening the gate: the grant stays the
user's own click, since `chrome.permissions.request` needs a user gesture and the browser asks once
more itself. No agent, tool or command can set it.

## Decision

1. **Every refusal marks the icon.** When the extension answers `site_not_allowed`, the icon's badge
   shows how many sites asked (the length of ADR 0049's list), and its tooltip says so. It is silent
   and passive, and goes when the list is empty (a site allowed, or a request a day old; the
   minute alarm looks).
2. **The popup opens by itself when ssoxy says it may.** The request carries `"prompt": true`, the
   extension calls `chrome.action.openPopup()`, and the popup lists the requests first, each with
   Allow. It opens at most **once in five minutes**, whatever the host (ssoxy waits five minutes for
   a click, so each wait gets one, and the popup lists every request), and again right after the
   user allows a site: a grant is an answer, and Gmail, then Calendar, then Tasks should not leave
   the second and third to the badge. The time is written before the attempt, because the popup it
   opens reads it as it loads, and removed when the browser refuses, so requests that come together
   try once and a refused attempt is tried again at the next poll. (Removed, not put back: an
   earlier mark is older than the five minutes, or no attempt would have been made, so it limits
   nothing, and removing can't undo the reset of a grant that came while the browser was
   answering.) A popup the user ignores or closes keeps the five minutes.
3. **When the browser refuses, nothing else happens.** That is the usual case while the user is in
   another program (see the evidence), and then the badge, ssoxy's own card and the notification
   of ADR 0049 are the signal. The extension adds no notification of its own.
4. **The popup is safe to open under someone typing.** The page starts `inert` (`popup.html`), so
   nothing depends on how soon the worker's mark is read. When ssoxy opened it (the time is in
   `storage.session`, `popup:`), it is let go after 700 ms, so a key pressed as the popup appears
   can't click Allow, or Remove, or anything; otherwise at once, as it is when the mark can't be
   read. The popup lists the requests above the connection state.
5. **One click for a few sites.** With two to five distinct patterns in the list, the popup also
   offers **Allow all N sites**: one gesture, one `permissions.request` with the patterns the rows
   say they allow, and the browser's one prompt names them all. A row for a host under a parent
   domain says "Allows *.example.org", as it does for its own Allow; the label counts distinct
   patterns, not rows. It never offers a pattern a row doesn't show, and never a wider one (below).
   It is a plain button under the rows, not the primary one, and **not offered above five**: the
   list holds up to twenty hosts that any process able to run ssoxy can add, and a flood of them
   is not to be swept in with one click. Above five the user allows rows one by one, each with its
   own question of the browser. Five covers a research session over a few services (Gmail,
   Calendar, Tasks, Drive, Docs). What bounds the click otherwise is that the user sees every row
   above it, that the label counts what it allows, and that the browser's prompt, whose default
   button is Deny, names the origins.
6. **The extension says why.** Whether the popup opened by itself is the question a user can't
   answer from the outside: the browser decides, and a refusal shows nothing. So `nudge` keeps the
   last eight things it decided in `storage.session` (`diag:`), and the popup shows them under
   **Diagnostics** at the bottom, in a closed `<details>`: "popup opened", "popup refused by the
   browser: <the browser's own words>", "no popup: one opened less than five minutes ago", "badge
   only: ssoxy didn't ask for the popup". A repeat of the last line is counted, not added (the
   worker tries at every two-second poll). It holds no site name and no address, and it is kept in
   memory only, so a user can paste it into an issue without looking at it first. The popup reads
   it as it loads, so one the extension opened itself lists what came before its own opening
   ("popup opened" is written once the browser has answered). Nothing is
   written to the console or to `log.jsonl`: the service worker's console is behind
   `brave://inspect` and is gone when the worker stops, and the binary can't see the browser's
   answer.

### Who may trigger it

The binary says it, in a new optional field of the `cookies`, `read` and `act` requests: `prompt`.
It is `true` when dialogs are on (`ask::on()`: `--ask` is not `never`, and under `--ask auto` `CI` is not set, the
entry point started them) and ssoxy may open things on the desktop (`--no-open` and `SSOXY_NO_OPEN`
are not set: the rule of AGENTS.md for tests and agents). Otherwise the field is not sent. The
extension opens the popup **only** for `prompt: true`, and the host, which rebuilds each request,
passes `prompt: true` on and nothing else.

So there are no new message types and the protocol stays 2 (ADR 0036): a new ssoxy with an old
extension has its field ignored (nothing changes),
and an old ssoxy with a new extension never sends it (badge only, no popup, since the user may
have said `--ask never` and an old ssoxy can't say it). `ssoxy setup`, `ssoxy cookies` and the
dashboard never start dialogs, so checking a config or listing cookie names shows the badge and
opens no popup.

**`ssoxy web`, `run` and `request` prompt and wait; `mcp` prompts and answers each request with the click to make:** `run` and `request` first stopped at once with `site_not_allowed`, and wait since [ADR 0049](0049-wait-for-the-allow.md)'s amendment of 2026-12-14. One might expect the request kind
(`cookies` from a command that passed `allow`, against `read` and `act` from `ssoxy web`, which
reads no `allow`) to tell whether the user agreed on ssoxy's side. It does not: ADR 0040 says an
agent with a shell can run `ssoxy allow add <host>` and then `ssoxy request`, so a `cookies`
request is no more the user's than a `read`. Both are "any program that can run ssoxy", the cost
ADR 0049 already accepted for the list. What bounds it:

- Nothing is allowed without the user's click in the popup and the browser's own prompt after it.
- The popup opens only while the user is in the browser's window (below), never over another
  program, and at most once in five minutes. The worst a hostile agent does is a popup naming the
  hosts it chose, twelve times an hour, to a user who may then click Allow on a host they know.
  That is what the notification of ADR 0049 asks for already.
- `--ask never` and `SSOXY_NO_OPEN` turn it off, and `CI` does under `--ask auto`, so scripts,
  tests and CI never open one. `--notify never` does not: it turns ssoxy's notification cards
  off, and the popup is the extension's own, a dialog of the kind `--ask` governs.

Rejected: **`web` shows the badge only.** It keeps an agent from opening a popup for a host the
user never named, but that is not a boundary (the same agent names it with `allow add`), and it
leaves the case that started this, a research session in `ssoxy web`, with the trip to the browser.

### What it adds to the store review

Nothing in the manifest: `action.openPopup`, `setBadgeText`, `setBadgeBackgroundColor` and
`setTitle` need no permission beyond the `action` key the extension already has. No `debugger`, no
content script, no new host permission, no network request, `version` stays `0.0.1`, and
`minimum_chrome_version` stays 119 (below). A reviewer sees about 140 lines of JavaScript
added (about 90 of them code, the rest comments): `nudge()` and its notes in `wanted.js`, four
calls in `background.js`, and the popup's hold, button and Diagnostics, plus one rule in the
stylesheet and a moved section in `popup.html`.

## Evidence

### `chrome.action.openPopup()`

Read on 2026-12-12; nothing here was run in a browser.

| Question | Answer | Source |
|---|---|---|
| Which versions? | Policy-installed extensions only in Chrome 118 to 126; every extension from 127 (stable 2024-07-23). Before 127 a call from a normal extension finds no `openPopup` and throws. | [reference](https://developer.chrome.com/docs/extensions/reference/api/action#method-openPopup), [What's new, Chrome 127](https://developer.chrome.com/docs/extensions/whats-new), [commit f2a0df49](https://chromium.googlesource.com/chromium/src/+/f2a0df499ac990fc92dba0019aec696339cf0beb) removing the channel restriction |
| Does it need a user gesture? | No. `ActionOpenPopupFunction::Run` checks the arguments, the window, and the popup; it never looks at a gesture. The Chrome team said the 127 launch is "without a user gesture requirement". The standards table has Chrome 143 and Firefox 149 on release as "Requires user gesture: no". | [`extension_action_api.cc`](https://github.com/chromium/chromium/blob/main/chrome/browser/extensions/api/extension_action/extension_action_api.cc), [chrome-extensions-samples#982](https://github.com/GoogleChrome/chrome-extensions-samples/issues/982), [w3c/webextensions#160](https://github.com/w3c/webextensions/issues/160) |
| Does it need a focused window? | Yes. With no `windowId` it takes the last active browser window of the profile (`FindActiveBrowserWindow`, which returns none unless `browser->GetWindow()->IsActive()`) and rejects with "Could not find an active browser window." A browser in the background, or a minimized window, is not active: the call is rejected, nothing is shown and focus is not taken. It cannot raise the browser. ("Cannot show popup for an inactive window", the other message, is for a call that names a `windowId`.) | same source, read at `main` (M161) on 2026-12-12; the table of #160 (minimized and hidden windows reject) |
| Other refusals | A popup already open (the extension's or another's) or another failure: "Failed to show popup either because there is an existing popup or another error occurred."; the active tab must have a popup: "Extension does not have a popup on the active tab."; a window with no toolbar: "Browser window has no toolbar." The API reveals an icon hidden in the extensions menu and opens the popup there. | same |
| Firefox | `action.openPopup()` needs no user action from Firefox 149 (2026-01-20 table of #160). ssoxy's extension runs only in Chromium browsers (ADR 0027), so it matters only if that changes. | #160 |
| Brave, Edge | Not found written down. Both build the toolbar from Chromium's `ExtensionsContainer`, which the call goes through, so the same is expected. Brave: see "Tried in Brave". Edge: **not measured.** | |

So the popup opens exactly when the user is already looking at the browser, the moment it costs
least, and never otherwise: a refused call costs a few storage operations at each two-second poll
and shows nothing but a line under Diagnostics. When the user comes back to the browser during a
wait, the next poll opens it. That is why the time is marked only on success.

`chrome.windows.update({focused: true})` would let the call succeed from the background. It needs no
gesture either, and it would take the user's focus on an agent's say. Rejected, as a notification
of the extension's own is: `notifications` is a new permission, and ssoxy's card already
notifies. Raising `minimum_chrome_version` to 127 is not needed: the call is in a `try`, and a
missing method is a refusal like any other.

### One click, and never a wider grant

ADR 0047's list made three `*.googleapis.com` hosts three requests. A parent domain would be one
click, but the extension can't offer it. Run against the real `suffixes.js` and `scopes.js`:

```text
scopes("tasks.googleapis.com")   -> ["tasks.googleapis.com"]
scopes("mail.google.com")        -> ["mail.google.com", "*.google.com"]
wide("*://*.googleapis.com/*")   -> true
```

`googleapis.com` has public suffixes under it, so `*.googleapis.com` is a wide pattern: the
extension never asks for one and never counts one. For hosts of a registrable domain that has none
(`*.google.com`) the popup already offers the parent, from the session scope the request carries
(`grant()` in `background.js`, ADR 0049). For the rest, **Allow all N sites** is the one click,
without widening anything: it allows the patterns the rows show and nothing else, so an agent can't steer a
click to a broad pattern by naming hosts. Rejected: offering `*.<registrable domain>` whenever two
listed hosts share one, which grants every sibling host for a click about two.

The click is not the whole gate and the ADR doesn't claim it is: the popup's Allow is the gesture
`permissions.request` needs, and the browser then shows its own prompt for the host, which a user
answers once more. That is ADR 0049's "the popup may close for the browser's prompt".

### What the tests cover

- `crates/extension/tests/wanted.mjs` (node, no browser) runs the real `wanted.js` against a fake
  `chrome.action`: the badge and title follow the list; the popup opens once in five minutes for
  many hosts and many requests at once, and again after a grant; a refusal leaves no mark, is tried
  again, and is not undone by a grant that came meanwhile; a missing `openPopup` is a refusal; each
  of these leaves its line under Diagnostics (the last eight are kept), and a refresh of the badge
  writes none.
- `crates/extension/tests/act.rs` drives the real service worker: a refusal with `prompt: true`
  tries the popup and one without gets the badge only, and the badge counts the site.
- The host test passes `prompt: true` on and nothing else. `prompts` in `lib.rs` is tested for the
  four combinations of dialogs and `--no-open`. The end-to-end tests check that a run sends no
  `prompt` under `--ask never` with `--no-open`, under `--no-open` alone and under `SSOXY_NO_OPEN`
  alone. `--ask never` alone and the positive case are not run end to end: with ssoxy free to open
  things they could open a window on a developer's desktop, which AGENTS.md rules out.
- `popup.rs` checks the buttons of the list (two patterns: two Allow and "Allow all 2 sites"; one:
  no "Allow all"; five: the button; six: none), that "Allow all" grants the patterns of three rows,
  that the page is inert after ssoxy opened it and not when the user did, and the Diagnostics
  section. It runs in CI only and was not run here.

### Tried in Brave

On 2026-12-12 this branch's extension ran in Brave (1.101.63, Chromium 159, Windows 11) with a
debug build of ssoxy as its native host, and `ssoxy web fetch` went to sites the extension didn't
allow (`example.org`, `example.com`, `example.net`, `iana.org`; `--browser brave --notify never`),
in two rounds.

| Seen | Result |
|---|---|
| A refusal marks the icon | Yes: a yellow badge came up on the ssoxy icon (whether it showed a number wasn't noted). |
| Allow in the popup, then the browser's own question | Yes, two clicks as above; ssoxy went on by itself and printed the page. The browser's question has Deny as its default button. |
| The popup opened by itself | **No**, in either of these two rounds. In the first the command started right after an answer in another application, so Brave was probably visible but not the active window, which the browser's own check refuses. In the second a screenshot taken while the command waited, with Brave in front, shows the badge and no popup; that is no measurement, since taking it may have taken the window's focus, and nothing showed whether `prompt: true` had arrived. Diagnostics answers that question. |
| The popup, opened from the badge | Showed the word `false` under the list when one pattern was listed: `replaceChildren(false)` draws a `false`. Fixed, and `popup.rs` looks for it. |
| ssoxy's card | Came up despite `--notify never`, and its `Open browser` button opened the system's default browser, not the one the extension runs in. Neither is part of this change. |

A third round (`www.iana.org`, then `www.w3.org`; with the Diagnostics section) tried the case this ADR
is for:

| Seen | Result |
|---|---|
| The popup opened by itself, with Brave as the active window | **Yes.** Diagnostics read "popup opened", and then "no popup: one opened less than five minutes ago (x3)" for the polls that followed. Allow in the popup, then the browser's question, and ssoxy went on. |
| Brave not the active window | Refused: "popup refused by the browser: Could not find an active browser window. (x4)", one per two-second poll, as the Chromium source says. It opened a moment after Brave was brought to the front, at a later poll, and the user allowed the site from it. |
| A grant clears the five minutes | The second request came two and a half minutes after the first popup, and after the user allowed the first site. It was tried at once, not held back. |

### Not measured

- **`openPopup` in Chrome and in Edge** (Brave is tried above), whether the popup takes keyboard
  focus (the 700 ms hold assumes it may), and what the hold looks like.
- How the browser draws its prompt for five origins at once ("Allow all").
- Whether a popup the user dismisses should hold its next opening back by more than the five
  minutes. It does not.

## Consequences

- With the browser in front, a refused site shows the popup with the site and one Allow, and the
  call goes on by itself (ADR 0049). With the browser behind another window it shows a badge on the
  icon, and the card that ssoxy shows.
- The extension update waits for a store review (about 140 lines, no permission). Until then a new
  ssoxy with the store's extension behaves as before, and the new extension with an older ssoxy
  shows the badge only.
- `prompt` is the first request field the host passes on that is not part of the request. A next
  one needs its own line there; a reviewer can see it.
- A popup that doesn't open by itself can now be explained from the popup: the Diagnostics lines
  name the cause, so nobody needs a debug build or `brave://inspect` to find it. The same habit
  would serve the rest of the extension (a refused `read`, a failed `act`): one line each, no site
  names, kept in memory, shown where the user already looks. That is its own change.
