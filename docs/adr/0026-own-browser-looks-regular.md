# ADR 0026: ssoxy's own browser looks like a regular browser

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
iframe, another site's iframe (a captcha's is one) and a worker, and the headers its request
carried:

| Mark | Before | After |
|------|--------|-------|
| `navigator.webdriver`, page and iframes | `true` | `false` |
| User agent: `navigator`, `User-Agent` header, iframes, worker | `HeadlessChrome/158.0.0.0` | `Chrome/158.0.0.0` |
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
  Blink feature, which is `navigator.webdriver`, on for automation
  ([content/child/runtime_features.cc](https://chromium.googlesource.com/chromium/src/+/HEAD/content/child/runtime_features.cc)).
  Here the pipe turns it on: `--headless` alone leaves it off (`--headless --dump-dom` reads
  `false`). The flag turns it off again, in every frame. Chrome shows an "unsupported
  command-line flag" bar for it
  ([bad_flags_prompt.cc](https://chromium.googlesource.com/chromium/src/+/HEAD/chrome/browser/ui/startup/bad_flags_prompt.cc)),
  but only in a window, which ssoxy's own browser never opens.
- `--screen-info={1920x1080}` and `--window-size=1920,1040`: a common desktop screen, and a
  window that fills it less a taskbar.
- The user agent, by `Emulation.setUserAgentOverride` on each tab. A `--user-agent` flag would
  need the browser's version before it starts, and an override that names no client hints turns
  them off (`navigator.userAgentData` empty, no `Sec-CH-UA`), itself a mark. So when it starts,
  ssoxy reads the browser's own user agent (`Browser.getVersion`) and its own client hints
  (`navigator.userAgentData.getHighEntropyValues`, on `chrome://version`, as an empty tab isn't a
  secure context), changes `HeadlessChrome` to `Chrome`, and gives both to every tab it opens.
  Current headless Chrome already names its own brands in the client hints. If ssoxy can't read
  them (a policy blocks `chrome://` pages), it doesn't run the browser as headless mode shows
  it: the browser quits, and the load fails with an error that says why. A quiet fallback would
  make what sites see depend on the machine.
- The same override on each frame and worker a tab starts. It reaches the tab's own frames, its
  dedicated workers and every request, but not another site's frame, which runs in a process of
  its own: there `navigator.userAgent` still said `HeadlessChrome`, a sharper tell than before
  since its request header didn't. So each tab also auto-attaches (`Target.setAutoAttach`, with
  the new target paused until ssoxy resumes it) to the frames and workers it starts, and theirs,
  and gives each the override before it runs.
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
about 180 lines, tests aside.

What stays, whatever the browser looks like:

- A captcha or bot check is never solved or worked around: it goes to the user as before
  (ADR 0017's "The user answers a page that needs them").
- No proxy, no identity or fingerprint rotation: one browser, the user's IP and cookies.
- One page load per site every 1.5 seconds, and four tabs at a time.
- ssoxy checks its stealth only against local lab pages that look for the marks
  (`tests/stealth.rs`), never against a real site's bot detection.

## Consequences

- Sites that turned ssoxy's own browser away for its marks may now answer it, which matters
  where the extension isn't allowed and ssoxy's own browser is the only one. The catalog's
  `"browser": "user"` sites (Google, DuckDuckGo, Google Shopping) stay out of it until a live
  check shows it passes them; the owner runs those.
- Pages a page opens in new windows aren't reached by the override and still say
  `HeadlessChrome`. ssoxy reads none, and a check that reads them would see it. Service workers
  aren't measured.
- Pages lay out for a 1920-pixel-wide window, as on most desktops, so a scroll reads more of them.
- Chrome may rename the feature or the brand. The lab test fails when a mark comes back.

## Alternatives

- **A `--user-agent` flag.** It would reach every target, but it empties
  `getHighEntropyValues(['fullVersionList'])`, itself a mark, and needs the browser's version
  before it starts.
- **spider_fingerprint**, above.
- **A stealth browser stack** (Camoufox, Botasaurus) or a patched Chromium: a second browser to
  install and keep current, for marks the real browser drops with one flag.
