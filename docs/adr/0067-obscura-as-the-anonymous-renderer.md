# ADR 0067: obscura is the anonymous renderer, not ssoxy's own browser

Status: the direction is accepted (2026-12-14, the owner's decision); nothing of it is built. The
owner asked on 2026-12-14 to integrate [obscura](https://github.com/h4ckf0r0day/obscura) and
replace what ssoxy has for loading pages with it, in the hope that it gets Google through the
`cookies` method and lets code go. This ADR is the investigation, and what it led to: obscura does
not replace ssoxy's own browser, and it is the planned renderer for the session-less load of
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
It ignores `HTTP_PROXY`, so ssoxy would pass `--proxy`. It blocks private addresses unless told
not to.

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
after ADR 0066 ships.** Why it is not a replacement:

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
  ssoxy's 19 MB. As a library it is a git dependency, adds 51.5 MB to a binary (spike above), and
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
download. Before it lands, each of these must be answered with a measurement, not assumed:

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

## What would reopen the question of replacing the own browser

- A run by the owner where obscura, seeded with the Google cookies of a real session, gets
  results. Then Google through `cookies` is worth a design.
- A user agent and `Accept-Language` that follow the installed Chrome, with a TLS profile to match.

## Alternatives

- **Replace the own browser with obscura.** Rejected for the reasons above.
- **Replace the quiet fetch with `obscura fetch --dump original`.** The same transport, a sidecar
  to ship and a fixed Chrome 145. Rejected.
- **Obscura as a child process** (the release's `obscura.exe`, started like Chrome): avoids
  `panic = "unwind"` and the thread and keeps binaries at 19 MB, at the price of a second
  download. The fallback if the measurements above go badly; the owner prefers embedded.
