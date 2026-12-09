# ADR 0007: Copy the session on screen through the browser's own DevTools

Status: accepted (2026-12-01). Amended by ADR 0025 (2026-12-05): it ships as the experimental `--method capture` of `ssoxy`, not as the `ssoxy-capture` binary. It shipped for Windows and macOS in v0.2.0, and for Linux on Wayland in v0.3.0 (ADR 0009).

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

- Under the browser window, UI Automation shows the frame, the window title and Chrome's own menus,
  but no page or DevTools content (ADR 0006 measured it for pages, the first version of this work for
  DevTools). That turned out to be a property of the walk, not of Chrome: asked for the element of a
  render widget's own window (`Chrome_RenderWidgetHostHWND`, "Chrome Legacy Window"), Chrome builds
  web-content accessibility and DevTools' whole tree shows up under it, panels, the command menu and
  the Network log's rows included (measured in the VM on Chrome 158, below). The Windows driver now
  finds and drives DevTools that way; the copied command still comes through the clipboard.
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

Each step below was measured on Chrome 158 in the e2e VM. The macOS differences are in their own
section further down. On Windows the capture first checks the cloud clipboard, and does not start
while Windows uploads every copy there ([below](#the-clipboard)).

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
    ssoxy->>DevTools: Find the page's own request row on UI Automation, open its menu there
    ssoxy->>DevTools: Copy, then "Copy as cURL (bash)", both found by name on UIA
    ssoxy->>ssoxy: Read the clipboard, check the site, keep the Cookie header
    ssoxy->>ssoxy: Clear the clipboard and delete the copy from clipboard history
    Note over You,DevTools: Every step happens in a window on your screen, with no mouse
```

1. Get a window ssoxy owns. `--launch` starts the browser. `--attach` checks that the named browser
   is running, then starts it again with `--new-window` (and the running instance's `--user-data-dir`,
   if it is not the default), which hands the request to the running browser and opens a new window
   in it. No key is sent into the user's windows, and the new window is closed afterwards.
2. Ctrl+L, the capture URL, Enter, then wait until the window title moves off the old page and holds.
3. F12. DevTools gets a `Chrome_RenderWidgetHostHWND` child window of its own: a new one in the
   capture window when docked, or in a new top-level "DevTools" window when not. ssoxy looks only in
   those two places, so a widget appearing in another of the user's windows is never taken for it,
   and DevTools appearing at all tells it DevTools is allowed.
4. Read DevTools through UI Automation. ssoxy asks UIA for the element of DevTools' widget window.
   Chrome then builds web-content accessibility for it, and DevTools' document appears as that
   element's child in UIA's raw view (a search of the control view did not find it). The first ask
   returned an empty document and a later one the whole tree, so every step polls. Chrome reports
   each element's CSS classes as its UIA class name (`tabbed-pane-header-tab`, `name-column`), and
   ssoxy finds DevTools' parts by those. DevTools has loaded once its panel tabs are there.
5. Ctrl+Shift+P opens DevTools' command menu (`filtered-list-widget`), and ssoxy types "Show
   Network" only once it is on screen. The command menu runs whichever entry is selected when Enter
   arrives, even while it is still filtering (`FilteredListWidget.onEnter`), so Enter waits until
   the selected entry reads "Show Network Panel"; "Show Network conditions Drawer" is listed right
   below it. The panel is open once its root (`panel network`) is there. A fresh panel shows a
   placeholder, not the request grid, until a request is recorded, so the grid itself is no signal.
6. Shift+F5 inside DevTools hard-reloads the inspected page (`inspector-main.hard-reload`), past the
   cache and any service worker, so the request is recorded from its start with the headers actually
   sent. If the capture URL redirected, that is the page it landed on.
7. Find the request row and open its menu. The row to copy is the page's own request, the
   navigation the reload made: the first body row (`data-grid-data-grid-node`) whose Type cell reads
   "document". Background fetches and beacons are of other types, and since DevTools opens after
   the page has loaded, its log holds no earlier navigation, kept log or not. A background fetch or a
   third-party beacon copied instead would carry the wrong cookies or read as logged out. The row is
   told by its type, not its name: for a JSON page the Name cell's UIA name came with an icon's
   label (`Document echo`) and the page's document reported no URL to name it by, so name matching
   failed for `/echo` and `/redirect` in the VM. When the user has hidden the Type column, the
   capture stops with an error that says how to show it again. The log can hold other requests
   before the page's: ones the page sent before DevTools handled the reload and cleared the log
   (`NetworkLog` clears it only then), every earlier one when the user keeps "Preserve log" on, and
   on a busy page more around it. DevTools builds elements only for the rows on screen and keeps the
   log scrolled to its newest row while it sits at the end (`ViewportDataGrid.keepScrollingToBottom`),
   so the page's row can have no element. Then ssoxy focuses the grid through UIA and presses
   ArrowDown, which selects the first row when nothing is selected, else the next one, and scrolls to
   it (`DataGrid.keyDown`, `ViewportDataGridNode`'s reveal, which also stops the scrolling to the
   end), until the row is on screen. Scrolling the log's container through UIA's Scroll pattern did
   not bring the row back. The column headers are `DataItem`s with the same `name-column` class plus
   `sortable`, and they are there before any request, so cells are only taken from body rows.
   UIA's ShowContextMenu (`IUIAutomationElement3`) on the Name cell makes Blink dispatch
   `contextmenu` to that element (`AXObject::OnNativeShowContextMenuAction`), and DevTools opens
   that row's own menu, with no mouse. Measured: each of two rows copied its own URL, and with
   `login` selected (its row's class reads `selected`) the menu opened on `favicon.ico`'s cell still
   copied `favicon.ico`; with nothing selected the row's menu opened too and nothing became
   selected. Chrome places the menu where the row is drawn, and right after the reload the layout
   is still moving, so ssoxy waits until the row's rectangle holds across two looks. DevTools
   rebuilds a row's cells as its request loads (`DataGridNode.refresh`), so when the action fails
   or no menu opens within two seconds, or the menu lacks the Copy submenu, the row is looked up
   again and the menu asked for once more, up to three times. Two e2e cases on `/busy`, a page that
   keeps polling its own origin under `/bg` (where one more cookie applies) and fetching from
   another origin, one of them with "Preserve log" on, check that the page's own request is the one
   copied.
8. Expand "Copy" and invoke "Copy as cURL (bash)" through UIA's ExpandCollapse and Invoke patterns.
   Chrome's native menus are on UIA (`MenuItem`, framework "Chrome"). Only a request row's menu has
   a "Copy" submenu: a text field's menu has a plain item named "Copy Ctrl+C", and the header's menu
   ("Sort by", "Reset columns", the header names) has no Copy at all. Menu items from any other
   process are ignored.
9. Read the clipboard. A sentinel put there first catches a copy that did nothing. The command must
   parse as curl. The first row is the reloaded page; if it is on the capture URL's site, its `Cookie`
   header is the capture, and after a same-site redirect (`/` to `/app`) that is still the site's
   session. If it is on another origin, the site sent the browser away, usually to its login page,
   and the capture reports the session as logged out. A same-site request with no cookies is copied
   once more after a second, in case DevTools was still showing provisional headers. Then ssoxy
   clears the clipboard and deletes the copy from clipboard history ([below](#the-clipboard)).
10. Hand the `Cookie` header to core, which prints the cookie names (never values) and replays them.
    On an auth failure core asks for a fresh copy, which runs the same steps again, but never two at
    once and never within a minute of the last one. While the session stays logged out, that is still
    one capture a minute for as long as the tool keeps getting 401s.
11. If there is no session, core opens the login page in the same browser and profile the capture
    reads, not the system default browser, so logging in there is what the next capture sees. Only
    when that browser won't start does the page open in the default browser. With dialogs on (ADR
    0011), a dialog asks the user to sign in and click Continue, which captures at once and counts
    as their consent to it.

The guards:

| Guard | What it prevents |
|---|---|
| Attach mode opens its window through the browser's own command line and types only into that window | typing a URL into a terminal, a chat window, a web app or one of the user's tabs |
| Every key burst and every menu opened re-confirms the capture window, or DevTools' own new window, is in the foreground (on macOS: the browser is the frontmost app and its focused window is one of those); in attach mode a lost foreground stops the capture instead of being taken back | input landing in a window that took focus, or pulling focus from under the user's typing; if DevTools lacked focus, Ctrl+Shift+P opens the print dialog, which takes the foreground and stops the run |
| DevTools must open in the capture window or its own new window, and its command menu must be on screen, before anything is typed into it | typing "Show Network" into the page when DevTools is disabled |
| Enter goes to the command menu only while "Show Network Panel" is its selected entry; otherwise Escape closes it | running another DevTools command that happened to be selected |
| The context menu is opened on the request row's own element through UIA (AX on macOS), never at a screen point | clicking into an overlay, another app or the wrong row |
| The row copied is the page's own request: the first `document` row on Windows, the row named for the capture URL or the page's URL on macOS | copying a background fetch's or a beacon's cookies, or reading a beacon to another site as logged out |
| On Windows, the capture refuses to run while every copy is uploaded to the cloud clipboard | the session cookies leaving the machine the moment DevTools copies them |
| Menu items are acted on only by exact name, only from the browser's process and only inside its untitled popup windows | choosing "Clear browser cookies", touching another app's menu, or a page's own menu |
| The copied request must be on the capture URL's site | replaying a login page's cookies, or another site's |

### Keyboard routes that were measured and dropped

- Tab from the Network filter box, where "Show Network" leaves the focus, walked Invert, More
  filters, then the request-type toolbar, which takes arrow keys itself (ArrowDown there moved to
  "CSS"). How many Tabs reach the log depends on the DevTools version and its width, and nothing on
  screen tells ssoxy where the focus is, so this was dropped.
- Shift+F10 and the context-menu key build DevTools' row menu only for the grid's selected row
  (`DataGrid.ts`: a `contextmenu` event with `button` 0 takes `selectedNode`), which first needs the
  focus in the grid and a row selected there, the same Tab problem. UIA's ShowContextMenu targets
  the element itself, so neither is needed.
- The right-click scan down the Name column that this replaces took 19 clicks to reach the row in
  the first measurement. It is gone on both platforms: the UIA route found the row in every Windows
  run, and `AXShowMenu` on the row's name in every macOS run ([Verification](#verification)).

### The clipboard

The copied command passes through the clipboard, and with it the session cookies. Password
managers keep their copies out of clipboard history and the cloud clipboard by writing a marker
format next to the text: `ExcludeClipboardContentFromMonitorProcessing` on Windows, which keeps
the content out of both (Microsoft, "Clipboard Formats"), or the narrower
`CanIncludeInClipboardHistory` = 0 and `CanUploadToCloudClipboard` = 0, and
`org.nspasteboard.ConcealedType` on macOS. Only the program that writes the clipboard can add them,
and here DevTools writes it. Chrome adds the Windows ones only for password copies and copies made
in an off-the-record profile (`ScopedClipboardWriter::MarkAsConfidential` and `MarkAsOffTheRecord`,
written in `ClipboardWin::WriteConfidentialDataForPassword` and `WriteClipboardHistory`). DevTools'
copy goes through `DevToolsHost::copyText` and the renderer's clipboard host, which marks it only
for an off-the-record profile. Measured in the VM, the copy carried text, locale and two
Chromium-internal formats (`Chromium internal source RFH token`, `Chromium internal source URL`),
and no marker.

So ssoxy works around the browser's copy:

- With Windows' cloud clipboard set to "Automatically sync text that I copy", Windows uploads a
  copy without a marker as soon as it lands, before ssoxy can touch it. The capture refuses to run
  then and says how to switch to "Manually sync" or off. It reads the sync switch from WinRT's
  `Clipboard.IsRoamingEnabled` (or, if that call fails, `EnableCloudClipboard`) and the automatic
  choice from `CloudClipboardAutomaticUpload` under `HKCU\Software\Microsoft\Clipboard` (1 for
  automatic, 0 for manual; a missing value counts as automatic). Those values are not documented
  by Microsoft; they are what the Settings page writes, as several Windows guides describe. Not verified on a device
  signed in to a Microsoft account; in the VM, sync is off and `IsRoamingEnabled` answers false.
- It reads the command as soon as it differs from the sentinel (polled every 100 ms) and clears the
  clipboard right after, even when the capture fails.
- On Windows it then deletes every copy it read from clipboard history (Win+V) with WinRT's
  `Clipboard.GetHistoryItemsAsync` and `Clipboard.DeleteItemFromHistory`: the command, and the
  address bar's URL that ssoxy copies to check what it typed. Only entries history added since the
  copying began (`ClipboardHistoryItem.Timestamp`) are deleted, so an identical entry of the user's
  own stays. It looks again until each copy has had its entry deleted, identical copies counted
  one by one, for up to two seconds. A copy history has not listed by then was usually cleared
  before history read it ([measured below](#clipboard-history-on-a-desktop)); one history lists
  later stays in Win+V, and ssoxy says nothing about either. An entry added since that ssoxy
  cannot read, or whose text is none of its copies, stays: it may hold a copy ssoxy never read,
  such as one a slow browser wrote after the read, so it counts toward the warning. That includes
  a copy of the user's own made meanwhile, or one synced from another device, which ssoxy leaves
  alone. With history off, the call answers
  `ClipboardHistoryDisabled` at once (measured). `Clipboard` refuses a multithreaded COM apartment
  (measured: `0x8000001D`), and UI Automation makes ssoxy's thread one, so this runs on a
  single-threaded apartment of its own. That thread blocks on each call's result without a message
  loop, which C++/WinRT forbids on an STA and windows-rs#317 calls unreliable there; in the VM the
  calls returned in 30 to 180 ms (on a desktop, a listing took 9 to 14 ms, at most 135 ms), and
  ssoxy stops waiting after five seconds, so a call that hangs costs a warning, not a stuck
  capture. Such an entry, an entry history would not delete, a listing that fails and a call that
  hangs are each a warning on stderr that names the copy. A panic only clears the clipboard: the
  release build aborts on panic, and the panic hook does not wait on WinRT.
- Microsoft documents that an app can use the clipboard only while it has the focus. A Windows
  engineer explains in windows-rs#317 that this applies to UWP and AppContainer apps, not to
  full-trust desktop programs such as ssoxy, which matches the VM: called from a background console
  process, `GetHistoryItemsAsync` answered `Success`. The VM's clipboard history records nothing,
  not even a copy in Notepad (Win+V showed "Nothing here" right after DevTools' copy), with UAC off
  as dockur sets it up and with UAC turned on, so the deletion was measured on a desktop instead
  ([below](#clipboard-history-on-a-desktop)). It records once Suggested actions is off (`Disabled`
  = 1 under `HKCU\Software\Microsoft\Windows\CurrentVersion\SmartActionPlatform\SmartClipboard`;
  measured on two fresh boots of build 26100.1742, with history on and nothing else changed).
  `e2e/logon.ps1` now sets both, and the Windows e2e cases check that history records a canary
  copy, then fail if history lists an entry added during a run or ssoxy warned about it
  ([Verification](#verification)).
- Its own sentinel writes carry the marker, so they never show up in history, the cloud clipboard or
  a clipboard manager.

That leaves the moment the command sits on the clipboard, where any program watching the clipboard
sees it. Until this change the capture refused to run while clipboard history was on; password
managers run with it on.

A clipboard-free read exists and was measured: after UIA's Invoke on the row, DevTools' Headers pane
lists `Request URL` and `Cookie` with their values as UIA text (`sid=sid-7c1f0e;
keep=keep-91ad4b`), so the header could be read without any copy. It was not adopted here: it shows
the cookie values on screen, it depends on more of DevTools' layout (the details tab DevTools
remembers, the Raw toggle), and whether Chrome's accessibility tree carries a very long cookie
header whole is not verified.

#### Clipboard history on a desktop

On a Windows 11 desktop (build 26300) with clipboard history on, a clipboard-only probe (no browser,
no keystrokes) wrote ssoxy's excluded sentinel, then a copy without the marker, either plain text
or text with Chrome's two `Chromium internal source` formats, cleared it after a set time, and
listed history from a single-threaded apartment the way ssoxy does. History reads the clipboard
about 225 ms after it changes; when a change lands while that wait for an earlier change is still
running, as ssoxy's copy does after its sentinel, history reads it when the earlier wait ends:

| Last change before the copy | History recorded the copy after | Copy cleared at 100 ms | at 300 ms |
|---|---|---|---|
| 150 ms earlier | 67 to 77 ms | recorded, 3 of 3 | recorded, 3 of 3 |
| 200 ms earlier | 11 to 30 ms | recorded, 3 of 3 | recorded, 3 of 3 |
| 250 ms earlier | 225 to 227 ms | never, 3 of 3 | recorded, 3 of 3 |
| 500 ms earlier | 217 to 228 ms | never, 3 of 3 | recorded, 3 of 3 |

The 200 ms row covers 67 copies, the others 2 or 3. In three batches at 150 and 200 ms, the first
copy, made right after the previous batch's last clipboard change, was recorded 214 to 218 ms after
it landed, as if its sentinel had landed during an earlier wait; the table leaves those out.

ssoxy usually clears its copy within 100 ms, so history often never sees it. In 60 runs of ssoxy's
own loop (the copy landing 160 to 446 ms after the sentinel, the clipboard read every 100 ms and
cleared at once), history recorded 2: both landed 205 ms after the sentinel, just before history
read the clipboard, and stayed 96 ms. Listing after the clear found each within 14 ms and deleted
it. A real capture's copy is recorded more often: through UI Automation, DevTools' Copy as cURL
lands 150 to 250 ms after ssoxy arms the sentinel ([Verification](#verification)), about when
history reads the clipboard. Over all 283 copies of the probe:

- 133 copies cleared before history read them never showed up, in 2 to 5 seconds of listing or
  in a sweep after each batch.
- The 72 copies cleared after history read them were each listed within 19 ms of the clear, and
  the 78 left on the clipboard within 47 ms of being recorded.
- `DeleteItemFromHistory` deleted every entry it was given, and history returned each text as
  written, LF and CRLF line ends included.
- Deleting history's newest entry also empties the clipboard, whatever is on it then: 9 of 9
  times, 3 with that copy still on the clipboard and 6 after a clear, with the clipboard empty or
  holding other text excluded from history. ssoxy deletes only after its own clear.

The probe skipped any run in which something else changed the clipboard or added to history; none
needed skipping.

The same probe ran in the e2e VM (4 vCPUs) with history recording there (see above). Copies
cleared 300 ms after they landed were listed within 22 ms of the clear at 100 KB, 33 ms at 1 MB
and 58 ms at 3 MB (3 each). With all four vCPUs busy at normal priority, history read the
clipboard 288 to 797 ms after the copy instead of about 225 ms, so none of the 15 copies cleared
by 300 ms was recorded, and each of the 5 left on the clipboard took 250 ms to 1.7 s after being
recorded to show up in a listing; one listing took 1.1 s.

So a copy history has not listed after ssoxy's clear was usually cleared before history read it,
and ssoxy says nothing about it; it used to warn that such a copy "did not show up there to
delete". Under load, though, a recorded copy took up to 1.7 s to show up, and an entry history
lists after ssoxy stops looking stays in Win+V without a warning, so ssoxy looks for two seconds,
as before. A browser busy loading a page or recording a reload is not measured. A one-second wait
was considered and rejected: it saves about 0.9 s, only on calls where history never recorded the
copy (2.2 s against 1.3 s, 3 runs each), and would have missed the 1.7 s case. Chrome's own copy
is checked in the VM's e2e cases ([Verification](#verification)), but its timing is not
measured.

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

- Windows, macOS and Linux on Wayland (GNOME and KDE Plasma, ADR 0009), and Chromium browsers only.
- It turns on Chrome's web-content accessibility for the capture, which a screen reader would also
  do. On macOS it needs the Accessibility permission for the app it runs from (`enigo` shows the
  system prompt), and attach mode turns web-content accessibility back off afterwards. On Windows
  there is no switch to turn it off. Attach mode closes the window it opened, DevTools included, but
  the user's browser may keep building accessibility for its pages until it restarts, which costs
  some CPU and memory. Chrome has code to drop it from contents hidden for about five minutes
  (`AccessibilityDisabler` in `browser_accessibility_state_impl.cc`), but only behind the
  `ProgressiveAccessibilityPhase2` feature and never for visible contents, and whether that is on in
  a given Chrome is not something ssoxy can tell. On Linux the browser joins the accessibility bus
  only when accessibility is on at its start: launch mode starts it that way, and attach mode needs
  the user's browser started that way, and says so otherwise (ADR 0009).
- The menu items are found by their English names ("Copy", "Copy as cURL (bash)"). DevTools follows the
  browser's UI language, so a localized DevTools fails with an error that says so. On Linux, where
  no menu is used, the Headers pane's "Request URL" label is matched in English instead.
- It takes the keyboard for a few seconds at start and again on each refresh: 4 to 7 seconds per
  capture in the Windows VM, 7 to 9 on the macOS runner and about 6 in the Linux containers,
  browser start included, where the right-click scan took about 30 on Windows (numbers under
  [Verification](#verification)). Typing or clicking elsewhere meanwhile can break the capture; the
  foreground checks then stop it rather than type into the wrong window. A dialog asks before each
  capture (ADR 0011), or where none can show a notification warns 5 seconds ahead, and a
  notification reports what it copied (ADR 0008).
- After a capture it waits a minute before driving the browser again, so for that minute an expired
  session answers 401 even if you have just logged in. Past that minute, a session that stays logged
  out is captured again, one capture a minute, while the tool keeps getting 401s.
- On macOS, with DevTools' "Preserve log" on, a page that sent many requests before the capture can
  make it fail: those requests sit above the page's row, and ssoxy walks down to it one row per
  poll (300 ms plus a look through DevTools' tree), so it passes fewer than 100 of them within the
  step's 30 seconds ([Verification](#verification)).
- Attach mode needs `--user-data-dir` when the running browser was started on a profile directory
  other than its default. Without it the browser starts a second instance, which ssoxy notices,
  closes and reports.
- Attach mode opens its window in the browser's last-used profile. If two profiles are logged in to
  the site, it captures whichever was used last; there is no `--profile` option yet.
- A Network filter the user saved in DevTools can hide the page's request, and then the capture
  reports that it found no request. On Windows a sort the user saved can also put a subframe's
  navigation, another `document` row, before the page's own.
- It leaves DevTools set to the Network panel (DevTools remembers the last panel).
- On Linux DevTools has to be docked: undocked, it is a window of its own that takes the focus, and
  ssoxy stops with an error that says to dock it.
- On Windows and macOS the command passes through the clipboard for a moment
  ([above](#the-clipboard)); on Linux nothing does. ssoxy clears the
  clipboard after reading it, so whatever the user had copied before is gone, and on Windows asks
  clipboard history to delete the copy, which a desktop has confirmed only for a clipboard-only
  probe's copies so far. Any program watching the clipboard during the copy can see the command,
  as with any copy, and macOS offers no way to remove it from a clipboard manager's history. On
  Windows the capture does not run while every copy is uploaded to the cloud clipboard.
- It depends on DevTools' UI: the command menu entry, the Network panel's Name and Type columns,
  native context menus and the "Copy as cURL (bash)" wording, and the CSS class names DevTools gives
  its tabs, command menu, panel and log rows. A DevTools redesign can break it, loudly.

## On macOS

The same flow was measured on a hosted macOS runner (macOS 26, Apple silicon, Chrome 158.0.8127.37)
with a scripted probe before the backend was written, and it ports with these differences:

- The keys are Cmd+L, Cmd+Option+I (DevTools), Cmd+Shift+P and Cmd+Shift+R (hard reload). They have
  to go out as real modifier key events: a probe that set Command only as a flag left it held, so the
  URL's letters opened new tabs.
- DevTools content is not on the Accessibility API by default either. Once ssoxy sets
  `AXEnhancedUserInterface` on Chrome, as VoiceOver does, Chrome builds web-content accessibility,
  and DevTools appears as an `AXWebArea` whose `AXURL` starts with `devtools://`.
  `AXManualAccessibility` was rejected as unsupported. Chrome reports each element's CSS classes as
  `AXDOMClassList` (`ax_platform_node_cocoa.mm`), so the waits are the Windows ones: DevTools'
  panel tabs, the command menu (`filtered-list-widget`), its selected entry reading "Show Network
  Panel" before Return, and the Network panel's root, each found by class in DevTools' web area.
- Chrome's context menus are AX menus in the app's tree (not direct children of the app). The row
  menu's "Copy" item has the submenu; pressing it and then "Copy as cURL" (no "(bash)" on macOS)
  through `AXPress` put `-b 'sid=sid-7c1f0e; keep=keep-91ad4b'` on the clipboard. Menus that are not
  the row's are closed with `AXCancel`, not Escape.
- The row is not found by clicking. With web-content accessibility on, its Name cell is an
  `AXStaticText` that reads the name DevTools gives the request (the last path segment and query,
  else the host; `name()` in DevTools' NetworkRequest.ts), so ssoxy looks for that text, for the
  capture URL and for the page's URL after a redirect, and asks Chrome to open the element's own
  context menu with `AXShowMenu`. Matching the name also keeps a background request from being
  taken for the page's. A right-click at the element's AX frame missed on the runner: the name read
  at y=389 while right-clicks at 374 and 398 opened the column header's menu, so the AX frame was
  most likely about 24 px above where DevTools drew the row. A busy page's row is brought back the
  Windows way, with the grid focused through `AXFocused` and ArrowDown. The text is looked up again
  right before `AXShowMenu`, and the log walked again while the row is off screen: until a row is
  selected, DevTools keeps the log scrolled to its newest request and builds elements only for the
  rows on screen, so on a page that keeps sending requests the row found a moment earlier scrolls
  away, and `AXShowMenu` on it answers `kAXErrorInvalidUIElement` or opens nothing. The right-click
  scan that was the fallback is gone.
- A menu counts as the row's only when "Copy as cURL" is in it. A closed submenu's items are already
  in the AX tree (the column header menu showed its Waterfall submenu's "Latency"), and an Elements
  node's menu also has a "Copy" submenu.
- Before the waits, ssoxy ran "Show Network" and the reload up to three times, after fixed sleeps:
  on the runner DevTools sometimes stayed on the Elements panel after the command menu, which is
  what a Return pressed before the command menu finished filtering does. The waits replace both.
- The front check asks Chrome for `AXFrontmost` and, when that says no, Launch Services
  (`lsappinfo front`). On the runner `AXFrontmost` reported Chrome as not frontmost right after the
  reload, while Launch Services named that same Chrome, pid included, as the app in front; a busy
  browser can miss the one-second AX timeout ssoxy sets.
- DevTools in a window of its own counts only if that window is new and titled "DevTools". In attach
  mode the user may already have DevTools open for another tab in a window
  of its own; macOS lists windows front to back, and that window's web area can show up before
  ssoxy's DevTools has loaded, so a look at every "DevTools" window could drive the user's.
- The front check also needs the browser's focused window (`AXFocusedWindow`) to be the capture
  window or DevTools' new window, as Windows checks the foreground window. With only the app checked,
  a click on another of the browser's windows, such as the user's own DevTools, would send the next
  keys there. When the AX API doesn't name the focused window, even on a second ask, the capture
  stops.
- Attach mode finds the running browser with the screen method's process list (libproc), retried for
  3 seconds. On the runner Chrome updated itself mid-run, and the running browser's executable path
  then was gone or pointed at the moved-away old bundle, so a process also counts when its name is
  the app's.

## On Linux (Wayland)

The same flow runs on Wayland desktops, with the input and reading pieces of ADR 0009, and these
differences:

- Keys go through the desktop's RemoteDesktop portal as keysyms: Ctrl+L, F12, Ctrl+Shift+P,
  Shift+F5, and Ctrl+Shift+W to close the window attach mode opened. Before every burst of keys the
  browser's frame must carry AT-SPI's `active` state, which stands in for the foreground checks,
  and as there, a burst is sent whole once it starts.
- The page has loaded once its document under the capture window is no longer the about:blank the
  window opened on, is not busy, and holds the same URL across two polls, rather than once the window
  title holds, which a page sets as it likes. A page that answers after 3 seconds (`/slow`) passed
  with either wait.
- DevTools is on AT-SPI as a web document under the capture window's frame, whose `URI` attribute
  starts with `devtools://`. Only that window counts, so a DevTools the user has open in another
  window is never taken for it. Undocked, DevTools is a window of its own and takes the focus, which
  no burst of keys could then pass its check for, so ssoxy stops and asks for it to be docked; the
  Windows and macOS drivers drive an undocked DevTools instead. Chromium reports each element's CSS
  classes as its `class` attribute, so the waits are the Windows ones, found by class: the panel
  tabs, the command menu, its selected entry reading "Show Network Panel" before Enter, and the
  Network panel's root.
- As on Windows and macOS, the reloaded request decides: its Request URL is the page's, and a page
  on another origin than the capture URL's means the session is logged out.
- The row is found by name, as on macOS: a table cell with class `name-column` whose accessible name
  ends with the name DevTools gives the page's request (Chrome 158 on GNOME reads "Document echo",
  Chromium 156 on KDE reads "busy"). AT-SPI's `click` action on that cell selects the row, with no
  pointer and no context menu. The click counts once the Headers pane shows the page's navigation:
  its General section's "Request URL" is the page's URL and, for an HTTPS or loopback page, its
  `Sec-Fetch-Dest` header is `document`. Otherwise the next row of that name is tried, and the
  rows are looked up again: on a busy page a click on a row DevTools had just redrawn opened
  nothing, and 1 KDE run in 3 then waited out its timeout. A request the page makes to its own URL
  has the same name, and one made without credentials would read as no session. The browser sends
  `Sec-Fetch-*` only to potentially trustworthy URLs (Fetch Metadata), so on a plain-HTTP page the
  Request URL alone decides, and that case remains.
- No clipboard. Selecting the row opens its Headers pane, and the request's `Cookie` header is read
  there over AT-SPI: the `header-name` element that reads `cookie`, and the node after it, once
  User-Agent is in, from the same reading of the pane that showed the page's navigation. So the
  session never lands on the clipboard, where KDE's clipboard history
  (Klipper, on by default) would keep it, and there is nothing to clear afterwards.
- A busy page's row is brought back the Windows way, with the grid focused (AT-SPI `GrabFocus`) and
  Down, but only once every row on screen is new since the reload. Sent sooner, Down left the grid
  marked as having a selection with no selected row on screen, so no second Down was sent and the
  log went on following new requests: on KDE that failed 6 runs in 6.
- Attach mode asks the running browser for a new window by starting its launcher with
  `--new-window` (and `--user-data-dir`), which hands the request to the running instance and exits.
  The new window is the browser frame that was not there before and has become active. The launcher
  execs the browser, so a window in the launcher's own process is a second browser instance on
  another profile directory, which has none of the user's session: ssoxy closes it and says to pass
  `--user-data-dir`, as on Windows. The running browser must be on AT-SPI, which ssoxy-ui's attach
  mode needs too (ADR 0009).
- Per capture, browser start included, as the capture cases print it, in the e2e containers on
  2026-12-01 (Docker in WSL 2), 3 full-suite runs per desktop, all 8 cases passing in each. Median,
  with the range. The first capture of a run also waits for the portal's consent dialog, and the
  no-session case reads the headers once more after a second before it gives up:

  | Case | GNOME 50, Chrome 158 | KDE Plasma 6.6, Chromium 156 |
  |---|---|---|
  | Launch, `/login` | 5.7 s (5.6 to 7.5) | 6.0 s (5.5 to 17.0) |
  | Attach, `/redirect` | 5.7 s (5.6 to 7.4) | 6.5 s (5.6 to 12.1) |
  | Busy page, `/busy` (20 requests a second) | 6.4 s (6.1 to 9.1) | 6.1 s (5.4 to 15.5) |
  | No session, `/echo` | 9.5 s (9.4 to 10.8) | 10.1 s (9.7 to 12.1) |

  The KDE maxima for launch, attach and the busy page all come from its third run.

## Verification

- The DevTools mechanics were measured step by step in the e2e VM (Windows 11 LTSC, Chrome
  158.0.8127.89) with a scripted probe and screenshots: F12 docks right, "Show Network" opens the
  panel with the filter box focused, a reload records `login` then `favicon.ico`, Shift+F10 opens only the
  table menu, the right-click scan reached the row menu at the 19th point, and "Copy as cURL (bash)"
  produced `curl --url 'http://127.0.0.1:8765/login' … -b 'sid=sid-7c1f0e; keep=keep-91ad4b' …`.
- The UI Automation route was measured the same way on 2026-12-01: DevTools' document under its
  widget window (empty on the first ask, the whole tree on the next), the request rows as
  `DataItem`s with class `name-column` (found in 6 ms), ShowContextMenu on each row's cell opening
  that row's menu, and Copy then "Copy as cURL (bash)" through UIA in 150 to 250 ms, copying the
  row's own URL. The command menu showed as `filtered-list-widget` with the selected entry
  `Show Network Panel`. Clipboard formats of DevTools' copy: text, locale and two Chromium-internal
  formats, no history marker.
- The parsing and guard logic is unit-tested: curl parsing (current and older DevTools output, ANSI-C
  quotes, CRLF continuations, escaped URL brackets, garbage rejected), the URL check, cookie mapping,
  the capture-URL origin check, the browser-process check, menu-name matching, the class and command
  names the drivers look for, the request names DevTools shows, and the cloud-clipboard decision.
- The end-to-end cases in `e2e/tests/screen/capture.rs` run the real binary in the VM against the fake
  upstream: launch mode and attach mode each capture the `HttpOnly` session cookie and replay a POST
  with it (attach through a capture URL that redirects within the site), and a browser with no
  session stops with the not-logged-in error. They pass, alongside
  `ssoxy-ui`'s two cases, locally with `mise run e2e` and in the e2e-windows-vm job on the Ubuntu KVM
  CI runner. The capture cases run on a hosted macOS runner in the e2e-macos job too, next to
  `ssoxy-ui`'s macOS cases, with one more there: attach mode while the user's own DevTools is open
  for another tab in a window of its own. Measured over parallel runs of that job, the capture cases passed 18 of
  18 in 6 runs at 62e3991 (all 8 cases of each run passed), after 15 of 15 at 8be7365 and 23 of 24
  at 50367dd (the miss was the `AXFrontmost` false "no" that the Launch Services check now
  catches); the plain right-click scan had passed 1 run in 3.
- Per-capture time, browser start included, as the capture cases print it, in the Windows VM on
  2026-12-01. "Before" is master's binary (the right-click scan) under the same test build; "after"
  is the UI Automation route at the branch's head. Median, with the range:

  | Case | Before (2 runs) | After (4 runs) |
  |---|---|---|
  | Launch, `/login` | 29.1 s (23.8 to 34.3) | 6.1 s (5.1 to 7.0) |
  | Attach, `/redirect` | 26.0 s (23.9 to 28.1) | 4.9 s (3.8 to 6.8) |
  | No session, `/echo` | 32.2 s (22.0 to 42.3) | 14.7 s (7.3 to 19.0), 3 runs |
  | Busy page, `/busy` | not run | 6.2 s (5.1 to 7.4) |
  | Busy page with "Preserve log" | not run | 5.4 s (5.1 to 5.8) |

  At the head the capture cases passed 24 of 25 across those 4 local runs and the e2e-windows-vm
  job; the miss was a capture where DevTools' tree never showed its panel tabs within 30 seconds.
  In 2 of the 4 local runs, and in a fifth that then died on a Docker error, `ssoxy-ui`'s attach
  case failed in the test's own step that starts Chrome and brings it to the front, before any
  ssoxy code runs; it passed in the e2e-windows-vm job. The before runs passed 5 of 6 capture cases: one stopped with "DevTools closed during the
  capture". A build that asked UIA for every cell of the log on each look hung once on `/busy` when
  it fetched 20 times a second; the driver now walks the rows DevTools has built, one by one.
- On the hosted macOS runner, per capture from the gaps between consecutive capture cases' results
  (the cases print their time only when they fail): the launch case took 12 s in 2 runs of the old
  flow and 7 to 9 s in 3 runs of the AX waits, and `/busy` 6 to 9 s. With the "Preserve log" case
  added, four runs passed all 10 cases each, 20 of 20 capture cases, with no right-click scan. With
  `/busy` fetching 20 times a second, 1 run in 5 passed: `AXShowMenu` on an element found a moment
  earlier answered `kAXErrorInvalidUIElement`, or the row never turned up within the timeout. The
  reading then was that DevTools redraws the row's cells as the log grows; the next bullet shows the
  row had scrolled off screen instead. The case now fetches twice a second, a page polling its API.
- Walking the log again during the menu attempts fixed a flake that failed 2 of 75 e2e-macos jobs
  and 3 of 810 probed captures, each as `kAXErrorInvalidUIElement` from `AXShowMenu` and then no row
  at all. Screenshots at two of those failures showed the log scrolled to its newest request with no
  row selected, the page's row off screen. To force it, a probe found the row without walking the
  log and waited 8 seconds before its menu, `/busy` fetching twice a second as in the case: the
  previous flow failed all 20 captures that way, and the row walk passed 20 of 20, walking back 21
  times. With `/busy` fetching 50 times a second and no wait, the previous flow failed 2 of 90
  captures and the row walk none of 90; the "Preserve log" case failed in all 6 of those runs either
  way.
- The DevTools pick on macOS, with the user's own DevTools undocked for another tab: the earlier
  check, any window titled "DevTools", drove the user's DevTools in 1 of 3 e2e-macos runs (its
  command menu never opened in ssoxy's view, so the capture failed); requiring a new window passed 5
  of 5.
- Not exercised: a hidden Type column (the error that says how to show it again).
- In the VM, with history on, the tests first copy a canary and fail unless history lists it
  within 3 s; each `ssoxy-ui` and `ssoxy-capture` case then lists history for 3 s and fails on any
  entry added during the run or a warning about it. Local runs, one each:
  - A build whose `forget_in_history` returned at once (before the canary and the 3 s listing):
    1 of the 3 DevTools commands copied stayed in Win+V and failed its case
    (`a_browser_with_no_session_...`); the other copies, 3 URLs, 3 bodies and 2 commands, were
    cleared before history read them.
  - With Suggested actions left on: history never listed the canary, and all 9 cases failed on it
    in 18 s, so a history that records nothing cannot pass.
  - The normal build passed all 9 cases, before and after the canary and the 3 s listing.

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
- Fetch Metadata, "append the Fetch metadata headers" (none for a URL that is not potentially
  trustworthy) and `Sec-Fetch-Dest` (`document` for a top-level navigation):
  <https://w3c.github.io/webappsec-fetch-metadata/>; what counts as potentially trustworthy (HTTPS,
  the loopback addresses, `localhost`): <https://w3c.github.io/webappsec-secure-contexts/#is-url-trustworthy>
