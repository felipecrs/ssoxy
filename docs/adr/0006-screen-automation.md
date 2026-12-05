# ADR 0006: Screen and UI automation to fetch through the browser

Status: superseded by ADR 0025 (2026-12-05), which dropped `ssoxy-ui`; its screen helpers stay in
`crates/ui` for `ssoxy-capture`. Before that: proposed (2026-11-28), revised (2026-11-30, 2026-12-01), then merged. It has shipped as the
experimental `ssoxy-ui` method binary, wired through core's Upstream seam (`ScreenUpstream`), since
v0.1.0 on Windows, v0.1.1 on macOS and v0.3.0 on Linux (ADR 0009). The verdict changed twice on
review: reading the cookie off the screen stays rejected; a method that never reads the cookie
(fetch the response, read the body back) is prototyped here; and after UI Automation turned out not
to expose Chrome's page body, the read was redone to copy the body with the browser's own select-all
and read it off the clipboard. That read is verified end to end by the Windows-VM run, locally and
on an Ubuntu KVM CI runner. A macOS backend reads the same way, with the Accessibility API in place
of UI Automation, and passes the same end-to-end cases on a hosted macOS runner. A Linux backend for
Wayland, recorded in [ADR 0009](0009-wayland-screen-methods.md), types through the RemoteDesktop
portal and reads the page over AT-SPI instead of the clipboard. Details and limits below.

Note (2026-12-02): three statements in this record are out of date. "On Chrome the read step still returns no
body" predates the clipboard read, which returns it. And reading the cookie off the screen (4a) is
no longer only rejected: [ADR 0007](0007-visible-cookie-capture.md) built a narrow form of it as
`ssoxy-capture` (v0.2.0), which reads the page request's `Cookie` header in DevTools' Network panel
("Copy as cURL" on Windows and macOS, and since v0.3.0 the Headers pane on Linux), not a value from
the Application panel's cookie table. And the platform crates under Consequences no longer link
into one binary only: `ssoxy-capture` links `ssoxy-ui` and the same input and clipboard crates.

## Context

ssoxy attaches the current user's browser session to a local tool. It needs the real cookies
the browser would send to a site, including the session cookie, which is almost always
`HttpOnly`. Four ways to get those cookies have been considered, each meant to be an explicit
choice the user makes, with no silent fallback between them:

1. Read and decrypt the browser's cookie store in process. This is what ssoxy does today
   (`crates/cookies`, via `rookie-cookies`).
2. A companion browser extension that calls the browser's own cookies API and hands the
   result to ssoxy over native messaging. On its own branch then; since merged as
   `ssoxy-extension` (ADR 0002).
3. A client that speaks the browser's DevTools Protocol and calls the cookie APIs. On its own
   branch then; since merged as `ssoxy-devtools` (ADR 0003).
4. Drive the user's own browser through screen capture and synthetic input, so the user can
   watch the extraction happen. This record evaluates method 4.

Method 4 is attractive for one reason: oversight. The work is on the screen in front of the user,
in their own browser window, rather than a silent file read or a background protocol call. The
question is whether screen and UI automation can actually obtain the session, and at what cost.

The answer splits in two, and it is worth keeping the two apart. Reading the cookie value off the
screen does not work (the next section). But a reframing does: never read the cookie, fetch what the
cookie buys. That one is viable inside a narrow envelope, and the rest of the record is mostly about
it.

## Decision

Split the question, because the answer differs for the two halves.

Do not read the cookie off the screen. Driving the developer-tools panel to copy a session cookie
value, by OCR or by the clipboard, is not reliable (the next section), so pixel or panel cookie
extraction stays rejected.

Prototype, as an explicit last resort, a method that never reads the cookie at all: drive the
browser's address bar to GET `view-source:<url>`, let the browser send the session cookie itself,
and read the response body back. The first read tried UI Automation `TextPattern` on the document,
which on Chrome exposed only the browser frame, not the page body (measurement below). The read was
then redone around that: select all on the `view-source` page and copy with the browser's own
Ctrl+A/Ctrl+C, then read the body off the clipboard. That read is verified end to end by the
Windows-VM run (local and CI), and on macOS on a hosted macOS runner. The prototype runs on Windows
and macOS, and on Linux through ADR 0009's Wayland backend, shipped as its own `ssoxy-ui` binary
(marked experimental), and it does not change the other methods.

## Why reading the cookie off the screen does not work

### Only one on-screen surface shows a real HttpOnly value

Session cookies are set `HttpOnly` by almost every framework (`connect.sid`, `PHPSESSID`,
`JSESSIONID`, Django's `sessionid`, Rails' `_session_id`), which is a deliberate defence
against cross-site scripting. Page JavaScript cannot read them: `document.cookie` and the
Cookie Store API both omit them, so no amount of driving an ordinary web page yields the
value, and cookies are not drawn on any page to be read off the screen.

The browser's own developer tools are the exception. Chrome's documentation says the cookie
value is shown in DevTools under Application, Storage, Cookies, and that to view a value you
select the row, which shows it in a detail pane below the table; the Network panel shows it in
a request's `Cookie` header. The documentation is explicit that `HttpOnly` cookies appear in
the Application and Network panels even though they are hidden from the console. So the only
on-screen surface that renders a real session cookie value is the developer tools panel. The
browser's settings pages show cookie metadata, not values.

### Getting the value out of the panel is the problem, and it is not reliable

Reading the value off the panel has two routes, and both are weak for real tokens.

Optical character recognition of the value on screen fails on the kind of string a session
cookie is: long, high-entropy, opaque (base64, JWTs, random ids). The table truncates long
values, the detail pane wraps and scrolls, and one misread character silently invalidates the
whole cookie because there is no checksum to catch it. This is not something a better
screenshot fixes; the string carries no redundancy for recognition to lean on.

Selecting the value and copying it to the clipboard is lossless when it works, but copying
from the DevTools cookie table is a long-standing sore point. The most-viewed Stack Overflow
answer on the subject lists a handful of workarounds (double-click then copy, triple-click for
values with delimiters, hold Shift and right-click, or "Copy as cURL" from the Network panel),
and reports that a plain right-click copy "sometimes works, but not if there are delimiter
characters." Session tokens routinely contain `.`, `-`, `_`, `|` and `%`, which are exactly
the characters that break cell selection. Making the copy reliable means scripting the exact
panel layout: where the row is, how many clicks select the full value, which detail field
holds it. That layout is undocumented, changes between browser versions, and differs across
the Chromium forks ssoxy supports (Edge, Brave, Chromium, Vivaldi). A cookie source built on
it is brittle by construction, and when it breaks it can break silently, sending a truncated
or wrong value.

Note that the lossless route, clipboard copy, is also the one whose actual read is not on the
screen. What the user watches is the clicking; the value moves through the clipboard, which is
no more visible than a protocol call. So the route that works best is the one that delivers
the least of the oversight that motivated method 4.

### It does not simply collapse into the DevTools Protocol, but that does not rescue it

A first reaction is that driving the DevTools panel is a worse way to do what method 3 already
does, because the panel is itself a DevTools Protocol client. On current browsers that is not
quite true, and the difference is worth recording.

From Chrome 136 (March 2025), `--remote-debugging-port` and `--remote-debugging-pipe` are
ignored for the default profile unless paired with a non-standard `--user-data-dir`. Google
added this specifically because infostealers had moved to remote debugging to extract cookies
after App-Bound Encryption made the cookie store harder to read. A non-standard data directory
has a different encryption key and no logged-in session, so an external DevTools Protocol
client launched with those flags no longer sees the user's cookies; the user would have to log
in again first. The documented paths back to the real profile are to inject into the running
browser process and start the debugging server from inside it, which is malware tradecraft
ssoxy must never do, or to relaunch the browser in a way that abandons the session.

The in-browser developer tools panel (F12) is not subject to this restriction. It is the
browser's own window talking to its own in-process inspector, and it shows the logged-in
default profile's cookies as it always has. So on Chrome 136 and later, screen automation of
the F12 panel reaches a channel that an external DevTools Protocol client cannot reach on the
default profile without process injection or a forced re-login. That is a real, distinct
capability, not a duplicate of method 3.

It still does not make method 4 viable. The capability is only as good as the extraction, and
the extraction is the unreliable panel-copy above. The narrow niche it uniquely serves (a
current browser's default profile, where the Windows App-Bound wall blocks method 1 and the
Chrome 136 change blocks method 3) is served far better by method 2: a browser extension's
cookies API returns the value as structured data, losslessly, and reads that same logged-in
default profile. Method 4's one exclusive advantage over method 3 is matched, without the
fragility, by method 2.

### It carries the heaviest permission and maturity cost, exactly where it is weakest

Screen automation needs to capture the screen and inject input. The operating systems gate
those capabilities unevenly, and the gate is strongest where the Rust tooling is least mature.

On macOS both actions are gated by the privacy framework (TCC). Screen capture needs Screen
Recording, which a program checks with `CGPreflightScreenCaptureAccess` and requests with
`CGRequestScreenCaptureAccess`; input injection needs Accessibility, checked with
`AXIsProcessTrusted` and requested with `AXIsProcessTrustedWithOptions`. After a denial the
request call silently does nothing and the user has to grant it by hand in System Settings. On
Wayland both actions go through desktop portals, the ScreenCast portal for capture and the
RemoteDesktop portal for input (over libei), each of which shows a consent dialog on use; the
portal design states plainly that it is "not a way around user consent." On Windows and X11
there is no such gate, so a visible window and observable motion are the only honest controls
there, and the binary must not invent a fake prompt that it could also skip.

The maturity of the Rust building blocks runs opposite to the gates. For capture, `xcap`
supports Windows, macOS and X11 but marks Wayland as not fully supported. For input, `enigo`
is solid on Windows, macOS (requiring the Accessibility grant, which it can prompt for) and
X11, and marks both its Wayland and its libei backends experimental. So the two platforms with
the strongest consent story, macOS and Wayland, are where a screen-automation build would be
most permission-heavy and, on Wayland, least likely to work at all.

### The oversight it adds is thin

The case for method 4 is that the user watches the extraction. ssoxy's actual trust
guarantees do not come from watching: they come from keeping cookies in memory, never writing
values to disk or logs, logging names only, and sending them to one named site. A user
watching a browser be driven for a few seconds cannot audit which bytes were captured or where
they went; those come from the same disciplines every method already follows. And as noted
above, the reliable extraction route moves the value through the clipboard, off screen. The
oversight is real for the unreliable route and thin for the reliable one, so it does not buy a
guarantee the other methods lack.

## The viable refinement: fetch the response, not the cookie

Everything above is about reading the cookie. Step around it: do not read the cookie, read what the
cookie buys. `HttpOnly` stops page script from reading a cookie; it does not stop the browser from
sending it. So when the browser navigates to the target URL, it attaches the session cookie itself,
exactly as it does for any click. What is left is to get the response body back out, and the
accessibility tree already carries it as text, with no cookie ever read.

The method in full:

1. Focus the user's own browser and type into the address bar: `Ctrl+L` (`Cmd+L` on macOS), then
   `view-source:<url>`, then Enter. `view-source:` makes the browser render the raw response bytes as text and skips
   Chrome's JSON viewer, so the body is present verbatim and selectable.
2. The browser issues an authenticated GET and renders the body.
3. Confirm the browser settled on that exact `view-source` page by reading the window title (Chrome
   puts the page's URL in its window title, which the window caption on Windows and the
   Accessibility API on macOS both expose, though neither system exposes the page body), so a stale
   previous page or a login redirect to another host is caught before anything is read. In attach
   mode a tab that already shows a view-source page first leaves it for a `data:text/plain` page,
   so that page cannot pass for the new one.
4. Select all and copy with the browser's own `Ctrl+A`/`Ctrl+C`, then read the body off the
   clipboard, not from pixels. A sentinel placed on the clipboard first catches a copy that silently
   did nothing. Validate the body with a JSON parse: a partial or decorated read fails to parse and
   is rejected rather than trusted.

```mermaid
sequenceDiagram
    participant You as You, watching
    participant Browser as Your browser, logged in
    participant Site as The site
    participant Tree as Accessibility tree
    participant ssoxy

    ssoxy->>Browser: Ctrl+L, type view-source:<url>, Enter
    Browser->>Site: GET <url> with your session cookie
    Site-->>Browser: 200, the response body
    Browser->>Browser: Render the raw body as selectable text
    ssoxy->>Tree: Read the window title (confirm the page), not pixels
    ssoxy->>Browser: Ctrl+A, Ctrl+C
    ssoxy->>ssoxy: Read the clipboard, parse as JSON to check it arrived whole
    Note over You,Browser: You see every navigation in your own window
```

### Why this is worth having

- It is the zero-install last resort. It keeps working when both of the other remote paths are shut
  off by policy: remote debugging disabled (`RemoteDebuggingAllowed=false`, or the Chrome 136
  default-profile block above) and extensions blocked. To the browser and the site it is
  indistinguishable from the user working the address bar, because that is what it is.
- It gives the most oversight of any method. The user watches every navigation happen in their own
  window and can stop it. This is genuine here, unlike the clipboard route above, because the body is
  on the screen as it is read.
- It needs the least privilege of the screen approaches. Reading the accessibility tree is not screen
  capture, so it needs no Screen Recording grant on macOS and no ScreenCast portal on Wayland, only
  the input-control grant (macOS Accessibility, the Wayland RemoteDesktop portal) to type the URL. On
  Windows and X11 there is no gate; the honest control is that the window stays visible and the
  typing watchable.

### The envelope, stated plainly

- GET only. The address bar cannot POST, set headers, or send a body. Writes and custom headers need
  the other methods.
- Body only. There is no status line and no response headers, so expiry is inferred the way ssoxy
  already does it: the expected JSON fails to parse because a login page came back instead.
- One request at a time, and slow: a navigation, a lazy accessibility build, and a poll per call.
- JSON bodies in this prototype, because the parse is the integrity check. A non-JSON body has no such
  check and is out of scope for now.

### It is a different shape from the other sources

Methods 1 to 3 hand ssoxy a set of cookies, which the proxy attaches to whatever requests the tool
makes. This method hands back a response body for one GET and cannot attach a cookie to an arbitrary
request, so it does not plug into a cookie source or the jar. Instead `ssoxy-ui` implements core's
Upstream seam directly (`ScreenUpstream`): the proxy drives the browser once per GET it receives,
answering non-GET requests with 405, since the address bar sends no method, headers or body. It is
GET-only and slow by nature, and on Chrome the read step still returns no body, so it is marked
experimental.

### Risks settled, and what stays unverified

- Chromium builds web-content accessibility lazily, only once it detects an assistive client, so the
  first read can come back empty. That mattered only for the first approach below, which read the
  page through UI Automation; the clipboard read does not use the page's accessibility tree.
  (Chromium accessibility docs.)
- `view-source:` of a large page builds an enormous accessibility tree (reported at ~97k nodes for a
  1 MB page) and is slow, which bounds this to small bodies, the API-response case. (Chromium
  accessibility list.)
- Chrome ignores `view-source:` passed as a command-line argument, a separate hardening, so it is
  typed into the address bar in both modes. Launch mode opens a blank window and types it; attach
  mode types it into the window the user focused.
- The first read, UI Automation `TextPattern` on the document, did not work on Chrome: the window was
  found by title, but under it UI Automation exposed only the browser frame (`Pane` and the Find
  `Edit`), with no `Document` and no page text. This matches Chromium's note that its UI Automation
  support is "very limited"; Chrome serves web content over IAccessible2 (MSAA/IA2), not as a UI
  Automation `TextPattern` document. Later measurement (2026-12-01, Chrome 158, ADR 0007) showed the
  page is there after all when UIA is asked for the element of the page's own render widget window
  (`Chrome_RenderWidgetHostHWND`): its first child in the raw view is the page's `Document`, with
  the page text as UIA `Text`. The walk down from the browser window never reaches it. The read
  still goes through the clipboard; reading the `view-source` text there instead is untested.
- The read was redone around that limit: select all on the `view-source` page and copy with the
  browser's own `Ctrl+A`/`Ctrl+C`, then read the body off the clipboard (`arboard`). The browser, not
  ssoxy, extracts the text, so IAccessible2 versus UI Automation stops mattering. The page is
  confirmed by reading the window title rather than the omnibox, which did not surface as a
  reachable UI Automation `Edit` on Chrome; the title carries the settled URL with the scheme
  stripped. This is verified end to end by the Windows-VM run (local and CI).
- The title was first read through UI Automation, from a window found by a title holding the target
  host. A redirect to a login page on another host matched no window, so the read timed out with a
  502 instead of reading as logged out. It is now the caption (`GetWindowTextW`) of the window ssoxy
  types into: the one it launched, or in attach mode the one in the foreground when the read starts.
  On a desktop Chrome the caption equalled the UI Automation name (`<tab title> - Google Chrome`),
  and for another process's window the call returns the stored caption without sending the browser
  a message, so `uiautomation` is no longer a dependency.
- Its limits: it steals keyboard focus while it runs (the `Ctrl+A`/`Ctrl+C` go to the focused
  window), so it cannot run unattended (ADR 0008 adds a notification before a run of reads and a
  report after it, and ADR 0011 asks in a dialog before a run of reads instead); GET and text/JSON bodies only; and `view-source:` of a large page is slow, so
  it is bounded to small bodies, the API-response case. The body also passes through
  the Windows clipboard. The browser writes that copy, and Chrome marks only password and incognito
  copies to stay out of clipboard history, so with history (Win+V) on, Windows may record it. ssoxy
  clears the clipboard after the read and then asks history to delete that entry through WinRT's
  `Clipboard.DeleteItemFromHistory`, warning on stderr when it cannot confirm that history kept
  none (ADR 0007, "The clipboard", has the details and measurements). Its own sentinel writes are
  marked to stay out of history. A program watching the clipboard still sees the body for that
  moment, and with the cloud clipboard set to sync automatically, Windows uploads it; unlike
  `ssoxy-capture`, `ssoxy-ui` does not refuse to run then (ADR 0007, "The clipboard").
- What is verified: the platform-independent logic is unit-tested in CI (the `view-source:` URL, the
  JSON-parse integrity check, login-page detection, the settled-URL match that rejects a stale or
  redirected page, and the clipboard sentinel). The OS read itself (launch a browser, inject the
  keystrokes, confirm the page from the window title, read the clipboard back) is verified end to
  end: an end-to-end test drives a real Chrome against the fake upstream (one case reads the planted
  body back; two point at redirects, on the same host and to another one, so the title guard reports
  a logged-out 401 instead of the redirected page's body; one reads through attach mode). It injects
  keystrokes and needs a real interactive desktop, so a hosted Windows runner cannot run it: the
  runner will not deliver synthetic keystrokes to a launched window even once it is foregrounded. It runs instead in a disposable Windows VM, locally and on an Ubuntu
  runner with KVM (`mise run e2e`; see docs/e2e-tests.md), which gives a real console session. The
  cases have been observed green there, locally and on the Ubuntu KVM CI runner. Launch mode
  foregrounds its window and confirms it before each keystroke burst (the Windows foreground dance),
  and fails with a clear message if it cannot.
- macOS reads the same way, with the Accessibility API (`AXUIElement`) in place of UI Automation:
  `enigo` types `Cmd+L`, the URL and Return, the page is confirmed from the window's accessible title,
  and the body is copied with `Cmd+A`/`Cmd+C` and read off the clipboard. The page body is never read
  from the accessibility tree, so both systems share one read. The end-to-end cases pass on a hosted
  macOS runner (macOS 26 on Apple silicon), which is Apple hardware with a logged-in desktop whose
  image already grants Accessibility to the runner. Intel Macs are built and linted, not run: the
  repository's mise toolchain has no Intel macOS build of its build cache. Those runs measured:
  - The accessible title carries the browser name, as on Windows:
    `view-source:127.0.0.1:<port>/plant - Google Chrome`. The window's own title on macOS has no such
    suffix, but the accessible title adds ` - Google Chrome` and, for a named profile, ` - <profile>`. A view-source URL can hold ` - `
    itself, because Chrome shows `%20` as a space, so the guard tries each ` - ` cut from the right
    rather than stripping one suffix.
  - The title comes from the Accessibility API, not `CGWindowListCopyWindowInfo`: since macOS 10.15
    that call leaves out other apps' window names unless the caller has Screen Recording, a grant this
    method avoids. Typing needs Accessibility anyway.
  - Focus: the system-wide `AXFocusedApplication` failed with `kAXErrorCannotComplete`, and
    `NSWorkspace.frontmostApplication` went stale in a command-line process (it still named Chrome
    after Finder took the front). Each app's own `AXFrontmost` attribute stayed accurate, and setting
    it brought Chrome back after Finder took the front. Launch mode uses it the way the Windows code
    uses the foreground dance.
  - The grant belongs to the app that runs ssoxy-ui, usually the terminal, not to ssoxy-ui: macOS
    attributes a command-line tool to its responsible app. On the runner, ssoxy-ui had no grant of its
    own and inherited the runner's. So the grant also covers everything else that app runs, which the
    user should know before allowing it. `enigo` shows the system prompt the first time; until the
    user allows it, ssoxy-ui stops with a message saying where to allow it, and it never edits TCC
    itself.
  - Attach mode lists the named browser's processes by executable path and checks, before every
    keystroke burst, that one of them is the frontmost app. So on macOS it refuses rather than type
    the URL into a terminal, and stops if the user switches apps between bursts (it checks again
    before Return). The end-to-end test covers that refusal with Chrome running but not in front.
    Once an update replaces the browser's executable on disk, the running browser's path can no
    longer be read: the hosted runner's Chrome updated itself mid-run, and attach mode reported it
    not running. The process name is the fallback then.
  - The frontmost check passes any window of the browser's process, including DevTools in its own
    window, where `Cmd+L` may focus no address bar. So after `Cmd+L` both modes wait, up to the
    read's `--timeout`, for the focus to land on a text field, by accessibility role, whose parents
    reach the window without passing an `AXWebArea`. A page cannot place a field outside its web
    area, a role is not localized, and a walk that stops short counts as a page. Every read in the
    end-to-end tests passes the check. The refusal is not a stable end-to-end case: an undocked
    DevTools window was refused in four runs out of five, and in the fifth `Cmd+L` reached the
    inspected window's address bar, which the check let through. The check proves a text field in
    the browser's own interface, which after `Cmd+L` is the address bar; another such field that
    keeps focus through `Cmd+L` would pass. A Chrome `--app` window turned out to have a working
    address bar. Vivaldi draws its interface as a web page, so the check is skipped for it; not
    tested.
  - The shortcuts need a Latin keyboard layout. `enigo` turns `l`, `a` and `c` into key codes through
    the active layout, and when that layout has no such key (Russian, Greek and other non-Latin
    layouts) it falls back to the A key, so Cmd+L and Cmd+C both become Cmd+A. With focus in the
    page, the address-bar check then stops both modes before the URL is typed; otherwise the copy
    times out. Not tested live; read from `enigo` 0.6.1's source.
  - The clipboard caveat on macOS: ssoxy clears the clipboard after the read, even a failed one, but
    a clipboard history or manager may already hold a copy, and with Handoff on, Universal Clipboard
    may already have offered the body to the user's other Apple devices. ssoxy's own sentinel writes
    carry `org.nspasteboard.ConcealedType`, which clipboard managers that follow nspasteboard.org
    skip; the browser's copy carries no such mark, and macOS offers no way to remove it afterwards.
  - Not verified: Apple is moving programmatic reads of the general pasteboard behind a privacy
    alert (`NSPasteboard.AccessBehavior`). If a macOS release turns it on by default, each read may
    prompt on behalf of the terminal, and a "Don't Allow" would make every read time out. The runs
    above are on macOS 26, and no hosted image of a later release exists yet to test.
  - A local macOS VM was considered and rejected. dockur/macos runs macOS in a container, but its
    own documentation permits it only on Apple hardware, its install is manual (Disk Utility, the
    installer, Setup Assistant), and its OpenCore configuration keeps SIP on, which blocks pre-seeding
    the Accessibility grant into the system TCC database. A hosted macOS runner has none of those
    problems.
- Attach mode, on both systems: the tab may still show an earlier view-source page, and Chrome keeps
  a page's title until the next page commits, so on a slow server the old title settled first.
  Measured before the fix with a page that answers after 3 seconds with a new body each time: on
  macOS a second read of it returned the first body, and on Windows reading it after another page
  read as logged out. When the tab shows a view-source page, attach mode now first leaves it for a
  `data:text/plain` page and waits for the title to change, so the next view-source title can only
  be the new page's. Not `about:blank`: Chrome selects a blank page's address bar on its own once it
  loads. The end-to-end test reads a slow page after another one and then again, on Windows and
  macOS. On Windows attach mode checks that the window it started with stays in the foreground, but
  not that it is the browser.
- Typing right after a navigation lost the start of the URL on Windows. Chrome passes `Ctrl+L` to
  the page before it focuses the address bar, and a page that just loaded answers slowly, so the
  first keys reached the page. In the Windows VM the address bar then held
  `iew-source:http://127.0.0.1:<port>/slow`, and Enter sent it to the search engine (read back from
  the window title and a QEMU screendump). So on Windows the address bar's text is copied back
  before Enter, and Enter is pressed only on the exact URL; otherwise Escape restores the address
  bar and the URL is typed again, up to three times. macOS waits for the address bar to have focus
  instead, which the address-bar check needs anyway.
- Linux, on Wayland, reads the same page another way: keys go through the desktop's RemoteDesktop
  portal, and the window title, the address bar and the page text are read over AT-SPI, so nothing
  passes through the clipboard. It passes the same cases in GNOME and KDE Plasma containers, locally
  and on CI. ADR 0009 records that design; X11 is not supported.

## How the four methods compare

| Method | How it reads the session | What enforces consent | OS screen or input gate | Robustness | On-screen to the user |
|---|---|---|---|---|---|
| 1. Cookie-store reader (today) | Decrypts the cookie database in process | OS file permissions; macOS Keychain Allow; Windows v20 needs elevation | none | high, structured | no |
| 2. Companion extension | The browser's cookies API, sent over native messaging | the browser's extension install and permission prompt | none | high, structured | partly; install and icon are visible, the read is not |
| 3. DevTools Protocol client | Calls the cookie APIs over the protocol | a debug endpoint and its own consent step; blocked on the default profile from Chrome 136 | none | high, structured | can be, with a visible window |
| 4a. Read the cookie off the screen | OCR or clipboard-copy the value from the DevTools panel | OS screen-capture and input grants | macOS and Wayland yes; Windows and X11 no | not viable; OCR lossy, panel copy unreliable, per-version UI | yes |
| 4b. Fetch the response via the address bar | Type `view-source:<url>`, copy the body with the browser's own select-all | OS input-control grant only, no screen capture | macOS and Wayland (input only); Windows and X11 no | envelope is narrow (GET, body only, slow); read verified end to end via clipboard on Windows (local + CI VM e2e) and macOS (hosted macOS runner), and via AT-SPI on Linux Wayland (GNOME and KDE containers, ADR 0009) | yes, every navigation |

Method 1 is the most robust and the least visible, and hits the Windows App-Bound wall and the
locked-database problem. Method 2 is robust and reaches the live logged-in profile, at the cost of an
install. Method 3 is robust where it can attach, but Chrome 136 cut it off from the default profile.
Method 4a does not work. Method 4b is the only one that is on screen end to end, the only one that
reaches the default profile with neither an install nor a remote-debugging switch, and the only
screen approach that needs no Screen Recording grant. Its price is the narrow envelope (GET only,
body only, one at a time, slow), and it steals keyboard focus while it runs. On Chrome the body is
read by the browser's own select-all and copy, since UI Automation does not expose the page body.

## Consequences

- Reading the cookie off the screen (4a) is not built and should not be. ssoxy keeps the three
  cookie-source methods as its real options.
- The 4b prototype ships as its own experimental `ssoxy-ui` binary, so it is off every other
  method's path. `enigo`, `arboard` and `windows` sit behind
  `[target.'cfg(windows)'.dependencies]`, and `enigo`, `arboard`, the objc2 Accessibility bindings
  and `libc` behind `[target.'cfg(target_os = "macos")'.dependencies]`, and `ashpd` and `zbus`
  behind `[target.'cfg(target_os = "linux")'.dependencies]`; they link into no other binary, so
  other platforms and the other methods are unaffected. It never reads a cookie and takes no
  screen-capture dependency.
- It is verified end to end on Windows, via the browser's own select-all and copy read off the
  clipboard, by the Windows-VM run (local and CI), on macOS by the same cases on a hosted macOS
  runner, and on Linux, reading the page over AT-SPI, in GNOME and KDE Plasma containers. It stays
  experimental: it steals keyboard focus while running, is GET and text/JSON only, and is slow on
  large bodies. The end-to-end tests exercise it against a real Chrome with `mise run e2e` and
  `mise run e2e:wayland` (see docs/e2e-tests.md).
- Shape to keep if it goes further. The method is a separate axis from `--browser`: it drives one of
  the existing browsers, so which browser and which method are different questions. The prototype
  reflects this with a `--browser` plus a dedicated subcommand, rather than a `BrowserKind::Screen`
  value that would lose the browser.
- The hard limits still bind any future work: go through the macOS TCC and Wayland portal prompts and
  never suppress, auto-approve or hide them; add no fake prompt on Windows or X11 where the OS has
  none; keep the window visible and the typing watchable; never log, print or persist a cookie value.
  This method helps there: it reads the clipboard (on Linux, the accessibility tree) and the window
  title, not pixels, so it needs the input-control grant only, not Screen Recording.
- Next steps, now that the Windows, macOS and Linux reads are verified end to end:
  widen beyond JSON bodies. Reach for an IAccessible2 reader only if the clipboard read proves inadequate (for
  example if a fork copies decorated text); the clipboard route sidesteps the UI Automation blocker,
  so it is not needed today.

## Sources

- Chrome DevTools, "View, edit, and delete cookies":
  <https://developer.chrome.com/docs/devtools/application/cookies>
  (the cookie value is shown by selecting the row; the panel shows HttpOnly cookies).
- "How to copy cookies in Google Chrome?", Stack Overflow:
  <https://stackoverflow.com/questions/12908881/how-to-copy-cookies-in-google-chrome>
  (copying a value from the cookie table is unreliable, especially with delimiter characters).
- Chrome for Developers blog, "Changes to the Chrome user data directory and remote debugging",
  Will Harris, 17 March 2025:
  <https://developer.chrome.com/blog/remote-debugging-port>
  (from Chrome 136, remote debugging switches are ignored on the default data directory;
  motivated by infostealers using remote debugging for cookie theft).
- SpecterOps, "Return of the Cookie Monster", 13 August 2026:
  <https://specterops.io/blog/2026/08/13/chrome-devtools-protocol-cookie-theft/>
  (reaching the default profile over the protocol after Chrome 136 requires in-process
  injection or a relaunch that drops the session).
- `xcap` screen-capture crate (platform support, Wayland not fully supported):
  <https://github.com/nashaofu/xcap>
- `enigo` input-simulation crate (platform support; Wayland and libei experimental; macOS
  Accessibility permission): <https://github.com/enigo-rs/enigo> and
  <https://docs.rs/crate/enigo/latest/source/Permissions.md>
- Apple Developer, `CGPreflightScreenCaptureAccess` and `CGRequestScreenCaptureAccess`:
  <https://developer.apple.com/documentation/coregraphics/cgrequestscreencaptureaccess()>
  (Screen Recording check and request). Accessibility uses `AXIsProcessTrusted` and
  `AXIsProcessTrustedWithOptions`.
- XDG Desktop Portal, RemoteDesktop interface (Wayland input injection over libei, behind a
  consent dialog):
  <https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop>
- Microsoft, `GetWindowTextW` (how the Windows read gets the window title; for another process's
  window it returns the stored caption without sending a message):
  <https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getwindowtextw>
- Chromium accessibility, technical documentation (web-content accessibility is built lazily once an
  assistive client is detected, and "IAccessibleEx and UI Automation (very limited)" on Windows):
  <https://www.chromium.org/developers/design-documents/accessibility/>
- Chromium accessibility list, view-source generates an enormous accessibility tree:
  <https://groups.google.com/a/chromium.org/g/chromium-accessibility/c/wRwiEHeMAwA>
- Chromium, the accessible window title (tab title, then the browser name, then a named profile):
  `BrowserView::GetAccessibleWindowTitleForChannelAndProfile` in
  <https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/ui/views/frame/browser_view.cc>
  and `IDS_ACCESSIBLE_WINDOW_TITLE_WITH_PROFILE_FORMAT` in
  <https://chromium.googlesource.com/chromium/src/+/main/chrome/app/generated_resources.grd>. The
  window's own title has no app-name suffix on macOS:
  <https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/ui/window_metadata/window_metadata_controller.cc>
- Chromium, how a view-source tab's title shows its URL (`%20` as a space; `http://` dropped,
  `https://` and `www.` kept): `NavigationEntryImpl::GetTitleForDisplay` in
  <https://chromium.googlesource.com/chromium/src/+/main/content/browser/renderer_host/navigation_entry_impl.cc>
  and `FormatViewSourceUrl` in
  <https://chromium.googlesource.com/chromium/src/+/main/components/url_formatter/url_formatter.cc>
- `objc2-application-services` (the macOS Accessibility bindings the prototype uses to read the
  window title and bring the browser to the front): <https://docs.rs/objc2-application-services>
- "Enabling Screen-Recording API in Catalina (kCGWindowName)", Stack Overflow (window names from
  `CGWindowListCopyWindowInfo` need Screen Recording since macOS 10.15):
  <https://stackoverflow.com/questions/59337022/enabling-screen-recording-api-in-catalina-kcgwindowname>
- GitHub's macOS runner image pre-grants Accessibility in TCC to the runner agent and `/bin/bash`:
  <https://github.com/actions/runner-images/blob/main/images/macos/scripts/build/configure-tccdb-macos.sh>
- dockur/macos (only for Apple hardware per its EULA note; manual install):
  <https://github.com/dockur/macos>; its OpenCore configuration ships `csr-active-config` zeroed,
  SIP on: <https://github.com/dockur/macos/blob/master/assets/config.plist>
