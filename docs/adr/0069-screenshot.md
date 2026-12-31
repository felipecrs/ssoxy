# ADR 0069: A picture of a page comes from ssoxy's own browser

Status: accepted (2026-12-16), for [#332](https://github.com/felipecrs/ssoxy/issues/332). Adds one
tool, `screenshot`, and one exception to [ADR 0030](0030-extension-loads-every-page.md) and to
[ADR 0068](0068-the-browser-that-loads-the-pages-is-not-the-one-the-session-is-in.md)'s rule that
`render` is the one switch between the user's browser and ssoxy's.

## Context

The owner asked for agents to take a picture of a page, or of one section of it (#332). Without
ssoxy an agent has three ways, all bad: ask the user to take it and paste it back, use the agent
host's own browser, which has none of the user's sessions, or use Claude in Chrome, which hands the
agent far more than the picture. The uses named were seeing how something looks to a person
(something the agent built or changed) and taking a chart, such as a Grafana panel, for a document.

ssoxy has said "never a screenshot" since [ADR 0017](0017-web-tools.md): a page costs a few hundred
tokens as Markdown and about 1,400 as a 1280×800 picture ([ADR 0019](0019-agent-actions.md)
measured it), and spending tokens by default is the thing ssoxy exists to avoid. So the picture is a
tool of its own, which an agent calls when text won't do, and `fetch` stays the default.

## Decision

**`screenshot`** (`ssoxy web screenshot <url> --output <file>`, and the MCP tool) loads the page as
`fetch` does, under the same checks, and takes a picture of it.

| Argument | Meaning |
|---|---|
| `selector` | A CSS selector. The picture is of the first element it matches, at its own size, scrolled to nowhere: the browser draws it where it is (`captureBeyondViewport`). The page waits for a match as it waits for a site's `ready` selector. Without one, the page. |
| `full_page` | The page from its top, to its whole height. |
| `width`, `height` | The window the page lays out in: 1280×800, which is what ADR 0019 measured. 200 to 3,840 each, so a phone's 375 and a 4K screen's 3,840 are both there. |
| `format` / the file's ending | PNG, or JPEG at quality 80, which was 117 KB where the PNG was 251 KB for a busy dashboard. |

- **Only ssoxy's own browser takes it**, with `Page.captureScreenshot`. The user's browser gives a
  picture of a tab only through `chrome.tabs.captureVisibleTab`, which needs the tab in front in its
  window (it would change what the user sees, and shows nothing past the window or outside an
  element, so the extension would scroll the user's page) or through `debugger`, which the main
  extension never gets ([ADR 0002](0002-browser-extension.md), AGENTS.md). Either also changes the
  extension, and every change to it waits for a store review while a new binary has to work with the
  one users have ([ADR 0029](0029-cheap-to-maintain.md)). So nothing of the extension changes.
- **Under `extension` with no `render`, ssoxy starts a browser of its own for this tool alone.**
  Failing there would leave `screenshot` to those who moved every page to ssoxy's browser with
  `render`, which the owner, whose pages load in their own, did not want. The browser is the one
  `--browser` or the config names when it is Chromium-based, else the first installed, as for
  `cookies`. The session comes through the extension as under `render`: copied in at a sign-in page,
  for a host in `allow` that the user allowed in the extension, and any other host loads with none.
  The other tools are unchanged, and `crates/webtools/tests/no_fallback.rs` still holds: the browser
  of the user's `Web` never starts ssoxy's, and the second `Web` is a different one (`Web::pictures`).
  Only `screenshot` and `mcp` build it, and a source test (`no_fallback.rs`) fails when another file
  reads it. A site that loads only in the user's browser (`"browser": "user"`) has no picture:
  it is `unsupported`, not the `extension_required` that ssoxy's own browser would answer, which
  tells the user to use the method they already use.
- **A picture is no way around a check.** A captcha, a sign-in or a consent page is `needs_user`,
  with no picture of it, by the rule `fetch` has: a page with over 1,500 characters of text is not
  taken for a wall that only asks, and is pictured. A picture of a wall is what the person sees, and
  holds no session of its own. A page that answers an error is pictured, with a warning: its error page
  is what a person sees, and an agent checking something it built wants it.
- **The answer is an image, not text.** The MCP tool sends the picture as an image content block
  next to the JSON of its address, title, size and `via`, which holds no bytes. The same bytes as
  base64 in the JSON would be read as text: a 1280×800 PNG of a plain page is 47 KB, which is 63,000
  characters and some 16,000 tokens as text, against about 1,400 as an image. The command line
  saves a file and says where in `path`, and takes its format from the file's ending.
- **The page sees a window of the size asked for and the desktop's screen it always shows**
  ([ADR 0026](0026-own-browser-looks-regular.md)). `Emulation.setDeviceMetricsOverride` would
  otherwise make `screen` the window's, so it passes the screen of the browser's own flags. Chrome
  then reports `availHeight` 1080 where it said 1040 with a taskbar: nothing else changes. Scrollbars
  are hidden for the picture (`Emulation.setScrollbarsHidden`), which takes 15 pixels of the page.
- **Size is capped.** A picture is at most 6,000 pixels each way, and a larger page or element is
  cut at its top left, with a warning. A model downsizes what is larger, and a page that is miles
  long would be megabytes. The page is taken once it is quiet (no request finished, no element added, no change of height
  for 1.2 seconds, 12 at most), and then has up to 5 seconds for its fonts, 5 for the images it loads
  at once and half a second for two frames. A page at a path the marks name (a captcha, a sign-in)
  is refused at once, with no wait.

## Alternatives

- **The user's browser, through `captureVisibleTab`.** Above: it moves the user's tab, and it
  needs a new message in the extension.
- **A second key to choose the browser for pictures.** Not needed: `--browser`, `--render` and the
  config already pick the browser, and the one for pictures follows them. With `--render`,
  `ssoxy web screenshot` uses that browser, as every other tool does.
- **`web.render` as an object** (`method`, `browser`, `profile`), which the issue floated. Not
  adopted: this tool needed none of it, and `render`, `method` and `browser` already say where the
  session is and who loads the pages (ADR 0068's table). A `profile` for the browser that loads the
  pages is the injection into a profile of the user's that ADR 0068 declined, and "quiet" is a tier
  ssoxy tries by itself (`web.quiet`), not a choice. An issue that shows a case these keys can't
  say reopens it.
- **SVG.** It would let an agent restyle a chart, but a page draws most of them on a canvas, and a
  page's `<svg>` needs the styles of the page inlined to be worth anything. Not built; the element
  as pixels is. Tracked in [#335](https://github.com/felipecrs/ssoxy/issues/335).
- **Scrolling to load lazy images before a full-page picture.** It reads a page the way a person
  doesn't (the page sees the scrolls), and a picture that lacks the images below the window says so
  in the docs. Not built. Since 2026-12-27 it is: see the second addendum.

## Consequences

- `ssoxy web screenshot` needs a Chromium-based browser installed. Without one it fails as
  `unsupported`, and `user` says to install one.
- `via.method` is the config's `method` and `via.browser` the browser that took the picture, as
  they are for `render`.
- The local log records the command like any `web` command (`web screenshot`, with the host).
- `crates/webtools/tests/screenshot.rs` takes the pictures in a real Chrome and reads their pixels.
- `Load` stays the size it was, which cost a change elsewhere. The request for a picture
  (`Load::shoot`) is a pointer, and 8 bytes more in `Load` made `Peek` cross clippy's
  `large_enum_variant` limit and made a debug test thread on Windows need 2,101,562 bytes of its
  2,097,152 (`long_errors_reach_the_agent_cut`, and `search_site_uses_a_defined_site` overflowed
  too): 2,037,109 before. A `bool` in place of the pointer, which fits `Load`'s
  padding, measured 2,037,109 again, so the size was the cause. `probe_request`, a path that is
  rarely set, is a `Box<str>` (8 bytes fewer than a `String`) and `Load` has the size it had, which
  measured 2,037,109. The next field that grows it meets the same limit.

## Evidence

Run against the extension of the author's Brave (`--method extension --browser brave`), where
ssoxy's own browser is a headless Brave on a throwaway profile, on Windows 11, 2026-12-16:

| Case | Result |
|---|---|
| `https://example.com`, defaults | 1280×800 PNG, 47,452 bytes, 5 s (4 to 5 s over runs) |
| The same, with a selector that matches nothing | `not_found` after 18 s: it waits for one |
| A busy Grafana dashboard (`play.grafana.org`), window | PNG 251,097 bytes; JPEG 117,082 bytes |
| The same, `--full-page` | 1280×800: the page scrolls inside a container, so the browser sees it as tall as the window |
| One panel below the fold, by `--selector` | 852×258 PNG, 28,486 bytes, 25 s: the dashboard never stops asking, so the 12 s of waiting for quiet are spent |
| An element that isn't there | `not_found`, no image |
| `width` 50 | `invalid_input`: "`width` is 50: it must be from 200 to 3840" |
| MCP `tools/call`, `format: jpeg`, 800×600 | content `text` and `image/jpeg`; `structuredContent` is 199 characters, with no bytes |
| A page of a site in `allow`, with and without it | with: loads with the session (68,831 bytes); without: `site_not_allowed` |

`crates/webtools/tests/screenshot.rs` runs in a real Chrome against a local page and asserts the
pixels: the window's 1280×800, a 375×667 window, an element's rectangle to the pixel, a late element
that the page waits for, a missing one, a 1280×3000 whole page, a JPEG's magic bytes, and an element
cut at 6,000 pixels. It also reads `screen` and the window's size from the page: 1920×1080 and the
window's, as with no picture. Chrome is the browser of that test: Brave randomizes the sizes a page
reads, so they say nothing there.

## Not verified

- A page that needs a session on a site Google runs: `calendar.google.com` was `needs_user`
  (`sign_in`) with the extension's session, because Google rejects a session copied into another
  browser. That is how `render` behaves for `fetch` too, not something this tool adds.
- Google Issue Tracker was `needs_user` with a captcha, from the same mark `fetch` uses (a
  reCAPTCHA script on a page with no text). It was not looked into whether the page asks for one.
- Edge, Chromium, Vivaldi, Linux and macOS. The code uses the CDP calls every Chromium has, and the
  real-browser test runs in CI with Chrome on Linux, macOS and Windows.
- A picture of a page that scrolls to load lazy images, a frame or a shadow root: not handled
  (`screenshot.md` says so).
- The pictures of pages with the author's private sessions (mail, calendar, notes) were checked for
  their size and status, not looked at.

## Addendum (2026-12-17): the page's colour scheme

The owner asked for an agent to be able to ask for a light or a dark picture, and for ssoxy to
start the browser the right way. `screenshot` takes `theme`: `light` or `dark`
(`ssoxy web screenshot --theme dark`). Unset, nothing is sent and the browser keeps its own scheme.

- **How.** `Emulation.setEmulatedMedia` with `prefers-color-scheme`, sent to the tab before it
  navigates, next to the window's size (`Tab::size`). The emulation belongs to the tab, so it holds
  across a redirect and a script's own navigation, and the page's first script and first paint see
  the one answer: a `matchMedia('(prefers-color-scheme: dark)')` read in `<head>` is already true
  and its `change` event never fires. A page's CSS, its script, the canvas of a page that says
  `color-scheme: light dark`, and the browser's form controls all follow it. A frame of another
  site follows too, though it runs in a process of its own (the pair of hosts ADR 0026 measured the
  user-agent override not reaching): `/frame`, which frames `/dark` from `localhost` in a
  `127.0.0.1` page, had its box green in the dark and red in the light. The scheme asked for is
  also not left behind: a call with none, made after each scheme, drew what one made before any.
- **No launch flag.** `--force-dark-mode` and `--blink-settings` would set it for the whole
  browser, and ssoxy's own browser is one process that serves every call until it has been idle for
  a few minutes: a call for the other scheme would restart it, and two calls at once could not
  differ. The emulation does what the flag would for the page, which is all a headless picture
  holds: there is no browser chrome in it. So the browser starts as it always did, and `theme` is
  per call, under every method (the picture is always taken in ssoxy's own browser, so the user's
  browser and its theme are never touched).
- **Unset is the system's, not light.** Headless Chrome follows the operating system: with
  Windows 11's apps theme set to dark, a page with a dark style came out dark with no `theme`. An
  agent that wants a light picture on such a machine has to ask for one, which is why `light` is a
  value and not the absence of one.
- **`dark` asks the page; it doesn't darken it.** A page with no dark style stays as it is.
  `Emulation.setAutoDarkModeOverride` (Chrome's automatic dark mode for web contents, experimental
  in the protocol) would darken it, and was measured as a third value (`dark-forced`) and
  **not offered**:
  - It is not what a person sees. Chrome's auto dark mode is off by default on desktop, so a
    picture of what the user sees of a page that has no dark style is a light page.
  - It is Chrome's guess, surface by surface: on a white page with a red box it made the
    background #121212 and a text area #3b3b3b, and left the box red. It skipped a page that had its
    own dark style (the same #123456 as with the emulation alone).
  - The method is marked experimental in the protocol, and a third value can be added later
    without breaking the two; an issue that shows a need reopens it.
- **One limit, measured: the `Sec-CH-Prefers-Color-Scheme` hint.** A site that asks for it
  (`Accept-CH` and `Critical-CH`) and picks its scheme on the server is told the system's on the
  page's own request, not the one asked for: with `light` asked on a dark system, the page's request
  said `dark` and the favicon's said `light`. The protocol's emulation reaches
  the renderer and not the browser process that writes that header. Setting the header ourselves
  (`Network.setExtraHTTPHeaders`) would send it to every host, which no browser does and a bot
  check could see (ADR 0026), and restarting the browser for each scheme is the flag's cost again.
  A site that asks for the hint is rare, so it is a line in the docs and not code.
- **No field in the answer.** The agent asked for the scheme, so an echo says nothing it doesn't
  know. What it could not know, whether the page followed, the browser can't say either: a page with
  no dark style looks the same either way. `theme` is in the documentation and the tool's schema,
  and not in the failure path.

Measured 2026-12-17 in Chrome 159.0.8154.107, headless on a throwaway profile, on Windows 11 with
its apps theme set to dark, against pages served from a local port. `/dark` has
`@media (prefers-color-scheme: dark)` rules, a `color-scheme: light dark` meta and a script that
reads `matchMedia` in `<head>` and on load:

| Page | Asked | What the script read (head, load) | Background | Box |
|---|---|---|---|---|
| `/dark` | `light` | false, false | white | red |
| `/dark` | `dark` | true, true | #123456 | green |
| `/dark` | nothing | true, true | #123456 | green |
| `/dark`, after a script's `location.replace` | `dark` | true, true | | |
| `/plain` (`color-scheme: light dark`, no CSS) | `light` | | white, text area white | |
| `/plain` | `dark` | | #121212, text area #3b3b3b | |
| a page with no dark style | `dark` | | white | red |

`crates/webtools/tests/screenshot.rs` asserts these pixels, and for an element (`--selector`) and the
whole page (`--full-page`) as well, so it fails if the emulation isn't applied. It allows the
browser's own greys (the canvas, a text area) 2 per channel, as they were measured on Windows only;
the colours the page sets itself are exact.

| Auto dark mode (`setAutoDarkModeOverride`) | Background | Box | Text area |
|---|---|---|---|
| a page with no dark style, `dark` emulated | white | red | white |
| the same, with auto dark mode | #121212 | red | #3b3b3b |
| a page with its own dark style, with auto dark mode | #123456 | green | none |

The hint: a local page that answers `Accept-CH: Sec-CH-Prefers-Color-Scheme` and
`Critical-CH: Sec-CH-Prefers-Color-Scheme`, one browser for each `theme`, and the header of each
request it got:

| Asked | The page's request, as the browser retried it | The favicon's request |
|---|---|---|
| nothing | `dark` | `dark` |
| `light` | `dark` | `light` |
| `dark` | `dark` | `dark` |

Not verified: Brave, Edge and Vivaldi (the call is CDP's, which every Chromium has; the test runs
in CI with Chrome on Linux, macOS and Windows); a system that is light, which the test doesn't
need (its unset case compares what the page read with what it drew).

## Addendum (2026-12-27): a full page that scrolls inside an element

For [#334](https://github.com/felipecrs/ssoxy/issues/334): `full_page` took the document's height,
so an app that scrolls a box of its own gave the window, and what loads only when seen was missing.

- **One pane holds the page** when the document is no taller than the window and exactly one visible
  scroll container takes a quarter of the window or more, and takes over half of it. A narrow menu doesn't
  count; two panes side by side do, and neither is picked. A container inside another counts as the
  outer one.
- **The window grows by what the pane hides**, and the picture is the page's, as before. A box whose
  height follows the window's grows to show all it holds, what loads when seen loads, and no style
  of the page is touched. A box that gains less than half of what the window did (a fixed or capped
  height) has the window put back, or most of the picture would be blank. One of a share of the
  window's (`70vh`) stays partly cut.
  Lengths set from the window's height (`vh`) grow too.
- **No pane to pick** keeps the old picture, with a warning when a container takes a quarter or more.
  `selector` with `full_page`, which ignored `full_page` before, grows the window by what the matched
  element hides, whatever the document's height.
- **Without a `selector`, a document taller than the window is not grown** (a `100vh` banner would
  fill the picture), locked with `overflow: hidden` or not. It is scrolled through once, a window at a time, at most 6,000 pixels, and back to the top. This reverses the
  alternative above: `loading=lazy` images could be asked for without scrolling (they are set to
  `eager`, so that the picture waits for them), but a box a script paints once an
  `IntersectionObserver` sees it stayed empty in the test without the scroll.
- **Bounded.** The window grows once and the scroll stops at 6,000 pixels, so a list without end
  stops. `warnings` says when the pane still scrolls afterwards. Only the pane is looked at again: a
  container inside it, one under a quarter of the window, or a child of the element `selector` names
  can be cut with no warning. Looking at every container again is more code for cases no issue has
  shown.

`crates/webtools/tests/screenshot.rs` covers each case in Chrome 159 on Windows 11: pictures with
`full_page` of its local pages took 3.0 to 5.5 seconds, where the window's took 2.6 to 3.7. Not
verified: a real app, and a pane inside a frame or a shadow root, which is not looked for.

## Addendum (2026-12-31): no copy before a page asks, and the answer says so

[#467](https://github.com/felipecrs/ssoxy/issues/467): `fetch` of a store page showed the account's
name, and a picture of another page of it two minutes later said "sign in"; a second store showed one
import tax in `fetch` and another in `screenshot` at the same price. Under `extension` with no
`render`, `fetch` reads in the user's browser, which is signed in, while the picture's browser copies
the session only at a sign-in page. A page that shows a signed-out visitor another price asks nobody
to sign in, so it was pictured signed out without a word.

Copying the session before every load was written and then dropped in review
([#474](https://github.com/felipecrs/ssoxy/pull/474)): a site that rotates its session token, as
Grafana does (see the recipe's "Session token rotation"), can sign the user's browser out when a
second browser uses the same session, and Google rejects a copied one (above). A picture is not worth
signing the user out. So the sign-in page stays the only thing that copies it, and a picture taken
with no copy says so in `warnings`, with why: the site's `session_paths`, a redirect link, another
host than the one asked for, or no sign-in page of a host in `allow`. A copy made for an
earlier call stays in ssoxy's browser for the run, and a picture of a page its cookies reach carries
no warning, though the copy may be out of date.

So `screenshot` of a signed-out-looking store page still looks signed out: the answer now says it may
differ from `fetch`, and `fetch` is where to read the user's price.
