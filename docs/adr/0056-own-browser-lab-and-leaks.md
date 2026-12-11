# ADR 0056: Measuring what ssoxy's own browser still shows, and hiding the rest

Status: accepted (2026-12-11). Amends [ADR 0026](0026-own-browser-looks-regular.md): what 0026
decided stands; this ADR adds an "Amended by" note under its Status and rewrites the one
Consequences bullet about workers and new windows.
Issue #191 (the owner kept ssoxy's own browser, for users without the extension).

## Context

ADR 0026 hid three marks (`navigator.webdriver`, `HeadlessChrome`, the 800x600 screen) and tested
them with a local page of about 20 reads. It left two gaps in its Consequences (shared and service
workers, pages a page opens in new windows) and never asked what else a page can read. A 2026
independent benchmark of automation tools
([ianlpaterson.com](https://ianlpaterson.com/blog/anti-detect-browser-benchmark-patchright-nodriver-curl-cffi))
found real Chrome over plain CDP the best tool, and CDP-protocol leaks, not patched JavaScript
properties, the main difference between tools. ssoxy already drives Chrome over plain CDP, so the job
here was to find, by measurement, what it still leaks.

The rule for fixing stays ADR 0026's: a Chrome flag first, then a DevTools command that
doesn't touch the page's JavaScript world, and an injected script only if the lab shows it leaves no
mark of its own. None was needed. What stays out is unchanged: solving or working around a captcha,
proxy or identity rotation, dropping the per-host pace, and checking against a real site's bot check
(the owner runs those live).

## The lab

`crates/webtools/tests/stealth.rs` serves a page from the test's own process (`tests/stealth/`) to
ssoxy's own browser through `Browser::open`, in both kinds of tab (cookies copied in, and isolated),
and to a control, then prints one row per check. A check is `must` (a regular Chrome passes it, so
the test asserts it), `host` (it depends on the machine: printed, never asserted) or `limit` (a known
mark, below: the test fails when one starts passing, so this list stays true).

The checks are written for the lab, in a few lines each, from two detectors read as text and run
nowhere: [rebrowser-bot-detector](https://github.com/rebrowser/rebrowser-bot-detector) (MIT) and
antoinevastel's [fpscanner](https://github.com/antoinevastel/fpscanner) (MIT). No file was copied
and no third-party script runs. They cover:

- The `Runtime.enable` leak, in its three forms: a getter on `error.stack` (Chrome 136 and older), an
  `Error.prepareStackTrace` call and an extra read of `error.name` (Chrome 137 and newer), repeated
  for as long as the page loads.
- Evaluation in the page's world: the page hooks `document.querySelector`, `getElementById`,
  `documentElement`, `body`, `readyState`, `title` and `performance.getEntriesByType`, and a call
  with no script of the page's behind it is recorded with its stack (`mainWorldExecution`), which
  is also where a `//# sourceURL` or a `pptr:`, `UtilityScript` frame would show (`sourceUrlLeak`).
- `navigator.webdriver` (value, own properties, writable), driver globals (`cdc_`, `__playwright`,
  `__pwInitScripts`, Selenium's list), globals that `Runtime.addBinding` makes, automation names in
  error stacks, `eval.toString().length`, V8's error text, and 16 native functions checked for
  `toString`, an own `prototype`, a Proxy (the cyclic prototype test) and frames in their errors.
- The page, an `srcdoc` iframe, another site's iframe, a dedicated, a shared and a service worker:
  user agent, `webdriver`, platform, cores, memory, languages, brands, `fullVersionList`, and the
  WebGL vendor and renderer in the worker.
- The user agent against `navigator.appVersion`, brands, `fullVersionList`, `navigator.platform`,
  `userAgentData.platform`, the `Sec-CH-UA*` request headers (the full list on a later request, as
  `Accept-CH` asks), and the `Sec-Fetch-*` headers of a typed address; no DevTools header.
- Locale and time: `Accept-Language` against `navigator.languages`, `Intl` against `navigator.language`,
  the time zone against `getTimezoneOffset`, UTC.
- The screen, the window, `devicePixelRatio`, orientation, colour depth, a pointer and hover, focus and
  visibility, CSS `ActiveText`.
- The browser's own parts: plugins and the PDF viewer, `window.chrome`, notification permission against
  `permissions.query`, cores and memory, `navigator.connection`, H.264 and AAC, a canvas drawn twice,
  the storage quota.
- WebGL (vendor, renderer, SwiftShader, Apple GPU on a non-Mac), WebGPU, speech voices, media
  devices, the Battery API, and WebRTC (no local IP address).
- What a driver turns off: popup blocking, IPC flooding protection (`history.replaceState` after 200
  calls), third-party storage partitioning, a document that arrives without a network protocol
  (`Fetch.fulfillRequest`), and a Content Security Policy that is not obeyed (`Page.setBypassCSP`).

Not re-implemented: rebrowser's `useragent` check (it fetches the latest Chrome version from the
network, and ssoxy uses the browser installed), its `exposeFunctionLeak` and `dummyFn` apart from
the globals above (ssoxy exposes no function to a page), and fpscanner's timing and font signals.

**The control** is the same page in a headless Chrome started with no flag of ssoxy's, a DevTools
client that sent `Runtime.enable` and read the page by evaluating in its world, as most drivers do.
The test fails if the lab doesn't see four of its marks: `navigator.webdriver`, `HeadlessChrome`,
the console leak and the main-world calls. That proves the lab looks for those four. For the other
rows the control proves nothing (several fail on it, but the test does not assert them), and they pass
on "Before" too, so they are regression guards, not proof that a detector would find the mark. Where
a fix has its own negative control, it is named: the windows a page opens by the unit tests in
`browser.rs`, which fail without `disguise_windows`; the isolated world by the
`mainWorldExecution` row, which fails on "Before".

## Measured

Chrome 158.0.8127.108 (Google Chrome, stable) on Windows 11 (10.0.26300), x64, an NVIDIA RTX 3060 Ti,
headless over `--remote-debugging-pipe` on a throwaway profile. **Control**: `--headless` and
`Runtime.enable` only. **Before**: ssoxy as of master 811ea7c7, which starts `--headless
--disable-blink-features=AutomationControlled --screen-info={1920x1080 workAreaBottom=40}
--window-size=1920,1040`, sets the user agent and client hints on each tab and each frame and worker it
starts (ADR 0026), and evaluates in the page's world. **After**: this ADR. Both kinds of tab gave the
same answer in every row. The lab has 87 checks; 68 pass in all three columns (the last table).

| Check | Control | Before | After | Held to |
|---|---|---|---|---|
| navigator.webdriver | MARK | ok | ok | must |
| iframe: not webdriver | MARK | ok | ok | must |
| another site's iframe: not webdriver | MARK | ok | ok | must |
| shared worker: user agent as the page's | ok | MARK | MARK | limit |
| service worker: user agent as the page's | ok | MARK | MARK | limit |
| user agent has no Headless | MARK | ok | ok | must |
| screen is not headless's 800x600 | MARK | ok | ok | must |
| a pointer or key event reached the page | MARK | MARK | MARK | limit |
| Runtime.enable: nothing serializes the console | MARK | ok | ok | must |
| mainWorldExecution: nothing calls the page's hooked DOM from outside it | MARK | MARK | ok | must |

Two rows that the lab can't show, measured with a raw DevTools connection on the same build:

| Window a page opens with a user gesture (a click) | Before | After |
|---|---|---|
| `User-Agent` header of its first request | `HeadlessChrome/158.0.0.0` | `Chrome/158.0.0.0` |
| `navigator.userAgent` in its page | `HeadlessChrome/158.0.0.0` | `Chrome/158.0.0.0` |

The unit test `a_window_a_page_opens_shows_the_disguise_from_its_first_request` (browser.rs) checks
both, once the window's page has loaded, for a `window.open`, a `noopener` one and a `target=_blank`
link, and fails without the change (negative control run for the plain `window.open`: both said
`HeadlessChrome`; "Before" was not measured for the other two). A second test,
`a_window_that_cannot_take_the_disguise_stays_paused_and_says_why`, refuses the disguise and checks
that the window never loads and that `Tab::setup_failure` says why.

What depends on the machine (printed on every run, never asserted), here:

| Check | Control | Before | After | Seen |
|---|---|---|---|---|
| timezone is not UTC | ok | ok | ok | America/Sao_Paulo |
| system colors: ActiveText is the OS's, not Chrome's built-in red | ok | ok | ok | rgb(0, 102, 204) |
| connection: effectiveType, rtt | ok | ok | ok | 4g rtt=100 downlink=1.75 |
| WebGL renderer is not SwiftShader | ok | ok | ok | ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Ti (0x00002414) Direct3D11 vs_5_0 ps_5_0, D3D11) |
| WebGPU has an adapter | ok | ok | ok | nvidia ampere |
| speech voices | ok | ok | ok | 19 |
| media devices: a microphone, a camera and a speaker are listed | ok | ok | ok | audioinput,videoinput,audiooutput |
| storage quota is a disk's, not an incognito window's | ok | ok | ok | 10240 MB |
| Battery API exists | ok | ok | ok | function |

<details><summary>The 68 checks that pass in all three columns</summary>

| Check | Control | Before | After |
|---|---|---|---|
| trap works | ok | ok | ok |
| navigator has no own property | ok | ok | ok |
| navigator.webdriver not writable | ok | ok | ok |
| no driver globals (selenium, cdc_, playwright, puppeteer) | ok | ok | ok |
| no CDP bindings on window (unnamed native functions) | ok | ok | ok |
| no automation names in error stacks | ok | ok | ok |
| eval.toString().length is V8's 33 | ok | ok | ok |
| V8 error messages | ok | ok | ok |
| native functions are native | ok | ok | ok |
| srcdoc iframe is its own realm | ok | ok | ok |
| iframe: user agent as the page's | ok | ok | ok |
| iframe: platform, cores, memory, languages as the page's | ok | ok | ok |
| another site's iframe: user agent as the page's | ok | ok | ok |
| another site's iframe: platform, cores, memory, languages as the page's | ok | ok | ok |
| dedicated worker: user agent as the page's | ok | ok | ok |
| dedicated worker: not webdriver | ok | ok | ok |
| dedicated worker: platform, cores, memory, languages as the page's | ok | ok | ok |
| shared worker: not webdriver | ok | ok | ok |
| shared worker: platform, cores, memory, languages as the page's | ok | ok | ok |
| service worker: not webdriver | ok | ok | ok |
| service worker: platform, cores, memory, languages as the page's | ok | ok | ok |
| another site's iframe: brands are Google Chrome's | ok | ok | ok |
| dedicated worker: brands are Google Chrome's | ok | ok | ok |
| appVersion is the user agent | ok | ok | ok |
| brands: Google Chrome and Chromium, no Headless | ok | ok | ok |
| dedicated worker: fullVersionList as the page's | ok | ok | ok |
| shared worker: fullVersionList as the page's | ok | ok | ok |
| service worker: fullVersionList as the page's | ok | ok | ok |
| fullVersionList: Google Chrome and Chromium, full versions | ok | ok | ok |
| Chrome major: user agent, brands and full versions agree | ok | ok | ok |
| platform: user agent, navigator.platform and client hints agree | ok | ok | ok |
| client hints say desktop | ok | ok | ok |
| platformVersion and architecture are given | ok | ok | ok |
| navigator.vendor and product | ok | ok | ok |
| timezone: Intl and getTimezoneOffset agree | ok | ok | ok |
| navigator.language is languages[0] | ok | ok | ok |
| Intl locale and navigator.language agree | ok | ok | ok |
| Accept-Language header is navigator.languages | ok | ok | ok |
| colorDepth and pixelDepth are 24 | ok | ok | ok |
| window: outer at least inner, screen at least avail | ok | ok | ok |
| window: inside the screen, a toolbar above the page | ok | ok | ok |
| devicePixelRatio and orientation | ok | ok | ok |
| visualViewport is the page | ok | ok | ok |
| a pointer and hover: any-pointer fine, hover | ok | ok | ok |
| page has focus and is visible | ok | ok | ok |
| plugins and PDF viewer | ok | ok | ok |
| window.chrome: object with app, csi, loadTimes | ok | ok | ok |
| Notification.permission matches permissions.query | ok | ok | ok |
| cores, memory, cookies, online | ok | ok | ok |
| H.264 and AAC are played, as Google Chrome does | ok | ok | ok |
| canvas gives the same pixels twice, not blank | ok | ok | ok |
| WebGL exists, with the debug renderer info | ok | ok | ok |
| WebGL: page and worker give the same vendor and renderer | ok | ok | ok |
| WebGL GPU fits the platform | ok | ok | ok |
| WebRTC gives no local IP address | ok | ok | ok |
| popup without a click is blocked | ok | ok | ok |
| history.replaceState is rate limited (IPC flooding protection) | ok | ok | ok |
| document came over the network (no interception) | ok | ok | ok |
| third-party storage is partitioned | ok | ok | ok |
| User-Agent header is navigator.userAgent | ok | ok | ok |
| Sec-CH-UA header: Google Chrome, no Headless | ok | ok | ok |
| Sec-CH-UA-Platform and -Mobile match the page's client hints | ok | ok | ok |
| Sec-CH-UA-Full-Version-List header (a later request, as Accept-CH asks) has the full versions | ok | ok | ok |
| Sec-Fetch headers as a typed address: document, navigate, none, ?1 | ok | ok | ok |
| no DevTools or automation request headers | ok | ok | ok |
| service worker: User-Agent header is the page's | ok | ok | ok |
| sourceUrlLeak: no named script in the stack of what evaluated in the page | ok | ok | ok |
| bypassCSP: a policy that allows no external script is obeyed | ok | ok | ok |

</details>

## Decision

- **Evaluate in an isolated world, never the page's** (`Tab::eval`). Only `mainWorldExecution` was
  left that a flag or a protocol command could fix: the page's settle probe, scroll and read ran as
  `Runtime.evaluate` in the page's own world, so a page that hooked `document.querySelector` saw a
  caller with no script of the page's behind it (30 to 46 calls in a load before, none after).
  `Page.createIsolatedWorld` makes a second JavaScript world that reads the same DOM and that no
  page script can see into, as a content script's is; it is what the actions already do
  (`act.rs`). It needs no `Runtime.enable`. The world is made on the first evaluation and again
  after a navigation takes it. Only a read is sent again when the browser says the world is gone
  (`Tab::eval_again`): the same reply comes to a script that navigated, as `location.href = …` does,
  and sending that again navigated twice (seen in the act test). The calls carry no `sourceURL`: an unnamed evaluation shows in a stack
  as `at <anonymous>:1:15`, which the control's run recorded.
- **Disguise the windows a page opens before they load** (`disguise_windows`). A window doesn't take
  its opener's user agent override (measured above), so the first request an action's click sends to
  the store carried `HeadlessChrome`, and `follow` only disguised the window after it. Now the
  browser's own `Target.setAutoAttach` (type `page`, paused at start, flat) hands each new page to
  ssoxy, which gives a window its override and its frames' and workers' ([`disguise_frames`], as for
  a tab) and resumes it. A page ssoxy opens itself has no opener and is only resumed: it sets its own
  disguise as before. A window a page opens has an `openerId` also when the page can't reach it
  (`window.open(…, 'noopener')`, a `target=_blank` link: measured, `canAccessOpener: false`), so the
  test goes by `openerId`, not by `canAccessOpener`. Such a window has a process of its own that
  answers no command until it runs, so the commands go out ahead of the resume when it has not
  answered within 300 ms (a first version waited for the answer and left every `noopener` window
  paused for good; the unit test now opens all three kinds). A window that can't take the
  disguise stays paused, as a frame does (ADR 0026), and its failure is kept for `follow`, which
  reports it by its target type at once. The opener's call that opened it waits too, until its
  30 s timeout.
- **Nothing else is changed**, because the lab found nothing else to fix: the 68 rows above pass,
  including every `Runtime.enable` variant (ssoxy's session never sends it), `Fetch.enable` on the
  guarded tab (the document is continued, never fulfilled, so it has a network protocol), the
  locale and time checks, and the client hints against the headers.

### Tried and not kept

**A `--user-agent` flag for the shared and service workers.** Measured on this build, with the
per-tab override on top:

| | Shared worker `navigator.userAgent` | Service worker | Their `fullVersionList` | The page's |
|---|---|---|---|---|
| per-tab overrides only (ADR 0026, shipped) | `HeadlessChrome` | `HeadlessChrome` | full | full |
| `--user-agent` flag (Chrome's own UA less `Headless`) and per-tab overrides | `Chrome` | `Chrome` | empty (`""`) | full |
| `Emulation.setUserAgentOverride` and `Network.setUserAgentOverride` sent to each shared and service worker target, found by the browser's own auto-attach, paused and resumed | `HeadlessChrome` | `HeadlessChrome` | full | full |

Chrome accepts both commands on a worker target ("ok") and neither reaches `navigator`. The flag
does, but with `--user-agent` set Chromium builds only the low-entropy client hints
(`GetUserAgentMetadata` in `components/embedder_support/user_agent_utils.cc`, read as text),
so the two worker scopes lose their `fullVersionList`. The same file adds `Headless` to the
product whenever `--headless` is set (`GetUserAgentInternal`), so no headless setting drops it. And
the flag needs the browser's version before it starts: a probe start first, which cost 0.30 to 0.58 s
here (first launch to the first answer, four runs), before the 0.34 to 0.44 s of the real one, at
every start of the browser. That swaps a literal `Headless` in two scopes for empty high-entropy
hints in the same two, which a detector that compares worker scopes sees too. So it stays a known limit.

**The GPU and WebGL renderer.** WebGL and WebGPU show the machine's own GPU, and ssoxy sets no flag:

| Flags added to ssoxy's | `UNMASKED_RENDERER_WEBGL` | WebGPU adapter |
|---|---|---|
| none (this machine) | `ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Ti (0x00002414) Direct3D11 vs_5_0 ps_5_0, D3D11)` | yes |
| `--disable-gpu` | `ANGLE (Microsoft, Microsoft Basic Render Driver (0x0000008C) Direct3D11 vs_5_0 ps_5_0, D3D11)` | none |
| `--disable-gpu --enable-unsafe-swiftshader` | `ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)` | none |
| `--use-gl=angle --use-angle=d3d11-warp --enable-unsafe-swiftshader` | `Microsoft Basic Render Driver`, as with `--disable-gpu` | none |

A machine without a usable GPU shows a software renderer: Windows' basic driver, or SwiftShader (the
string is how rebrowser and fpscanner flag it). No flag makes it show a GPU it doesn't have, and
ssoxy invents no renderer string. On Linux and macOS the lab prints the renderer on every CI run (not
measured here). It is a `host` row.

## Known limits

Each stays in the lab as a `limit` row, or is out of its reach.

- **`navigator.userAgent` in a shared worker and a service worker says `HeadlessChrome`.** A service
  worker's requests carry the disguised header; a shared worker's headers aren't measured. Above.
- **No input events.** A page sees no pointer move or key press before it is read. ssoxy sends none
  and fakes none: the owner's rule is to hide automation, not to imitate a person. A page that
  waits for one (a check that wants a mouse move) sees the difference.
- **The machine's own signals**: its GPU or software renderer, its speech voices, media devices,
  WebGPU adapter, time zone (UTC on a server), the system colours on Windows (`ActiveText`
  is `rgb(0, 102, 204)` here, the Windows value, not the red of Chrome's built-in palette). A server shows what a
  server shows.
- **Not seen by the lab:** the TLS and HTTP/2 fingerprint (it is Chrome's own network stack, as in a
  window), the IP address, and what a live bot check scores. The owner runs those.
- **Chrome may rename a feature.** The lab fails when a mark comes back.
- **Measured on Windows only.** All numbers here come from one machine. Some `must` rows depend on
  the platform and may differ on Linux or macOS under CI, where they would show a real difference
  rather than a bug of the lab: `Accept-Language` against `navigator.languages`, `deviceMemory`
  (accepted 2, 4, 8, 16 or 32, from Chromium's own clamp), the screen and window geometry, and the
  client hints against the headers. A row that proved unstable by platform becomes `host`.
- **`linked` and ADRs 0048 and 0052.** They say `linked` and the probe run as `Runtime.evaluate`
  in the page's world. In ssoxy's own browser `linked` now runs in ssoxy's isolated world: the same
  origin, the same cookies and the browser's native `fetch`, with the page's scripts not involved.
  The extension is as ADR 0048 and 0052 say.

## Consequences

- A page can no longer tell by hooking its own DOM that something evaluated in its world, and
  an action's first request to a window it opened shows the disguise. Both were measured marks.
- Every page ssoxy's own browser opens is auto-attached by the browser and resumed by ssoxy: one more
  session per tab and an event per page. The lab and the existing browser tests show no change in
  what loads or when.
- A script of ssoxy's that needs the page's own JavaScript (a variable the page's scripts set) would
  now have to read it from the DOM. None does today; `Tab::eval` reads the DOM, `window.scrollBy` and
  `performance`.
- The ADR 0026 lab test is now this one: 87 checks instead of about 20, and a control. The page's
  own waits add up to 19 s at most, inside the 25 s load limit and the control's 30 s.
