# ADR 0004: Screen and UI automation as a cookie source

Status: proposed (2026-11-28). Recommendation: do not implement. A draft record for the
owner to accept or reject.

## Context

ssoxy attaches the current user's browser session to a local tool. It needs the real cookies
the browser would send to a site, including the session cookie, which is almost always
`HttpOnly`. Four ways to get those cookies have been considered, each meant to be an explicit
choice the user makes, with no silent fallback between them:

1. Read and decrypt the browser's cookie store in process. This is what ssoxy does today
   (`src/cookies/mod.rs`, via `rookie-cookies`).
2. A companion browser extension that calls the browser's own cookies API and hands the
   result to ssoxy over native messaging. On its own branch.
3. A client that speaks the browser's DevTools Protocol and calls the cookie APIs. On its own
   branch.
4. Drive the user's own browser through screen capture and synthetic input, so the user can
   watch the extraction happen. This record evaluates method 4.

Method 4 is attractive for one reason: oversight. The extraction is on the screen in front of
the user, in their own browser window, rather than a silent file read or a background
protocol call. The question this record answers is whether screen and UI automation can
actually obtain the real session cookies, and at what cost, before any code is written.

## Decision

Do not implement screen or UI automation as a cookie source. Keep the three other methods.

Screen automation can reach the session on current browsers through one narrow path, but it
cannot do so reliably, and where it is uniquely capable the companion extension already covers
the same ground with structured, lossless data and a weaker permission footprint. The
oversight it offers is partly appearance rather than a stronger guarantee than ssoxy's
existing in-memory, names-only handling. The research is recorded here so the choice is not
revisited from scratch.

## Reasons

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

## How the four methods compare

| Method | How it reads the session | What enforces consent | OS screen or input gate | Robustness | On-screen to the user |
|---|---|---|---|---|---|
| 1. Cookie-store reader (today) | Decrypts the cookie database in process | OS file permissions; macOS Keychain Allow; Windows v20 needs elevation | none | high, structured | no |
| 2. Companion extension | The browser's cookies API, sent over native messaging | the browser's extension install and permission prompt | none | high, structured | partly; install and icon are visible, the read is not |
| 3. DevTools Protocol client | Calls the cookie APIs over the protocol | a debug endpoint and its own consent step; blocked on the default profile from Chrome 136 | none | high, structured | can be, with a visible window |
| 4. Screen and UI automation | Drives the F12 cookie panel, reads the value by OCR or clipboard | OS screen-capture and input grants | macOS and Wayland yes; Windows and X11 no | low; OCR lossy, panel copy unreliable, per-version UI | yes, the motivation |

Method 1 is the most robust and the least visible, and hits the Windows App-Bound wall and the
locked-database problem. Method 2 is robust and reaches the live logged-in profile, at the
cost of an install. Method 3 is robust where it can attach, but Chrome 136 cut it off from the
default profile. Method 4 is the only one that is on screen end to end and the only one that
reaches the default profile without either an install or the restrictions above, and it is by
some distance the least reliable and the most permission-heavy.

## Consequences

- ssoxy ships methods 1 to 3 and does not drive the browser UI. SECURITY.md records why in one
  short section, so the reasoning is discoverable without this ADR.
- No `src/screen/` module, no screen-capture or input-injection dependency (`xcap`, `enigo`),
  and no new OS permission handling enter the tree. The hooks in `src/config.rs` and
  `src/cookies/mod.rs` that a method adds are not added for method 4.
- If method 4 is ever revisited, two things from this research should carry over. First, the
  selection shape: screen automation drives one of the existing browsers, so the method is a
  separate axis from `--browser` (for example `--via screen`), not a value of `--browser`;
  folding it into the browser enum, as a browser-valued method can be, would lose the
  information about which browser to drive. Second, the hard limits are not optional: go
  through the macOS TCC and Wayland portal prompts and never suppress, auto-approve or hide
  them or the macOS capture indicator; add no fake prompt on Windows or X11 where the OS has
  none; keep the window visible and the motion observable; and never log, print or persist a
  cookie value, names only, as the rest of ssoxy does.
- The weak point to re-test before any such work is the only one a prototype could change: can
  the full value of a real session cookie be copied out of the DevTools cookie panel
  losslessly, across the supported Chromium forks and their current versions, without scripting
  per-version layout. The sources here say no with enough confidence that building the capture
  and permission stack first would be premature. A prototype cannot make an unreliable
  extraction reliable, which is why none was built for this record.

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
