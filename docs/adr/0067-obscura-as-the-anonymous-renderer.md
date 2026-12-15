# ADR 0067: obscura is the anonymous renderer, not ssoxy's own browser

Status: accepted (2026-12-14, the owner's decision) and built (2026-12-15): `crates/webtools/src/render.rs`,
reached only from `Browser::anonymous`; what each requirement turned out to be is in [What was
built](#what-was-built-2026-12-15). The owner asked on 2026-12-14 to integrate [obscura](https://github.com/h4ckf0r0day/obscura) and
replace what ssoxy has for loading pages with it, in the hope that it gets Google through the
`cookies` method and lets code go. This ADR is the investigation, and what it led to: obscura does
not replace ssoxy's own browser, and it is the renderer for the session-less load of
[ADR 0066](0066-anonymous-first-under-the-extension.md), embedded in the binary. The owner accepts
the 50 MB or more that costs. It builds on [ADR 0026](0026-own-browser-looks-regular.md),
[ADR 0056](0056-own-browser-lab-and-leaks.md) and [ADR 0058](0058-quiet-fetch.md), and on the
owner's note on [#191](https://github.com/felipecrs/ssoxy/issues/191) (keep the stealth path for
users without the extension and make it good).

What the owner wanted, underneath (2026-12-14): `ssoxy web fetch` under the extension asks for a
click on every site an agent names. A session-less engine only helps once ssoxy may use one for
those sites, which ADR 0066 does with the quiet client; obscura adds the pages that need scripts.

## Context

obscura 0.2.9 (Apache-2.0, Rust, released 2026-12-10) is a headless browser engine: V8, its own DOM
and layout, a CDP server over WebSocket, an MCP server, and an optional stealth build whose
transport is wreq and BoringSSL with a fixed Chrome 145 identity.

What of ssoxy it could stand in for, layer by layer:

| ssoxy part | Could obscura replace it? |
|---|---|
| The extension (the user's own browser) | No. The user's real session and fingerprint are why it exists (ADR 0030). |
| The quiet fetch (`quiet.rs`) | No gain. Obscura's stealth transport is the same wreq and BoringSSL, with one fixed Chrome 145 where ssoxy sends the profile nearest the installed Chrome. |
| `ssoxy request`, the proxy, the cookie readers | No. They are not a browser. |
| ssoxy's own headless Chrome (`Browser::own`, `crates/cdp`) | The only candidate. Measured below. |

## What was measured

Windows 11 x86_64, 2026-12-14, one load per cell, anonymous (no cookies), from one home connection.
obscura is the v0.2.9 `x86_64-windows-stealth` archive, its SHA-256 checked against the release's
`SHA256SUMS`. Chrome is 158.0.8127.108 headless with a user agent saying "Chrome",
`--disable-blink-features=AutomationControlled`, a throwaway profile and a debugging port (no
screen flags).

**The catalog's pages.** One CDP script drove both engines the way ssoxy drives a browser: load the
entry's results URL with its test query, poll for its `each` (up to 20 s), scroll as many times as
the entry says, count what `each` matches (for a script's data, the length of the array at its
pointer). It runs the entries ssoxy's own browser loads today; Google, the entries marked
`"browser": "user"` and the action-only entries are left out. `min` is the entry's `test.min`.

| Entry | min | obscura | Chrome |
|---|---|---|---|
| Amazon Brazil | 5 | 60, 2.3 s | 60, 2.0 s |
| Bing | 5 | 10, 0.8 s | 10, 0.9 s |
| Booking | 3 | 20, 2.0 s | 20, 1.8 s |
| DuckDuckGo (html) | 5 | 10, 0.8 s | 10, 1.1 s |
| KaBuM! (script data) | 3 | 60, 22 s | 60, 22 s |
| AliExpress (scroll 3) | 5 | **12**, 10.7 s | **42**, 9.3 s |
| Comparemania cashback | 2 | 0 | 0 (same page, no rows) |
| Comparemania promotions | 3 | login page | login page |
| Mercado Livre (script data) | 3 | the script read returned nothing | 0 (its sign-in wall, ADR 0017) |

Five entries are equal in count and time. AliExpress passes on both but obscura reads 12 cards to
Chrome's 42: the cards past the first screen did not load as the page scrolled. Three fail the
same way on both, behind a sign-in. An earlier version of this ADR said obscura was 2.6 to 2.7
times slower on AliExpress and Amazon. That came from `obscura fetch`, which settles on a timer of
its own, against Chrome's `--dump-dom`, and it was wrong: driven by the same wait, the two are
within noise.

**Google, once each**, by `obscura --stealth fetch` and Chrome `--dump-dom`: obscura got the
`/sorry/` captcha, Chrome got results. Google was asked once by each, and no more: a second look
would risk this address. Chrome got
results from the same address with no cookies, so the captcha is obscura's fingerprint and not the
network, and cookies are not what lets Chrome through. **Not tested: obscura seeded with the user's
Google cookies.** That puts a real Google session in a third-party binary, and live bot-check runs
are the owner's (ADR 0056).

A script (`Browser.getVersion`, contexts, targets, `Storage.setCookies`, `Fetch.enable` with a
paused and continued request, `Runtime.evaluate`, `Input.dispatchMouseEvent`, a page that builds
its DOM from an XHR) ran against `obscura serve` on this machine. 25 of the 26 calls were answered,
the page rendered and carried the cookie; the 26th was my wrong arguments.

### The library spike

The spike embeds obscura in-process and measures it. `D:\spike\embed` holds two crates: a
wreq-only baseline (`base`) and the same plus `obscura` v0.2.9 with `stealth` (`withobs`), both in
ssoxy's release profile with `panic = "unwind"`. Built once each on 2026-12-14 (Windows x64,
Rust 1.100.1, without ssoxy's `crt-static` flag, so the sizes are not ssoxy's own):

| Crate | Size | Build time |
|---|---|---|
| `base` (wreq 0.16.5, Chrome profiles) | 5.73 MB | 3 min 57 s, cold, almost all BoringSSL |
| `withobs` (adds obscura, V8 150.4, its own wreq 6.0.0-rc.29) | **57.19 MB** | 5 min 6 s on top of `base`'s cache |

Embedding adds **51.5 MB** to a binary, about nine times the whole baseline and more than
ssoxy's entire 19 MB executable. Zipped, the two are 2.42 MB and 22.32 MB (+19.9 MB to download).
A `withobs` run that never starts V8 is as fast as `base` (median of 25 starts against a local
server: 18 ms and 16 ms), so the cost is disk and download, not speed. The short build time says V8 arrived as a prebuilt static library
and was not compiled from source (inferred from the time; the `v8` crate's build script fetches it,
which I did not check). The built `withobs` loaded a local page in 22 ms through `Browser` and
`Page` and read back the Chrome 145 identity, so the library works as embedded. Not measured: peak
memory (the page was too small to sample), and the cost of `panic = "unwind"` on ssoxy's own
binaries (the spike was not ssoxy). Getting `base` to build needed `ASM_NASM` set to a real
`nasm.exe`: CMake had picked mise's `nasm` shim, which fails when mise has no tool config.

A throwaway lock with ssoxy's `wreq 0.16.5` and obscura's `wreq 6.0.0-rc.29` resolves, both on one
`btls-sys 0.5.6`. What follows ran the official v0.2.9 stealth binary against local servers, and
read the library's source.

**User agent and language** (a local echo server; what it received, and what the page read):

| Way of setting it | Stealth | Not stealth |
|---|---|---|
| `--user-agent` at start (the library's `.user_agent()`) | works: `User-Agent`, `Sec-CH-UA` and `navigator` all say 158 | works |
| `Network.setUserAgentOverride` over CDP | answered `ok`, changed nothing | works |
| `Emulation.setUserAgentOverride` over CDP | answered `ok`, changed nothing | the `Accept-Language` header only |
| `Emulation.setLocaleOverride` | `navigator.language(s)` only | not tried |
| `Network.setExtraHTTPHeaders` with `Accept-Language` | no effect | not tried |

So the user agent can be set once, at start, and the language cannot be both: `Accept-Language`
stays `en-US,en;q=0.9` in stealth whatever the call. The TLS profile stays Chrome 145's, which its
docs say a user agent doesn't change, so a Chrome 158 user agent rides a Chrome 145 handshake.
That mismatch is ADR 0058's whole point, the other way round.

**A private CA** (a throwaway CA, a server certificate for `localhost` and `inspected.test`, and a
CONNECT proxy that answers with that certificate, as TLS inspection does):

| | Result |
|---|---|
| direct or through the proxy, no `SSL_CERT_FILE` | fails (certificate unknown) |
| `SSL_CERT_FILE=<the CA>`, direct or through the proxy, stealth or not | works |
| `SSL_CERT_FILE=<the CA only>`, then a public site | fails: it replaces the bundled roots |
| `SSL_CERT_FILE=<Mozilla roots + the CA>`, private and public | works |

It reads `SSL_CERT_FILE` and `SSL_CERT_DIR`, never the Windows certificate store (from its source
and docs; not tried, because trying it means installing a certificate in the user's store). ssoxy
would have to export the company CA to a bundle and set the variable. The quiet fetch has the same
limit today (ADR 0058 names `web.quiet: false` for it), so on a machine that inspects TLS and
blocks remote debugging, nothing ssoxy has works and obscura would work only after that export.
It does read the machine's proxy settings itself (`HTTP_PROXY`, `ALL_PROXY`, the Windows and
macOS system proxy: its wreq 6.0.0-rc.29 has `auto_sys_proxy` on; an earlier line here said it
ignored `HTTP_PROXY`, which was wrong). It blocks private addresses unless told not to.

**What the library's source says about embedding it**

- Its `Cargo.toml` says it needs `panic = "unwind"`: ops catch panics so that one does not unwind
  into V8's frames and abort. ssoxy's release profile is `panic = "abort"`, and `panic` is a
  workspace setting. Embedding means changing the profile of every ssoxy binary, or accepting
  that a panic in an op aborts the process.
- `Page` holds a `RefCell` and a V8 isolate: it is not `Send`. It needs a thread of its own, with
  a channel to the tokio runtime ssoxy uses.
- The API has `goto`, `evaluate`, `content`, `wait_for_selector`, cookies, interception and a
  preload script. It has no scroll, no per-page context (a second `Browser` gives an isolated
  load), and no `Accept-Language`.
- Its Windows build wants `LIBCLANG_PATH` (its CI sets it) and a release profile of its own
  (`opt-level = "s"`, fat LTO).

## Decision

**obscura does not replace ssoxy's own browser, which stays the installed Chromium browser. It is
the renderer for a page loaded with no session that needs its scripts, embedded in the binary,
on top of ADR 0066.** Why it is not a replacement:

- **It does not do what was first asked.** Google answers it with a captcha where headless Chrome
  with ssoxy's flags gets results, so it opens no Google through `cookies`.
- **It is not slower, but it is not the same.** On the nine entries it matched Chrome on five and
  failed the same three, and lost the lazy cards of AliExpress (12 of 42). That is one load each
  of nine sites, anonymous. It is not a measure of the sites that bot-check an engine they don't
  know, and the catalog's `"browser": "user"` sites are not in it.
- **It can only half look like the installed browser.** The user agent can be set at start, but
  its handshake stays Chrome 145's and `Accept-Language` stays `en-US`. The lab of ADR 0056 was
  written against real Chrome: a different engine means a new lab and new leaks to find.
- **It has no window.** A check or a sign-in that needs a person (ADR 0017, ADR 0021) has nowhere to
  show.
- **It costs more than it removes.** The archive holds 85.7 MB and 79.1 MB of executables, against
  ssoxy's 19 MB. As a library it is a git dependency, adds 51.5 MB to a binary (spike above; 52.5 MB in ssoxy's own build, below), and
  needs the `panic = "unwind"` profile and a thread of its own (above). It has no
  `aarch64-pc-windows-msvc` build and ssoxy ships one. `crates/cdp` talks over a pipe so that no
  other local process reaches a browser with the user's sessions (ADR 0003); obscura serves a
  WebSocket guarded by a token. Beside Chrome, nothing is deleted. In place of Chrome, at least
  2,400 lines would go (`crates/cdp` 813, the stealth lab and its pages 1,584, and the disguise,
  launch and policy code in `browser.rs`), at the price of everything on this list.
- **It is young.** 0.2.9, 363 open issues and pull requests, a release every one to two weeks, and
  its README says browser feature support varies by build.

## The renderer: where it goes and what it must meet

**Where.** Under ADR 0066, a page the extension refused and the quiet client fetched, but that
`needs_scripts` (a `<noscript>` that asks for JavaScript, an empty app root, a site's `render`)
waits for the user's click. The renderer loads that page in obscura with no session, so the click
waits for pages that need the session, a check or a person. It is no stand-in for ssoxy's own
browser: under `cookies` and `capture` the browser stays Chrome. It also serves a user who cannot
start Chrome at all (no Chromium browser, or `RemoteDebuggingAllowed` or
`DeveloperToolsAvailability` set by policy), for whom the extension needs IT and ssoxy's own
browser never starts.

**Embedded, in every binary.** The owner accepts the size (+51.5 MB on disk, +19.9 MB zipped, no
startup cost when unused, measured above), over a separate executable ssoxy would start as a child.
The child process would make `panic = "unwind"` and the thread moot, at the price of a second
download. Each of these had to be answered with a measurement, not assumed; the answers are in
[What was built](#what-was-built-2026-12-15):

- **`panic = "unwind"`** is a workspace-wide profile: what it does to the size and the behaviour of
  every ssoxy binary, which the spike (a crate that was not ssoxy) did not measure. If it is too
  much, the renderer is a child process after all.
- **`Page` is not `Send`**: one dedicated thread owns the browser, with a channel in front.
- **The private-address guard of ADR 0066 must cover what a page's scripts fetch**, not only the
  address of the page: obscura's own guard (`obscura-ssrf`, which refuses private addresses unless
  `--allow-private-network`) has to be read to see whether it covers redirects, sub-requests and a
  second DNS answer, or ssoxy's own resolver has to be handed to its transport.
- **No state between loads:** a fresh browser, no cookie, no storage, for each page.
- **A company's TLS inspection:** it reads `SSL_CERT_FILE`, not the system's roots; ssoxy hands it a
  bundle of Mozilla's roots and the system's, as
  [ADR 0064](0064-quiet-client-trusts-the-system-roots.md) does for the quiet client.
- **Windows on ARM64:** obscura's releases have no `aarch64-pc-windows-msvc` build and ssoxy ships
  one. Whether the V8 crate has a prebuilt library for it is not checked; the renderer may be off
  on that target.
- **The user agent and `Accept-Language`:** settable only at start (the stealth build ignores the
  CDP overrides), and the handshake stays Chrome 145's, so a user agent of another version would
  not match it. With no session to keep consistent, the renderer keeps its own Chrome 145
  identity, and `Accept-Language` stays `en-US` unless obscura grows a setting for it.
- **Marks and pace** are ssoxy's, as for any page: the same judgment of what comes back, the same
  1.5 s per host. `via.tiers` needs a word for it, and the docs say it.

## What was built (2026-12-15)

`Browser::anonymous` (ADR 0066) still fetches the page with the quiet client first, and a page that
is an answer is returned as it was. A page that is not, but is a 2xx HTML page that no mark
questions and either says that its scripts draw it (`needs_scripts`) or belongs to a site whose
`render` says so, is drawn by the renderer, and what it drew is judged as the quiet page was
(`answers`), with one more refusal: a drawn page that still shows a `<noscript>` that asks for
JavaScript, or an empty app root, and next to no text (`still_a_shell`), is no answer, because a
script of it failed or needed more of a browser than this is. Everything else is the click, as
before. The renderer is reached from nowhere else (`tests/no_fallback.rs` reads the source for it),
only when the quiet client is on (`web.quiet: false` and a proxy on the machine turn it off), and
`via.tiers` says `renderer`. A load that scrolls, reads a file its scripts fetch or probes is not
drawn: the renderer has no scroll, and the one page measured with scrolling came back with 12 of
its 42 cards (above). It waits for a site's `ready`, or for the page's text to
stand still for half a second (three seconds when `ready` never matches; the own browser's tab
waits for 400 ms), at most 25 s as the quiet client does, and is paced as a second load of the host
(1.5 s). A page whose data arrives later than that stillness, with static text enough to be
an answer, is read as it was: no test serves a slow API.

Each requirement above, as it turned out:

- **`panic = "unwind"`.** `ssoxy` is the one binary that ships (`e2e` and `xtask` are not default
  members). Built twice from the same commit with the same flags (Windows x64, Rust 1.100.1,
  `crt-static`, the release profile), without obscura: **23,053,312 bytes with `abort`,
  30,715,904 with `unwind`: +7.66 MB, +33%**. The start-up is the same: `ssoxy --version`, median
  of 30 runs, three rounds, 18.4, 17.8 and 18.0 ms with `abort` and 17.8, 18.0 and 17.8 ms with
  `unwind`. Cargo takes `panic` from the workspace profile only, so there is no way to unwind
  in obscura's crates and abort in the others, and every crate unwinds. What that would change
  for everything else, and what is done about it, is [below](#what-panic--unwind-does-outside-the-renderer):
  a hook puts the abort back for every thread but the renderer's. `cargo test` has always built
  tests with unwinding, so every test ran that way already. The sum is smaller than a child
  process would be: the executable stays 23 MB and obscura's own is 79 MB in
  the release archive, with a second copy of wreq and BoringSSL, where embedding adds 52.5 MB and
  shares them.
- **`Page` is not `Send`.** One thread, `ssoxy-renderer`, owns the engine, with a current-thread
  runtime and a channel in front; it starts with the first load, so a run that never draws a page
  has no thread and no V8. Loads go through it one at a time, each in a `catch_unwind` (the
  engine's ops catch their own panics; this catches the rest), and the caller has 30 s (25 s of
  load and 5 s of grace). Loads take turns behind a lock, so a load's 30 s are its own and the
  queue's wait is not counted (it was, and a thread busy behind a few slow pages was taken for a
  stuck one). A caller that goes away (the host cancelled the call) is taken for a stuck thread
  too, and a new one starts for the next load. A page's time is shared out: 20 s for the engine to load it and run its scripts, `settle`
  waiting until 3 s before the 25 s are up and the last 3 s to read what is there. The engine is used through `obscura-browser` and `obscura-net`, not the
  `obscura` crate, a thin wrapper that can't do three things the renderer needs: bound a look at
  the page (its `evaluate` has no limit, so a page that replaces `document.body` or `outerHTML`
  with a loop would hold the thread; `evaluate_with_timeout` has one), cap the navigation
  (`set_navigation_timeout`, which also caps the script phase), and say for a context that this
  machine's network is off limits (`allow_private_network: false`). A script that never returns is
  cut by obscura's watchdog a second after the navigation's limit (20 s), and a heap limit guard is
  obscura's too. Tested with the limit at 4 s: `while (true) {}` ends the load in 5.9 s, a page
  that hooks `outerHTML` or `readyState` with a loop ends it within the load's time, and the next
  page reads as it should each time. A first version on the wrapper did not: `while (true) {}`
  held the thread for 30 s, the engine's default. A script that fills the heap (`#[ignore]`, by
  name) ends the load in 2.5 s, with 1,465 MB at its peak (debug build, Windows, whole test
  process), against 44 MB for a load of an ordinary script-built page. A DOM nested 100,000 deep
  by script and a script that recurses without end both ended without overflowing the thread's
  default stack (obscura gives its own threads 512 MiB, for rendering code this build leaves out:
  its `render` feature is off). What it cannot cut off is native code. A document nested 40,000
  deep by markup holds the thread for far longer than a load has: the time grew as the square of
  the depth, 1.2 s at 2,000, 2.3 s at 5,000, 20 s at 20,000 and over 30 s at 40,000 (debug build,
  Windows). So a caller that hears nothing in 30 s takes the thread for stuck, starts a new one for
  the next loads and leaves the old to end when it gets out of that, or with the process; a hostile
  page can still burn one core for as long as its document takes, for up to four threads at
  once, after which loads fail at once ("held up by earlier pages") and the page waits for the
  click, until one of the four gets out. The roots the engine is to trust are read once, when the
  renderer is made, and each thread writes them to a file of its own when its first load asks (a
  thread that takes another's place does not read the system's store through the file of one that has
  gone). That, a fatal V8 failure (which
  ends the process) and a page's memory (1.5 GB at the heap's limit) are what a child process
  would contain, and the argument for one if they matter.
- **The guard covers a page's own requests.** Read in obscura's source at the commit pinned:
  every request of the page, the document's and its scripts', styles', frames' and the rest's, goes
  through `validate_url`, which refuses a private, loopback or link-local address (the whole range
  list of `obscura-ssrf`, which is wider than ADR 0066's in places: 6to4, Teredo and
  `192.88.99.0/24`, where ADR 0066 alone has `fec0::/10`) and the
  names `localhost` and `*.localhost`; every redirect hop is checked again before it is followed
  (`validate_url(&next_url)`, and `validate_fetch_url` for a script's `fetch` and XHR, hop by hop);
  and the DNS resolver of the engine's HTTP client, stealth and not, is `SsrfGuardResolver`, which
  fails a name that resolves to any such address at the moment of connecting, so a name that
  answers differently on a second look reaches nothing. Only `http` and `https` pass for a script's
  fetch. One thing lifts all of it at once: the environment variable
  `OBSCURA_ALLOW_PRIVATE_NETWORK`, which `Renderer::start` refuses to start with (any value but a
  no). ssoxy adds two checks of its own: a URL that is not `http` or `https` is refused before the
  engine sees it (its own URL check admits `file:`, which its loader then reads only when
  `allow_file_access` is set, and it is not), and the address the page ended at goes through
  `quiet::reach`, as the quiet client's first one does. Tested against a web of the test's
  own (an HTTP proxy that answers each request itself, since the engine refuses the loopback where a
  test's server is, and a request for an address of this machine would show up there): a page that
  asks for nine spellings of this machine's addresses (`127.0.0.1`, `localhost`, `[::1]`, the
  metadata address, a private `10.` and `192.168.` address, `0x7f.1`, a decimal form and a mapped
  IPv6 one) in every way the engine has of asking (a script's `fetch`, XHR and `Worker`, and a
  `<script>`, `<link>` and `<iframe>`, as written in the markup and as a script adds them), by a
  redirect, and by a navigation by script, reaches nothing; a page whose own address is one of
  them, or redirects to one, fails; a `file:` URL as the page and as everything a script can name
  (`fetch`, XHR, `<iframe>`, `<script>`, `<img>`) reads nothing of a file next to it. The control
  is the same page asking for a public host of the test web, which is asked for by each of those
  ways. The page asks for more (an image, a beacon, a `WebSocket`, an `EventSource`) and none of
  that reaches the web for a public host either: the engine, built without its render layer, does
  not load images, and the other three are stubs that never connect, so those prove nothing, and
  the guard is shown for the six that do. A `<meta http-equiv=refresh>` is not followed at all.
  What the tests can't show: a name that resolves to a private address (the test web is a proxy,
  which resolves for the engine); that is obscura's own tests.
- **No state between loads.** Each load builds a browser context and a page of its own
  (`BrowserContext` and `Page`) and drops them with the page: no cookie jar, storage, IndexedDB or cache is shared, and none is read from
  disk (no `storage_dir`). One thing is process-wide: obscura keeps a cache of compiled classic
  scripts of up to 32 MB, keyed by their origin, name and source, so a script one load ran is
  compiled once for the next; it holds what the web served any visitor and nothing the user
  has. Tested: a page that sets a cookie with `Set-Cookie` and with
  `document.cookie`, `localStorage` and `sessionStorage` is followed by a page on the same host
  that reads `[]`, `null` and `null`, and whose request carried no `Cookie` header.
- **A company's TLS inspection.** The engine reads `SSL_CERT_FILE` (and `SSL_CERT_DIR`) and never the
  system's store, and a file there replaces its bundled roots. On its thread, before the first
  load, the renderer writes Mozilla's roots and the system's (read as the quiet client reads
  them, so `SSL_CERT_FILE` and `SSL_CERT_DIR` of the user replace the system's) into one PEM file in
  the temporary folder, and sets `SSL_CERT_FILE` to it for the rest of the run. The file goes with
  the renderer (`Browser::shutdown`, or the thread ending). Testing it found three things. On
  Windows `std::env::set_var` sets the process's environment block, and the engine's C library
  (BoringSSL) reads `SSL_CERT_FILE` with `getenv`, from the C runtime's own copy of it, which
  `set_var` does not touch: the engine then trusted no root at all, Mozilla's included, and failed
  every HTTPS page with `CERTIFICATE_VERIFY_FAILED`, with a bundle on disk that held the right
  certificates. So the renderer also sets it there with `_wputenv_s` (a path the C runtime's code
  page can't hold would fail the same way, and those pages go to the click). Second, the file has to
  be closed: a `tempfile::NamedTempFile` holds it open for deletion on Windows, which refuses every
  other opener. And third, it is set for the whole process, so a program ssoxy starts inherits it,
  and a thread of ours reading the environment at that moment is a race `std::env::set_var` warns
  of; that is why the call is `unsafe` and why this is a TODO: obscura has no setting for it
  ([obscura#1939](https://github.com/h4ckf0r0day/obscura/issues/1939), which also asks for a
  private-network setting that wins over the variable). A test starts a renderer with `SSL_CERT_FILE` naming a PEM file that holds a
  throwaway certificate (what a company's root in the system's store would be), loads
  `https://lab.test/` through a proxy that tunnels it to a local TLS server, and gets the page. It
  failed with `CERTIFICATE_VERIFY_FAILED` until the three fixes above were in.
- **The user agent and the identity.** The user agent is set at start, on the builder, as the
  stealth build ignores a change after it: the engine's own for this machine's system with the
  Chrome version of the quiet client (`Chrome/{major}.0.0.0`), so the two loads of a page say one
  browser. That is not a Chrome 149 user agent on a Chrome 145 handshake that a site could tell
  apart: wreq-util, which both use, builds the profiles of Chrome 126 to 149 with the same function
  for TLS and HTTP/2 (`v132::build_emulation`) and the same header initializer, so they differ in
  the version and the GREASE brand of `sec-ch-ua` and nothing the handshake shows. Measured
  against a local TLS server that records the hello and the HTTP/2 opening
  (`quiet/fingerprint.rs`), the renderer and the quiet client at Chrome 149 send the same JA4 (`t13d1516h2_8daaf6152771_d8a2da3f94cd`) and the same JA3 with its extensions
  sorted, the same HTTP/2 SETTINGS (`1: 65536, 2: 0, 4: 6291456, 6: 262144`), the same connection
  WINDOW_UPDATE (15,663,105), the same pseudo-header order, the same user agent and the same
  `sec-ch-ua`; this is the page's own request only, and not what its scripts fetch. One difference shows: the order of the other request headers is the engine's own
  (`user-agent` right after `sec-ch-ua-platform`, `upgrade-insecure-requests` and `sec-fetch-user`
  last), where the quiet client sends Chrome's, which ADR 0058 measured against a real Chrome. A
  site that fingerprints the order of headers can tell them apart.
  `Accept-Language` stays `en-US,en;q=0.9`: the engine has no setting for it, so a page that
  localizes by it is drawn in English where the quiet client asked for the user's language.
- **Windows ARM64 and the others.** The V8 build the engine links is `v8` 150.4.0, whose release has
  a prebuilt static library for each of the six targets ssoxy ships (`x86_64` and `aarch64` for
  Linux gnu, macOS and Windows msvc; checked on the release's asset list), so no target compiles
  V8 from source. The CI's `build` job ran on this change's pull request (it builds each of the six
  natively, and the Linux ones against glibc 2.28) and all six built, with the V8 library linking
  statically on each, including the glibc 2.28 builds: macOS aarch64 18 min, macOS x86_64 5.6 min,
  Linux x86_64 8.7 min, Linux aarch64 10.1 min, Windows x64 16.7 min and Windows ARM64 19.8 min,
  against the job's 30 minutes. Only the build and `--version` (Windows) ran there: nothing was
  drawn on an architecture but this machine's.
- **Marks, pace and the word.** A drawn page goes through the same `answers` and marks as any other,
  judged by the status and headers of the document it ended on (a stub that moves on by script or
  `<meta>` to a 403 with a bot-management header is the 403), the same 1.5 s per host, and `via.tiers` says `renderer` (`Tier::Renderer`; a new value, so the
  contract's `CONTRACT` stays). The tools tell the agent, as for a quiet page, that it loaded without
  the user's session. `web.quiet: false` turns the renderer off with the quiet client, and so does a
  proxy on the machine (`proxy_in_use()`: the environment's and the system's, which the engine would
  otherwise read itself), so the engine never has one. A load that fails says why in the line the
  tools write for each page (`ssoxy web: host in ssoxy's renderer: ...`, in the MCP host's log of
  the server), and the page waits for the click as before.
- **Updates.** The engine is a git dependency on the tag of its release, locked to the commit, and
  `renovate.json` updates its two crates together, in a pull request of its own, with no wait (git
  tags carry no release date). It runs the scripts of pages inside the process with no sandbox, so
  a security fix in obscura, V8 or deno_core reaches users only with a release of ssoxy: the
  `advisories` job of cargo-deny reports the ones that have a RUSTSEC entry.

### What `panic = "unwind"` does outside the renderer

Audited on 2026-12-15 by reading every site outside the tests. Left at the profile, a panic in any
thread or task but the renderer's would no longer end the process, and `abort` had let nobody look
at what happens then:

| Where | Under `abort` | Under `unwind` |
|---|---|---|
| 28 `std::thread` spawn sites in 17 files (the CDP reader and writer, the relay's copiers, the extension host's worker, the overlay server, the dashboard's workers, the screen "hands") | the process died | the thread dies alone, and whatever waits on it (a channel, a pipe, a join) waits for ever, with the process up |
| 47 `tokio::spawn`, `spawn_blocking` and `JoinSet` sites in 16 files (the proxy's connections, the bridge, `serve`, the extension host, the tools) | the process died | a task's panic is a `JoinError`, and tokio's `Display` for it carries the panic's message (`task 3 panicked with message "..."`, tokio 1.54.2) |
| 34 `.lock().unwrap()` on std locks in 7 files (`serve.rs`'s grants and tokens, the proxy's CSRF state, the upstream's cookie jar, the extension host's pending map, the bridge's state) | the process died with the panic | the panic poisons the lock, and every request after it panics in turn: a proxy or a server that is up and answers nothing, where the process used to die and be started again |
| 25 `Drop` impls (the proxy's CA file, the DevTools browser ssoxy started, a takeover's consent, the dialogs, the terminal) | none ran | each runs on the way out of the panic |
| 3 panic hooks (the clipboard, the terminal, the dashboard) | ran, then the process ended | run first, as before |

None of those is a bug today: each is a path `abort` never let anyone reach. The one that matters
for what ssoxy promises is the second row. At least three sites turn a `JoinError` into an error with `?`
(`browser.rs` and `act/extension.rs`, which read pages and drive the extension, the places that hold
cookie values), so a panic message could end in an answer to the agent, where under `abort` it went
to stderr and nothing else. The `Drop` row is not all loss, a `Drop` that deletes a file would help,
but it is the same row: what a process that survives a panic leaves behind is a new thing to look
at, at 140 sites.

**The fix is one hook, and the audit stops there.** `ssoxy_core::panic::abort_on_panic` is the first
statement of `main` (a source test reads it). The hooks that wrap it (the clipboard, the terminal and
the dashboard) do their own work first and call it; a panic on any thread but the renderer's then
runs the default hook, which prints the message as `abort` did, and aborts, before anything
unwinds. So nothing in that table changes: no thread survives, no lock is
poisoned, no `Drop` runs, no `JoinError` carries a message, and a cookie value in a panic message
goes where it went before and nowhere new. On the renderer's thread (and the threads its runtime
starts, which carry its name) the panic unwinds, and the hook says nothing, because it is the
engine's own (35 op-level panics are caught on purpose in obscura's source) and its message may be a
page's text. One that reaches the `catch_unwind` of the load becomes the load's error, with its
message scrubbed of addresses and cut to 200 characters, which only the trace line shows, and the
page waits for the click. Tested: a child process of the test binary installs the hook and panics, and
is aborted (neither an exit nor a 101, nothing after the panic runs, the default hook's message is
on stderr); on a thread named for the exception it catches the panic, exits normally and prints no
message. What the hook does not do: it cannot stop a crate that replaces the hook without calling
the one before it (the three that wrap it, ratatui's, obscura's, deno_core's and tokio's all call it),
and a library that catches panics on its own threads would abort where it meant to recover:
obscura's own threads (its watchdog, its V8 keep-alive, the macOS idle deadline) end the process
on a panic, as every thread of ssoxy did under `abort`.

This is the conservative choice, and a reversible one: a part of ssoxy that should survive a
panic is named for the hook (or runs on the renderer's thread), after its own audit of the rows
above. Unwinding everywhere would have kept `Drop` cleanups, and cost the rest.

### Size and speed of the build

Windows x64, release profile (`opt-level = "z"`, fat LTO, `crt-static`), Rust 1.100.1, the same
commit before and after:

| Build | `ssoxy.exe` | Zipped | `--version`, median of 30 |
|---|---|---|---|
| `panic = "abort"`, no obscura (shipped) | 23,053,312 B | 10,399,420 B | 17.5, 17.6, 17.8 ms |
| `panic = "unwind"`, no obscura | 30,715,904 B (+7.66 MB) | not measured | 17.8, 18.0, 17.8 ms |
| `panic = "unwind"`, obscura embedded | **83,266,560 B** (+52.5 MB more, +60.2 MB in all) | **32,750,416 B** (+22.4 MB) | 18.1, 18.1, 20.8 ms; again after the last change: 22.2, 17.9, 18.0 ms |

Three rounds each, interleaved. The first build of the last row had the engine through its
`obscura` wrapper crate (83,260,928 B); the table is the build of the head, through its two engine
crates, a few kilobytes more. A run that never draws a page starts no thread and no V8, so
start-up is the same within noise, as the spike found. The release build took about 12 minutes
here with another build running, which is not a measurement of build time. Not measured: the
memory and the time of a load on a real site. A load of the test web's script-built page took
0.85 s for the whole test (a debug build), and the 1.5 s pace of the host comes on top of it.

### Where it reads and where it does not

Measured above on one load each: it matched Chrome on five of nine catalog entries, and on three
that fail the same way in both (a sign-in). It read 12 of the 42 cards of one store's scrolled
list. Google answers it with a captcha where Chrome got results, so a page of a site that
bot-checks an engine it doesn't know goes to the click, which is where the user's own browser can
pass it. What this change adds to that is tested with a web of its own and is not a claim about any
real site: **no real site was loaded** (AGENTS.md has no `ssoxy web` against one), and nothing ran
in the user's browser or through the extension.

## What would reopen the question of replacing the own browser

- A run by the owner where obscura, seeded with the Google cookies of a real session, gets
  results. Then Google through `cookies` is worth a design.
- A renderer whose `Accept-Language` follows the user's and whose headers go in Chrome's order. Its
  user agent already follows the quiet client's Chrome, and its handshake and HTTP/2 opening
  already match (above); those two differences are what is left to tell it from a browser.

## Alternatives

- **Replace the own browser with obscura.** Rejected for the reasons above.
- **Replace the quiet fetch with `obscura fetch --dump original`.** The same transport, a sidecar
  to ship and a fixed Chrome 145. Rejected.
- **Obscura as a child process** (the release's `obscura.exe`, started like Chrome): avoids
  `panic = "unwind"` and the thread and keeps `ssoxy` at 23 MB, at the price of a second download
  of 79 MB (and a second copy of BoringSSL and wreq). It was the fallback if `unwind` cost too
  much: it cost +7.66 MB, and the embedded build is 83.3 MB in all against about 102 MB for the two
  executables, so the owner's choice (embedded) stands. A child would also survive a fatal V8
  failure, which the embedded engine does not.
