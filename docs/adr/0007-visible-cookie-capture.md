# ADR 0007: Copy the session on screen through the browser's own DevTools

Status: proposed (2026-12-01). Ships as the experimental `ssoxy-capture` binary, for Windows and
macOS.

## Context

`ssoxy-ui` (ADR 0006) shows that ssoxy can work through the browser's visible UI: it types into the
address bar and reads the body back off the clipboard. But it hands back a response body, not
cookies, so it can only GET, one request at a time. The cookie-store method (`ssoxy-cookies`) proxies
everything, but it gets there by decrypting the browser's cookie database in the background, which
the owner calls stealing cookies without consent.

The goal is a method in between: obtain the session cookies through a browser action the user can see
on screen, then replay them through core's normal `CookieReplayUpstream`, so every method, header and
body is proxied.

Two facts constrain the design:

- Chrome does not expose rendered content to UI Automation. ADR 0006 measured it for pages, and this
  work measured it for DevTools too (below): under the browser window, UIA shows the frame, the window
  title and Chrome's own menus, but no page or DevTools content. Whatever this method reads has to come
  through the window title, a native menu or the clipboard.
- Session cookies are `HttpOnly` almost everywhere, and page script cannot see `HttpOnly` cookies:
  `document.cookie` and the Cookie Store API leave them out by design (MDN). A method that reads
  cookies from inside the page silently loses the one cookie that matters.

## The candidates

Three approaches were proposed: (A) a visible one-time capture in the browser, (B) DevTools' "Copy as
cURL" read off the clipboard, (C) a loopback endpoint that reflects the request's `Cookie` header. A
covers several concrete surfaces, so each is listed. Each is judged on whether it gets `HttpOnly`
cookies, whether it is robust, and whether it is a visible action in the user's own browser.

| Candidate | HttpOnly cookies | Robust | Visible, in the user's browser |
|---|---|---|---|
| A, page script: `document.cookie`, Cookie Store API, a `javascript:` URL or bookmarklet | no, excluded by design | yes | yes |
| A, the browser's settings or Page Info cookie viewer | gone from Chrome | n/a | n/a |
| A, DevTools Application panel cookie table | yes | no: values are copied one cell at a time, and DevTools content is not on UIA | yes |
| A, DevTools Network panel, copy or save as HAR | no by default: the HAR is sanitized | n/a | yes |
| A, `chrome://net-export` with "Include cookies and credentials" | yes | writes every site's cookies to a file on disk | yes |
| B, DevTools Network panel, "Copy as cURL" | yes, measured | yes, with the guards below | yes |
| B, DevTools "Copy as fetch" | no: it writes `credentials: "include"` instead of the header | n/a | yes |
| C, reflect the `Cookie` header off a loopback endpoint | no: the browser never sends the site's cookies to `127.0.0.1` | n/a | n/a |
| Run the browser through a local HTTP proxy | only by installing a root CA and intercepting TLS | n/a | no |

Why the others fail:

- Page script. `HttpOnly` blocks script access, not the cookie being sent. That is why ADR 0006 can
  fetch a body through the address bar, and also why no page-side trick can read the session cookie.
- Settings and Page Info. Chrome removed the per-cookie viewer from `chrome://settings` in M97 and said
  the next step was removing it from Page Info, to keep all granular cookie controls in DevTools
  (Chromium blog, 2021). DevTools is the only browser UI left that shows cookie values.
- HAR. The Network panel's HAR export is sanitized and leaves out `Cookie`, `Set-Cookie` and
  `Authorization`. The menu Chrome 158 shows has only "Copy all as HAR (sanitized)"; the unsanitized
  one appears after turning on a separate "Allow to generate HAR with sensitive data" setting.
- `chrome://net-export` logs all of the browser's traffic, for every site, and with the cookie option
  on it writes those cookies to a log file. That breaks ssoxy's rule that cookie values never reach
  disk, and captures far more than one site.
- Copy as fetch. DevTools' browser-flavoured `fetch` drops the cookie header and sets
  `credentials: "include"`, relying on the browser to add cookies when the snippet runs. It carries no
  cookie values.
- Loopback reflection (C). A browser sends a cookie only to the host or domain it was set for
  (RFC 6265, section 5.4). Session cookies are usually host-only, often `__Host-` prefixed, and
  `Secure`. Reaching them from a local endpoint would take a hosts-file entry for the site's own name
  plus a certificate for that name the browser trusts, which is interception.

## Decision

Use B: DevTools' "Copy as cURL (bash)" on the request the browser just made to the site, driven on
screen, read off the clipboard, and replayed by core.

DevTools builds that command from the request headers the network stack actually sent
(`NetworkLogView.generateCurlCommand` walks `request.requestHeaders()`), and current DevTools puts the
`Cookie` header in a `-b` argument. Those are the real headers, so `HttpOnly` cookies are in it: the
page could never read them, but the request carries them and DevTools shows the request. The VM run
confirmed it: the copied command for the test page carried `-b 'sid=…; keep=…'`, where `sid` is
`HttpOnly`. The one known way to get a copy without cookies is provisional headers, for a request
served from cache or started before DevTools was attached; reloading with DevTools open avoids that.

It is still DevTools underneath, like `ssoxy-devtools`, but it reaches DevTools a different way: the
browser's own F12 window, in process, which the user watches. That matters on Chrome 136 and later,
where an external DevTools-protocol client cannot attach to the default profile at all (ADR 0006).
F12 is not affected. Both are blocked when an administrator sets `DeveloperToolsAvailability` to 2,
and this method then stops with an error that says so.

The name is `ssoxy-capture`, not `ssoxy-ui-cookies`: mise's `matching` option is a substring test, so
`ssoxy-ui-cookies-*` assets would also match `matching=ssoxy-ui` and break that install (mise docs).

## How it drives the browser

Each step below was measured on Chrome 158 in the e2e VM.

```mermaid
sequenceDiagram
    participant You as You, watching
    participant ssoxy
    participant Browser as Your browser window
    participant DevTools as DevTools (F12)
    participant Site as The site

    ssoxy->>Browser: Ctrl+L, type the capture URL, Enter
    Browser->>Site: GET with your cookies
    ssoxy->>DevTools: F12, then Ctrl+Shift+P "Show Network"
    ssoxy->>DevTools: Shift+F5, hard reload with DevTools recording
    Browser->>Site: GET again, recorded with the real headers
    ssoxy->>DevTools: Right-click down the Name column until a row's menu opens
    ssoxy->>DevTools: Copy, then "Copy as cURL (bash)", both found by name on UIA
    ssoxy->>ssoxy: Read the clipboard, check the site, keep the Cookie header, clear the clipboard
    Note over You,DevTools: Every step happens in a window on your screen
```

1. Get a window ssoxy owns. `--launch` starts the browser. `--attach` checks that the named browser
   is running, then starts it again with `--new-window` (and the running instance's `--user-data-dir`,
   if it is not the default), which hands the request to the running browser and opens a new window
   in it. No key is sent into the user's windows, and the new window is closed afterwards.
2. Ctrl+L, the capture URL, Enter, then wait until the window title moves off the old page and holds.
3. F12. DevTools gets a `Chrome_RenderWidgetHostHWND` child window of its own: a new one in the
   capture window when docked, or in a new top-level "DevTools" window when not. ssoxy looks only in
   those two places, so a widget appearing in another of the user's windows is never taken for it,
   and DevTools appearing at all tells it DevTools is allowed. Docked, the widget spans the whole
   content area with the page inset over it (measured: DevTools 18,97 to 1052,734, page 18,97 to
   497,734), so DevTools is the strip the page leaves uncovered.
4. Ctrl+Shift+P opens DevTools' command menu; "Show Network" and Enter open the Network panel
   wherever DevTools was left.
5. Shift+F5 inside DevTools hard-reloads the inspected page (`inspector-main.hard-reload`), past the
   cache and any service worker, so the request is recorded from its start with the headers actually
   sent. If the capture URL redirected, that is the page it landed on.
6. Find the request row. DevTools content is not on UIA, and the keyboard route does not work: with a
   row selected, Shift+F10 in Chrome 158 opens only the table's menu ("Sort by", "Header options"),
   because DevTools' data grid builds the row menu only when the event targets a row. So ssoxy
   right-clicks down DevTools' Name column, 12 px at a time, and stops at the first native menu whose
   "Copy" item has a submenu. Only request rows have that. A text field's menu has a plain item named
   "Copy Ctrl+C", and the header's menu has no Copy at all. Any other menu is closed with Escape, and
   only when one is open, because Escape with no menu toggles DevTools' console drawer. Before each
   click ssoxy checks that the window under the point is DevTools' own.
7. Expand "Copy" and invoke "Copy as cURL (bash)" through UIA's ExpandCollapse and Invoke patterns.
   Chrome's native menus are on UIA (`MenuItem`, framework "Chrome") even though DevTools' content is
   not. Menu items from any other process are ignored.
8. Read the clipboard. A sentinel put there first catches a copy that did nothing. The command must
   parse as curl. The first row is the reloaded page; if it is on the capture URL's site, its `Cookie`
   header is the capture, and after a same-site redirect (`/` to `/app`) that is still the site's
   session. If it is on another origin, the site sent the browser away, usually to its login page,
   and the capture reports the session as logged out. A same-site request with no cookies is copied
   once more after a second, in case DevTools was still showing provisional headers. The clipboard is
   cleared.
9. Hand the `Cookie` header to core, which prints the cookie names (never values) and replays them.
   On an auth failure core asks for a fresh copy, which runs the same steps again, but never two at
   once and never within a minute of the last one. While the session stays logged out, that is still
   one capture a minute for as long as the tool keeps getting 401s.
10. If there is no session, core opens the login page in the same browser and profile the capture
    reads, not the system default browser, so logging in there is what the next capture sees.

The guards:

| Guard | What it prevents |
|---|---|
| Attach mode opens its window through the browser's own command line and types only into that window | typing a URL into a terminal, a chat window, a web app or one of the user's tabs |
| Every key and click burst re-confirms the capture window is in the foreground; in attach mode a lost foreground stops the capture instead of being taken back | input landing in a window that took focus, or pulling focus from under the user's typing; if DevTools lacked focus, Ctrl+Shift+P opens the print dialog, which takes the foreground and stops the run |
| DevTools must open in the capture window or its own new window before anything is typed into it | typing "Show Network" into the page when DevTools is disabled |
| Each right-click is aimed only where DevTools' window is on top | clicking into an overlay or another app |
| Menu items are acted on only by exact name, only from the browser's process and only inside its untitled popup windows | choosing "Clear browser cookies", touching another app's menu, or a page's own menu (on UIA when a screen reader runs) |
| The copied request must be on the capture URL's site | replaying a login page's cookies, or another site's |
| Clipboard history must be off, or the capture refuses to run | Windows keeping (and syncing) the cookies after ssoxy clears the clipboard |

## What it captures, and what it does not

It captures exactly the `Cookie` header the browser sent to the page the capture URL leads to:
`HttpOnly` and `Secure` cookies, domain cookies set on a parent domain, and partitioned cookies for
that top-level site.
Nothing is decrypted and the cookie store is never opened.

It does not capture:

- Cookies scoped to a path the capture URL is not under. `--capture-url` picks the page, so point it
  at a page under the path the session cookie is scoped to.
- Cookie attributes. The header carries names and values only, so cookies are replayed host-only on
  `/`, without an expiry, and only to the target's origin. When two cookies share a name (scoped to
  different paths), the first, the most specific, is kept. Core's jar still takes `Set-Cookie` from
  responses, so a rotated session is followed.
- Sessions that are not cookies, such as a bearer token held in page script or local storage. No
  cookie method can carry those.
- Anything when the browser sends no cookies, or the site redirects it to another origin: ssoxy then
  stops with a not-logged-in error and opens the login page, rather than starting the command with an
  empty jar.
- Whether the cookies it copied make a session. A site that shows its login page on the same origin
  and still sets a cookie there (a CSRF or consent token) passes both checks, so ssoxy replays
  cookies that log nobody in: the target answers 401, the refresh finds the same cookies, and the
  proxy keeps failing until the minute between captures has passed and the user has logged in. The
  copied header alone cannot tell a session cookie from any other.

It never silently drops the session cookie: the header is what the browser sent, `HttpOnly` included,
and a copy without cookies is treated as not logged in, never as success.

## Limits

- Windows and macOS, and Chromium browsers only. Linux is not built.
- On macOS it needs the Accessibility permission for the app it runs from (`enigo` shows the system
  prompt), and it turns on Chrome's web-content accessibility for the capture, which a screen reader
  would also do; attach mode turns it back off afterwards. macOS has no clipboard history to refuse,
  but Universal Clipboard offers a copy to the user's nearby devices until ssoxy clears it.
- The menu items are found by their English names ("Copy", "Copy as cURL (bash)"). DevTools follows the
  browser's UI language, so a localized DevTools fails with an error that says so.
- It takes the keyboard and mouse for about half a minute at start and again on each refresh (each
  e2e case, browser start included, took about 30 seconds in the VM), much of it the right-click
  scan. Typing or clicking elsewhere meanwhile can break the capture; the
  foreground checks then stop it rather than type into the wrong window.
- After a capture it waits a minute before driving the browser again, so for that minute an expired
  session answers 401 even if you have just logged in. Past that minute, a session that stays logged
  out is captured again, one capture a minute, while the tool keeps getting 401s.
- Attach mode needs `--user-data-dir` when the running browser was started on a profile directory
  other than its default. Without it the browser starts a second instance, which ssoxy notices,
  closes and reports.
- Attach mode opens its window in the browser's last-used profile. If two profiles are logged in to
  the site, it captures whichever was used last; there is no `--profile` option yet.
- On Windows the page's request must be the first row of the Network panel, which it is in DevTools'
  default order. A Network filter or sort the user saved in DevTools can put another row first, and
  then the capture reports the session as logged out or not found. macOS finds the row by name, so
  only a filter that hides it matters there.
- It leaves DevTools set to the Network panel (DevTools remembers the last panel).
- The command passes through the clipboard for a moment. ssoxy refuses to run while clipboard history
  is on and clears the clipboard after reading it, so whatever the user had copied before is gone.
  Any program watching the clipboard during the copy can see the command, as with any copy.
- It depends on DevTools' UI: the command menu entry, the Network panel's Name column on the left,
  native context menus and the "Copy as cURL (bash)" wording. A DevTools redesign can break it, loudly.

## On macOS

The same flow was measured on a hosted macOS runner (macOS 26, Apple silicon, Chrome 158.0.8127.37)
with a scripted probe before the backend was written, and it ports with these differences:

- The keys are Cmd+L, Cmd+Option+I (DevTools), Cmd+Shift+P and Cmd+Shift+R (hard reload). They have
  to go out as real modifier key events: a probe that set Command only as a flag left it held, so the
  URL's letters opened new tabs.
- DevTools content is not on the Accessibility API by default either. Once ssoxy sets
  `AXEnhancedUserInterface` on Chrome, as VoiceOver does, Chrome builds web-content accessibility,
  and DevTools appears as an `AXWebArea` whose `AXURL` starts with `devtools://`, spanning the content
  area with the page's web area inset over it, as on Windows. `AXManualAccessibility` was rejected as
  unsupported.
- Chrome's context menus are AX menus in the app's tree (not direct children of the app). The row
  menu's "Copy" item has the submenu; pressing it and then "Copy as cURL" (no "(bash)" on macOS)
  through `AXPress` put `-b 'sid=sid-7c1f0e; keep=keep-91ad4b'` on the clipboard. Menus that are not
  the row's are closed with `AXCancel`, not Escape.
- The row is not found by clicking. With web-content accessibility on, its Name cell is an
  `AXStaticText` that reads the name DevTools gives the request (the last path segment and query,
  else the host; `name()` in DevTools' NetworkRequest.ts), so ssoxy looks for that text, for the
  capture URL and for the page's URL after a redirect, and asks Chrome to open the element's own
  context menu with `AXShowMenu`. A right-click at the element's AX frame missed on the runner:
  the name read at y=389 while right-clicks at 374 and 398 opened the column header's menu, so the
  AX frame was most likely about 24 px above where DevTools drew the row. The text is looked up again
  right before `AXShowMenu`, because DevTools re-renders a row as its request finishes: an element
  found a moment earlier answered `kAXErrorInvalidUIElement`. The right-click scan stays as the
  fallback when no such text turns up.
- A menu counts as the row's only when "Copy as cURL" is in it. A closed submenu's items are already
  in the AX tree (the column header menu showed its Waterfall submenu's "Latency"), and an Elements
  node's menu also has a "Copy" submenu.
- When no row turns up within 5 seconds of the reload, ssoxy runs "Show Network" and the reload
  again, up to three times. On the runner DevTools sometimes stayed on the Elements panel after the
  command menu (the scan then opened Styles-pane menus), and a reload sometimes left the log empty.
- The front check asks Chrome for `AXFrontmost` and, when that says no, Launch Services
  (`lsappinfo front`). On the runner `AXFrontmost` reported Chrome as not frontmost right after the
  reload, while Launch Services named that same Chrome, pid included, as the app in front; a busy
  browser can miss the one-second AX timeout ssoxy sets.
- In the fallback scan, the click check asks the Accessibility API for the window under the point
  and clicks only when it is DevTools' own. An open menu is in no window, so a right-click never
  lands on one: context-menu items are chosen on right-button release, and a menu that opened late
  would otherwise catch the next click.
- Attach mode finds the running browser with the screen method's process list (libproc), retried for
  3 seconds. On the runner Chrome updated itself mid-run, and the running browser's executable path
  then was gone or pointed at the moved-away old bundle, so a process also counts when its name is
  the app's.

## Verification

- The DevTools mechanics were measured step by step in the e2e VM (Windows 11 LTSC, Chrome
  158.0.8127.89) with a scripted probe and screenshots: F12 docks right, "Show Network" opens the
  panel with the filter box focused, a reload records `login` then `favicon.ico`, Shift+F10 opens only the
  table menu, the right-click scan reached the row menu at the 19th point, and "Copy as cURL (bash)"
  produced `curl --url 'http://127.0.0.1:8765/login' … -b 'sid=sid-7c1f0e; keep=keep-91ad4b' …`.
- The parsing and guard logic is unit-tested: curl parsing (current and older DevTools output, ANSI-C
  quotes, CRLF continuations, escaped URL brackets, garbage rejected), the URL check, cookie mapping,
  the capture-URL origin check, the browser-process check, menu-name matching, the clipboard-history
  decision, the DevTools area for each dock side, and the scan points.
- The end-to-end cases in `e2e/tests/screen/capture.rs` run the real binary in the VM against the fake
  upstream: launch mode and attach mode each capture the `HttpOnly` session cookie and replay a POST
  with it (attach through a capture URL that redirects within the site), and a browser with no
  session stops with the not-logged-in error. They pass, alongside
  `ssoxy-ui`'s two cases, locally with `mise run e2e` and in the e2e-windows-vm job on the Ubuntu KVM
  CI runner. The same three cases run on a hosted macOS runner in the e2e-macos job, next to
  `ssoxy-ui`'s macOS cases. Measured over parallel runs of that job, the capture cases passed 18 of
  18 in 6 runs at 62e3991 (all 8 cases of each run passed), after 15 of 15 at 8be7365 and 23 of 24
  at 50367dd (the miss was the `AXFrontmost` false "no" that the Launch Services check now
  catches); the plain right-click scan had passed 1 run in 3.

## Sources

- MDN, "Using HTTP cookies", restrict access to cookies (`HttpOnly` cookies are inaccessible to
  `Document.cookie`): <https://developer.mozilla.org/en-US/docs/Web/HTTP/Guides/Cookies>
- Chromium blog, "Simplified Storage Controls", 18 November 2021 (cookie viewer removed from settings
  in M97; granular controls kept in DevTools):
  <https://blog.chromium.org/2021/11/simplified-storage-controls.html>
- DevTools frontend, `front_end/panels/network/NetworkLogView.ts`: `generateCurlCommand` (headers from
  `request.requestHeaders()`, cookie into `-b`), `generateFetchCall` (`credentials: "include"`), and
  the request context menu (Copy submenu, "Copy as cURL (bash)" on Windows, sanitized HAR):
  <https://github.com/ChromeDevTools/devtools-frontend/blob/main/front_end/panels/network/NetworkLogView.ts>
- DevTools frontend, `front_end/panels/network/network-meta.ts` ("Allow to generate HAR with sensitive
  data" setting) and `front_end/panels/network/NetworkPanel.ts` (the panel's default focus is the
  filter bar): <https://github.com/ChromeDevTools/devtools-frontend/tree/main/front_end/panels/network>
- DevTools frontend, `front_end/ui/legacy/components/data_grid/DataGrid.ts` (the row menu is built
  only for an event that targets a row or comes from the context-menu key with `button` 0) and
  `front_end/ui/legacy/ContextMenu.ts` (outside hosted mode, DevTools shows native menus through
  `showContextMenuAtPoint`): <https://github.com/ChromeDevTools/devtools-frontend/tree/main/front_end/ui/legacy>
- DevTools frontend, `front_end/entrypoints/inspector_main/inspector_main-meta.ts` (F5 and Ctrl+R in
  DevTools reload the inspected page).
- Super User, "Google Chrome DevTools Copy as cURL no longer includes cookies" (provisional headers for
  cached requests; reload to get the real ones): <https://superuser.com/questions/1883870>
- RFC 6265, HTTP State Management Mechanism, section 5.4 (which cookies a request carries):
  <https://www.rfc-editor.org/rfc/rfc6265#section-5.4>
- Chrome Enterprise policy `DeveloperToolsAvailability` (value 2 blocks DevTools, its shortcuts and CDP
  access): <https://chromeenterprise.google/policies/developer-tools-availability/>
- mise, GitHub backend, `matching` (a case-sensitive substring test; use `matching_regex` when one
  binary's name is part of another's): <https://mise.jdx.dev/dev-tools/backends/github.html>
