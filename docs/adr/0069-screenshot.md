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
  in the docs. Not built.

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
