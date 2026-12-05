# ADR 0023: ssoxy's own browser looks like a regular browser

Status: proposed (2026-12-05). Supersedes ADR 0017's "ssoxy does not hide that its browser is
automated".

## Context

ADR 0017 kept every automation mark on ssoxy's own browser, and measured what it cost: Chrome
driven over `--remote-debugging-pipe` sets `navigator.webdriver`, its headless mode names itself
`HeadlessChrome`, and Google and DuckDuckGo answer it with a captcha. Agents then fall back to the
user's browser, or to screenshots, for pages a person reads without trouble.

On 2026-12-05 the owner lifted that rule: ssoxy may hide the marks of automation, so agents read
pages instead of parsing screenshots. What stays out is unchanged: solving or working around a
captcha, proxy or identity rotation, and dropping the per-host pace.

What gives the dedicated browser away, measured on a local lab page (`crates/webtools/tests/stealth.rs`)
with Chrome 158.0.8127.108 on Windows 11, headless over the pipe, on a throwaway profile, through
`Browser::open` as ssoxy-webtools loads pages. The page reads each mark in the main frame, an
iframe and a worker, and the headers its request carried:

| Mark | Before | After |
|------|--------|-------|
| `navigator.webdriver`, page and iframe | `true` | `false` |
| User agent: `navigator`, `User-Agent` header, iframe, worker | `HeadlessChrome/158.0.0.0` | `Chrome/158.0.0.0` |
| Client hints: `brands`, `fullVersionList`, `Sec-CH-UA` | Chromium, Google Chrome | the same |
| Screen, window | 800x600, 780x580 | 1920x1080, 1920x1040 |
| Plugins, `window.chrome`, notification permission | 5, an object, consistent | the same |
| A DevTools client reading console messages (`Runtime.enable`) | no | no |

So two marks are headless mode's own: the user agent's `HeadlessChrome`, and the 800x600 screen
no desktop has. One is automation's: `navigator.webdriver`. New headless mode is the real Chrome
browser ([Chrome's docs](https://developer.chrome.com/docs/automation-and-testing/headless)), so
the rest (plugins, `window.chrome`, the GPU's WebGL renderer, the client hints) is already the
browser's own.

## Decision

ssoxy's own browser shows sites what the same browser shows with a window. It changes only the
marks above, by Chrome's own flags first and the DevTools protocol only where a flag can't:

- `--disable-blink-features=AutomationControlled`. Chromium turns the `AutomationControlled`
  Blink feature, which is `navigator.webdriver`, on for `--headless`, `--enable-automation` and
  `--remote-debugging-pipe`
  ([content/child/runtime_features.cc](https://chromium.googlesource.com/chromium/src/+/HEAD/content/child/runtime_features.cc));
  the flag turns it off again, in every frame.
- `--screen-info={1920x1080}` and `--window-size=1920,1040`: a common desktop screen, and a
  window that fills it less a taskbar.
- The user agent, by `Emulation.setUserAgentOverride` on each tab. A `--user-agent` flag would
  need the browser's version before it starts, and an override that names no client hints turns
  them off (`navigator.userAgentData` empty, no `Sec-CH-UA`), itself a mark. So when it starts,
  ssoxy reads the browser's own user agent (`Browser.getVersion`) and its own client hints
  (`navigator.userAgentData.getHighEntropyValues`, on `chrome://version`, as an empty tab isn't a
  secure context), changes `HeadlessChrome` to `Chrome`, and gives both to every tab it opens.
  Any `Headless…` brand becomes the browser's own (Google Chrome, Microsoft Edge, Brave), or goes
  for browsers that brand themselves as Chromium alone. The override reaches the tab's frames and
  dedicated workers and the requests they make.
- No script injected into pages (`Page.addScriptToEvaluateOnNewDocument`): no mark is left that
  needs one, and patched JavaScript is a mark of its own (an overridden
  `Function.prototype.toString`, a getter where the browser has none).

The user's own browser is a person's browser and stays as it is: ssoxy changes nothing there.

**spider_fingerprint, evaluated and not used.** [spider_fingerprint](https://crates.io/crates/spider_fingerprint)
2.39.0 (MIT) builds stealth scripts for pages driven over CDP. It is 8,659 lines; its build
script fetches the current Chrome versions over the network by default; and what it does is
randomize a fingerprint (GPU, WebGL, hardware concurrency, screen, mouse movement, referrers)
with scripts that override `Function.prototype.toString` and `navigator` getters. Its own
`HIDE_WEBDRIVER` notes that the launch flag above makes it unnecessary. ssoxy needs no invented
fingerprint, only the real browser without the two headless marks, which the lab shows takes
about 90 lines, tests aside.

What stays, whatever the browser looks like:

- A captcha or bot check is never solved or worked around: it goes to the user as before
  (ADR 0017's "The user answers a page that needs them").
- No proxy, no identity or fingerprint rotation: one browser, the user's IP, its real profile.
- One page load per site every 1.5 seconds, and four tabs at a time.
- ssoxy checks its stealth only against local lab pages that look for the marks
  (`tests/stealth.rs`), never against a real site's bot detection.

### Public pages over plain HTTP first

Most pages an agent `fetch`es outside the catalog are articles and docs the server sends whole.
Chrome spends seconds on them: starting, loading every script, image and font, waiting for the
page to settle. So `fetch` first asks for a public page (outside the catalog and
`webtools.allow`, so no session is at stake) in one plain request, and takes the answer when it
is a page:

- The request looks like Chrome's, down to the TLS and HTTP/2 handshakes sites fingerprint:
  [wreq](https://crates.io/crates/wreq) with [wreq-util](https://crates.io/crates/wreq-util)'s
  Chrome 149 profile for this OS (both Apache-2.0), `Accept-Language` from `--lang`, no cookies,
  redirects followed, 10 seconds and 8 MB at most, paced as a page load.
- The answer is the page when it is HTML with status 200, the catalog's marks find no captcha,
  sign-in or consent page in it, it didn't redirect to a catalog host, and it has text of its own
  before any script runs: at least 100 characters, spaces aside, outside scripts, `<noscript>`,
  navigation, the page's header and footer and what it hides (`page::has_content`). Anything else
  loads in a browser as before.
- `--devtools running` sends nothing outside the user's browser, so it skips this.

Measured with one warm headless Chrome 158 on Windows 11, in one process: each URL `fetch`ed three
times with the plain path and three times without it, 1.6 seconds apart so the pace never waits,
on a fresh page cache each time. Median milliseconds per call:

| Page | Browser only | Plain first | Output |
|------|-------------:|------------:|--------|
| Lab article, server-rendered | 935 | 14 | same |
| Lab page its script builds | 1,004 | 935 | same, from the browser |
| Lab page behind a `<noscript>` wall | 920 | 957 | same, from the browser |
| example.com | 996 | 29 | its English paragraph without the translations its script adds |
| Wikipedia, Rust article | 2,011 | 458 | same text, without "Jump up to:" and two empty video links |
| doc.rust-lang.org, the Book | 1,044 | 27 | same |
| docs.rs, tokio | 1,011 | 66 | same |
| Hacker News | 1,867 | 207 | same |
| MDN, `Accept-Language` | 1,393 | 68 | four code samples more: its highlighter's markup lost them before |
| blog.rust-lang.org | 1,405 | 66 | same |
| BBC News | 2,399 | 76 | same |
| GitHub, rust-lang/rust | 1,996 | 83 | same |
| react.dev | 1,554 | 84 | same |

A page that needs its scripts costs the plain request on top of the browser's load, tens of
milliseconds: the plain request takes the host's turn at the pace and the browser load right
after it is the same page load, so it doesn't wait for another. Started from the command line,
where Chrome starts for each call, a server-rendered page drops from 3 to 5 seconds to 0.2.

## Consequences

- Sites that turned the dedicated browser away for its marks may now answer it, so fewer pages
  need the user's browser. The catalog's `"browser": "user"` sites (Google, DuckDuckGo, Google
  Shopping) keep loading in the user's browser until a live check shows ssoxy's own passes; the
  owner runs those.
- A page's service workers and pages it opens in new windows aren't reached by the per-tab
  override and still say `HeadlessChrome`. ssoxy reads neither, and a check that reads them would
  see it. Not measured.
- Pages lay out for a 1920-pixel-wide window, as on most desktops, so a scroll reads more of them.
- A public page whose server sends its text but whose scripts add more comes without what they
  add (example.com's translations above). Its user can add the host to `webtools.allow`, which
  loads it in the browser, with their session.
- The plain path asks for pages in `--lang`, or in English without it, while the browser asks in
  the system's language: a site that picks the language from the header may answer in another
  one than the browser got.
- wreq brings BoringSSL, a second TLS stack: `ssoxy-webtools.exe` grows from 7.9 to 13.1 MB on
  Windows x64, and building it on Windows x64 needs NASM, which `mise.toml` installs. CI's build
  job covers the other targets.
- wreq-util's newest Chrome profile is 149 while the browser is 158, so the two tell sites
  different versions. A site that compares them across requests would see two Chromes.
- Chrome may rename the feature or the brand. The lab test fails when a mark comes back.

## Alternatives

- **A `--user-agent` flag** built from the version in the profile's `Last Version` file. It would
  reach service workers too, but the file is missing on a profile's first start and one version
  behind after an update, when the user agent and the client hints would disagree.
- **spider_fingerprint**, above.
- **A stealth browser stack** (Camoufox, Botasaurus) or a patched Chromium: a second browser to
  install and keep current, for marks the real browser drops with one flag.
- **Plain HTTP with reqwest** and Chrome's headers: rustls's TLS handshake isn't Chrome's, and
  bot checks such as Cloudflare's score the handshake's fingerprint (JA3/JA4), not only the
  headers. Not measured here: real sites' bot checks are the owner's to run.
- **Plain HTTP for catalog sites too**, with the user's cookies: their session would leave the
  browser, and the catalog's sites are the ones most likely to need scripts and to check bots.
