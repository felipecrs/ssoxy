# ADR 0058: A quiet fetch before ssoxy's own browser

Status: accepted (2026-12-11; the roots it trusts changed in [ADR 0064](0064-quiet-client-trusts-the-system-roots.md)), with the size of the binary (section 3) accepted by the owner. Section 1 ("under `extension` nothing else loads a page") is narrowed by [ADR 0066](0066-anonymous-first-under-the-extension.md) (2026-12-14): the quiet client loads, with no session, a page of a site the extension refuses. Builds on [ADR 0026](0026-own-browser-looks-regular.md) (the
disguise of ssoxy's own browser), [ADR 0030](0030-extension-loads-every-page.md) (under
`extension`, every page loads in the user's browser) and [ADR 0048](0048-replay-the-pages-own-request.md).
The owner's decision on [#191](https://github.com/felipecrs/ssoxy/issues/191): keep the stealth
approach for the methods that need it and make it good, and under the extension never fall back to
it. The request for Epic's public JSON list of free games, mentioned below, is gone: [#413](https://github.com/felipecrs/ssoxy/pull/413) removed free-game claiming.

## Context

Under `cookies` and `capture`, every page `ssoxy web` loads starts a headless Chrome, opens a tab,
waits for the page to settle and reads its DOM. Most pages the catalog reads have their results in
the first response: schema.org items, a script's data, or plain markup. For those the browser is
the expensive part, and the part a site's bot detection looks at.

An independent benchmark of anti-bot tools in 2026 (ianlpaterson.com, "anti-detect browser
benchmark": seven tools, 651 verdicts on live sites) found that a plain HTTP client that
impersonates Chrome's TLS and HTTP/2 fingerprint (curl_cffi) passed as many of them as a stealth
Chromium fork, and that real Chrome over plain CDP, which is what ssoxy starts, was the best of the
browsers. A cheap request in front of the browser is therefore the most that is left to gain, and
what stays out is unchanged from ADR 0026: no solving or working around a captcha, no proxy or
identity rotation, and no dropping the per-host pace.

## What was tried before

A wreq fast path was built once already, on 2026-12-05, and never reached master: commit `191a6743`
("Fetch public pages over plain HTTP before a browser", with its measurements in `7c0ec07e`) on the
branch `development/fetch-engine-plain`. It sent one request with Chrome 149's profile and the
machine's platform (wreq 6.0.0-rc.31, wreq-util 3.0.0-rc.14), no cookies, a 10 s timeout and an
8 MiB cap, decoded the charset by the answer, a BOM or a `<meta>`, and left the judgment of whether
the answer was the page or a shell to the caller. Measured with one warm headless Chrome 158 on
Windows 11, it took 14 to 458 ms where the browser took 0.9 to 2.4 s on server-rendered pages, and
fell back to the browser, with the same output, on a page its script builds and on a `<noscript>`
wall. I found no note on why it was not merged. What it ran against then has changed, except the
second point:

- ADR 0017 declined TLS impersonation as disguising an automated client; ADR 0026 (2026-12-05) and
  the owner's note on #191 (2026-12-08) allow it for the methods that use ssoxy's own browser.
- ADR 0025 sent public pages under `extension` through a plain HTTP request, which ADR 0030
  removed: under `extension` no other client loads a page. This ADR keeps that and tests it.

What this ADR takes from it: the profile and platform choice, the "the caller judges the page"
split, the shell and `<noscript>` cases as the ones that go to the browser, and an 8 MiB cap.
What it changes: wreq 0.16 (stable) in place of the 6.0.0 release candidates, the installed
Chrome's version in place of a fixed 149, the browser's session in the jar (seeded when a site asks
for it) in place of none, the same pace as the browser, and a test that keeps the extension out.
The old branch added NASM to `mise.toml` for Windows x86_64; the CI runners have it, so this
change doesn't.

## Decision

### 1. Under `extension` nothing else loads a page

ADR 0030 says it; this ADR checks it. Every path that can load a page or start something that
could, read in `crates/webtools` and `crates/core`:

| Path | Under `extension` |
|------|-------------------|
| `Browser::open` (every tool, `fetch`, `probe`, `catalog new`, `check`) | `open_once` matches on the method: the `Via::User` arm calls the extension and nothing else. Failures of it (`site_not_allowed`, `extension_not_connected`) are returned, never retried another way. |
| `Web::visit_as`, before `open` | With the extension unreachable it returns `extension_not_connected` before any load. A new test shows that neither the user's browser nor any tier was asked. |
| ssoxy's own browser (`Browser::own`) | Reachable only from the `Via::Own` arm, `seed` (called only for `Via::Own`) and `act_mux`, which refuses `Via::User`. It had no check of its own: it now refuses to start when the method is `extension`. |
| Actions (`Acts::tab`) | `Via::User` goes through the extension's act host; `Via::Own` is chosen from `plan.user_browser`, which comes from `self.browser.via()`. |
| `probe` and `catalog new` | `self.browser.via() != Via::User` returns a failure before any load. |
| An HTTP client | `ssoxy-webtools` depends on none. Two requests go through `ssoxy_core::upstream`, and neither loads a page: the list of an action whose recipe says it is a public JSON endpoint (Epic's free games), under every method (ADR 0030, last consequence), which reads data with no session and does not stand in for a page that failed to load; and `ssoxy web catalog add <https URL>`, which downloads the site file the user named. |
| `ssoxy request`, the `probe` of core, the proxy | Not part of `ssoxy web`. |

So the answer was nearly "already true". Three changes make it a thing a test breaks, not a thing
a reader checks:

- The quiet client can't be made without an `OwnBrowser`, a value whose field is private to
  `browser.rs` and which `Browser::own_token` makes only for `Via::Own`. No code of another module
  can build the client, whatever it calls, because the compiler refuses it. `Browser::enable_quiet`
  asks for the proof, the accessor the loads read is `None` under the extension, and the own
  browser's `own()` refuses `Via::User` too.
- `browser::tests::under_the_extension_no_other_client_loads_a_page` and
  `tools::tests::an_extension_that_cannot_be_reached_is_an_error_and_no_other_client_loads_the_page`
  run the two ends.
- `crates/webtools/tests/no_fallback.rs` parses every source file as Rust (`syn`), without the
  items marked `#[cfg(test)]` wherever they sit, and compares tokens: only `quiet.rs` names the
  client, only `browser.rs` builds it and makes the proof, only in the `Via::Own` arm of
  `open_once`, and `ssoxy-webtools` has no other HTTP client but those two. It fails when a new
  path appears. The first is named in the test as the owner's to decide (below).

**Under `extension`, one plain request still goes out directly: Epic's public JSON list of free
games** (the existing `ssoxy_core::upstream` request, ADR 0030's last consequence). It is
unrelated to this tier and was there before it, it loads no page and sends no session, and the test
names it as the exception. The owner may want it through the user's browser: that is a decision for
a change of its own.

An extension that can't be reached is `extension_not_connected` with what ssoxy sees of the
browsers (the setup hint), and a site the user hasn't allowed is `site_not_allowed`. Both are what
the call fails with; neither starts another client.

### 2. The quiet fetch, under `cookies` and `capture`

**A page is first fetched with an HTTP client that sends Chrome's TLS and HTTP/2 fingerprint.**
The client is [wreq](https://github.com/0x676e67/wreq) with the Chrome profiles of wreq-util: its
TLS is BoringSSL, as Chrome's is. It follows redirects by hand, sends the cookies of the user's
session for the hosts that may see it and none elsewhere (a hop out of the session's hosts
drops it, as the browser's private context does), takes the `Accept-Language` of the
config's `lang`, else of the machine (as the browser's own default is), and uses no proxy. When a
proxy is set (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` or the system's), the tier isn't started: one
line on stderr says so and names `web.quiet`, and the browser, which uses the proxy, loads the pages.
The whole load, redirects and body included, has 25 seconds; a redirect inside a host is not a new
page load and isn't paced, and a hop to another host is. The body is read piece by piece, as the
client decompresses it, and stops with an error at 8 MiB of what it unpacks to (the biggest page among the test fixtures is 195 KB), so that neither an
archive that unpacks to more nor a page that never ends fills memory. It is decoded as a browser
decodes it: byte order mark, then the header's charset, then a `<meta charset>` or
`http-equiv` in the first 1,024 bytes, then UTF-8 when the bytes are, else windows-1252. A failure
says what to try by what failed: a name that doesn't resolve, a site that doesn't answer and a
failed TLS handshake each have a hint of their own. ssoxy never skips the certificate check. Each host is paced at one load every 1.5 seconds, and four loads run at
a time, as the browser's do: the quiet tier shares the browser's pacing table and tab permits.

**The response is judged as a browser's page is.** It is a `Page` with the response's HTML in
place of the DOM, and the tools read it with the same extraction and the same marks (captcha,
sign-in, consent, rate limit, subscription). What comes of it:

| Response | What happens |
|----------|--------------|
| The extraction finds what it reads (`each`, `page`, a script's data, schema.org items, the text of a page) | It is the answer. `via.tiers` is `["quiet"]`. |
| A captcha or bot check, a sign-in, a consent page, a rate limit, a subscription wall, a 401 or 403 with no content | The answer is what it is for a browser's page: `needs_user` or the error. ssoxy copies the session for a sign-in wall as before, and loads the page quiet again with it. **It is never loaded in the browser as a way around a refusal.** |
| An error status (404, 5xx) | The site's answer. The browser would get the same one. |
| A 2xx web page with nothing of what the site reads, no refusal, and a sign in its markup that it needs its scripts: a `<noscript>` that asks for JavaScript, or an empty app root (`#root`, `#app`, `#__next`, `#__nuxt`) with scripts to fill it, on a page with next to no text of its own; or, on a page with under 2,000 characters of text whose content (`main`, else the body, links included) shows next to none, a `<noscript>` in `main` that asks for JavaScript, or an empty custom element there with a module script | It needs its scripts: `via.tiers` is `["quiet", "browser"]`, and ssoxy's own browser loads it. |
| A 2xx page with nothing to read and no such sign: a script-only stub, a blank page, an empty `202` | It may be a check no mark knows, so the browser is not asked. It is the answer, with a warning that it was short and no sign of scripts. |
| A short page that is simply short: a terms page, a page of no results | Its answer. A quiet page is never loaded a second time for being short. |
| A response whose headers or cookies name a bot-management product (`cf-mitigated: challenge`, `x-datadome`, the `_abck`, `datadome`, `_px*`, `incap_ses` cookies), when it is an error or shows no text of its own | A check: `needs_user`. The list is data, `headers` of `challenges` in the catalog; a protected site sets the cookies on its ordinary pages too, which is why a page with its text is not one. |
| A 2xx response that is no web page (a PDF, JSON) | The browser reads it, as it shows it its own way. |
| A failure of the connection (a TLS inspection, a proxy that only the browser uses, a timeout) | The call fails, with a message that names `web.quiet: false`. The browser doesn't take over: a reset connection is also what some sites send a client they have decided to turn away, and the browser answering it would be a way around that. |

The line is one function, `page::needs_scripts`, tested case by case. It asks for a positive sign,
because the browser must never be a way around a check: it escalates only on what the page itself
says, and a short page, which is also what a check no mark knows looks like, is not one. An earlier
version of it escalated on any 2xx page that held nothing found, and a `fetch` of any short URL
(`found` there is "the page has 1,500 characters of Markdown") loaded twice. It no longer does:
`found` says whether the content asked for is there, and not why it isn't.

**A site can say it needs a page rendered:** `"render": true` in its file loads it in the browser at
once, for a site whose first response holds a few results, or something that looks like them,
and not all. A site with `scroll`, a page that reads a linked file, and a probe are loaded in the
browser too, as they need scripts. It is data, not code (AGENTS.md): `crates/webtools/tests/no_site_in_code.rs`
still passes, and `schema/catalog-entry.schema.json` and the catalog page document the key.

**One switch, in the config file:** `"web": {"quiet": false}`. There is no flag: a flag is another
way to start the tier in a way someone has to remember, a person who needs the browser for a
network sets it once, and the dashboard lists the key from the schema. Under `extension` it does
nothing, because there is no tier to turn off.

**Which Chrome it sends.** A site that sets a cookie for a browser may tie it to the user agent and
the TLS fingerprint it saw. ssoxy's own browser is the user's installed Chromium browser, so the
quiet tier sends the Chrome nearest to it: it reads the `Last Version` file of the browser's user
data folder, which the browser writes at each start (nothing is started to read it), and takes
the newest profile of wreq-util that is not newer than it. When the file isn't there, or the
version is newer than every profile (wreq-util has Chrome 126 to 149 at this version), it takes
the newest. The user agent, the client hints and the TLS and HTTP/2 settings are all the profile's,
so they agree with each other, and the major is the browser's whenever a profile for it exists
(126 to 149 now). When the installed browser is newer than the newest profile, the quiet client
sends a Chrome older than the browser path's user agent says, and the table below says by how much.
`Accept-Language` is measured with and without a language set: the header's value changes, and its
place among the headers doesn't. On the machine measured, Chrome 158 is installed and the newest profile is 149, so the quiet client sends Chrome 149 and the table below shows the gap: the extensions and signature algorithms Chrome added after 149. The platform in the headers is the machine's.

**How an answer says it.** `via` has a `tiers` list (`quiet`, `browser`, or both; absent when every
page came from the cache). Under `extension` it is `["browser"]`. A `tool` line of the local log
carries the same words (`tiers`), as ADR 0042 and ADR 0044 allow: words of ssoxy's own, never a
page, a query or a cookie. Cookie values stay in memory: the jar is the client's, never written,
and never in a message: a failure says the kind of the failure and its deepest cause, without the
address's query.

### 3. What it costs

All of it measured on one machine: Windows 11 x86_64, Chrome 158, the Rust toolchain of
`mise.toml`. Nothing here touched a real site: the servers are on this machine.

**(a) The connection, quiet client against headless Chrome.** A TLS server on `localhost` with a
throwaway certificate reads the raw ClientHello (JA3 and JA4 computed by the test, GREASE left out as
the specs say) and the first HTTP/2 frames. Chrome is the one ssoxy starts (headless, a throwaway
profile, no window) and loads the page; the quiet client then fetches it. Run it with
`SSOXY_REQUIRE_BROWSER=1 cargo test -p ssoxy-webtools --lib chrome_and_the_quiet_client -- --nocapture`.

| | Chrome 158 | quiet (profile Chrome 149) | |
|---|---|---|---|
| cipher suites | 15, `1301 1302 1303 c02b c02f c02c c030 cca9 cca8 c013 c014 9c 9d 2f 35` | same | same |
| supported groups | `11ec 1d 17 18` | same | same |
| ALPN | `h2`, `http/1.1` | same | same |
| HTTP/2 SETTINGS | `1:65536 2:0 4:6291456 6:262144` | same | same |
| HTTP/2 WINDOW_UPDATE | 15663105 | 15663105 | same |
| request headers, in order | `:method :authority :scheme :path sec-ch-ua sec-ch-ua-mobile sec-ch-ua-platform upgrade-insecure-requests user-agent accept sec-fetch-site sec-fetch-mode sec-fetch-user sec-fetch-dest accept-encoding accept-language priority` | same | same |
| `accept-encoding` | `gzip, deflate, br, zstd` | same | same |
| extensions | 18 | 16: lacks `0x29` and `0xca34` | differs |
| signature algorithms | 11, with `0x0904 0x0905 0x0906` first | 8: lacks those three | differs |
| JA4 | `t13d1518h2_8daaf6152771_2bb9b08230bf` | `t13d1516h2_8daaf6152771_d8a2da3f94cd` | differs |
| JA3 (extensions sorted), MD5 | `fc2a28e7510947164c2a939bf8fd762d` | `8e19337e7524d2573be54efb2b0784c9` | differs |

Everything wreq-util 0.2.1 models matches. What differs is what Chrome added after 149, which no
profile has; the fix is a newer wreq-util. The test holds JA3 and JA4 to equality when the installed
Chrome is the version of the profile, and holds the rest to equality always. It does not run
without `SSOXY_REQUIRE_BROWSER`, because it needs the installed browser; a second test, which always
runs, checks the client against Chrome's known SETTINGS, pseudo-header order, JA4 shape and GREASE
without a browser.

**(b) Time to load a page.** A lab server on this machine serves a page of 300 products with its
content in the response. "Own browser" is ssoxy's own headless Chrome, its page loaded with `render`
set, as it would for a site that needs its scripts. Numbers are from the test profile (unoptimized),
three runs; `cargo test -p ssoxy-webtools --test quiet_timing -- --nocapture` with
`SSOXY_REQUIRE_BROWSER=1` prints the table.

| | quiet | own browser |
|---|---|---|
| start | 8 to 14 ms (client built) | none: started with the first page |
| first page, cold | 23 to 46 ms | 3.7 to 3.9 s (browser started) |
| a page afterwards, median of 5 | 15 to 34 ms | 2.8 s |

The browser's time includes opening a tab and polling the page until it has settled (in steps of
400 ms); it was not split further. The lab is the best case for the quiet tier: a page that needs
its scripts costs the quiet load and then the browser's.

**(c) What it adds to the binary and the build.** Release builds, `cargo build --release --locked -p
ssoxy`, ssoxy's own profile (`opt-level = "z"`, LTO, stripped), a clean target directory, the same
machine, the base commit against this branch.

| | `ssoxy.exe` | build, clean |
|---|---|---|
| base (`811ea7c7`) | 13,784,576 B (13.15 MiB) | 6 min 56 s |
| this branch | 19,343,360 B (18.45 MiB) | 10 min 12 s |
| difference | +5,558,784 B (+5.30 MiB, +40 %) | +3 min 16 s (+47 %) |
| this branch without the compression decoders (`gzip`, `brotli`, `deflate`, `zstd`, `charset`) | 18,950,144 B | not timed |

The decoders are 0.39 MiB of it; the rest is BoringSSL and wreq's own HTTP/2 stack next to the
rustls and hyper stack that `ssoxy_core::upstream` already links. The decoders stay, because Chrome
sends `accept-encoding: gzip, deflate, br, zstd` and a client that sent less would differ from it.
The build times came with other builds running on the machine; read them as an order of magnitude.

All six targets, from the CI `build` job (run of this branch against the last run on master): the
size of each release archive (`ssoxy-<target>.zip` or `.tar.gz`, so compressed), and the time of
the job. The job time includes cache restores, so it moves from run to run: read it as an order of
magnitude.

| Target | Archive, master | Archive, branch | Difference | Job, master | Job, branch |
|---|---|---|---|---|---|
| x86_64-unknown-linux-gnu | 7,425,813 B | 9,485,842 B | +2.06 MB (+28 %) | 5.2 min | 6.7 min |
| aarch64-unknown-linux-gnu | 6,944,403 B | 8,862,068 B | +1.92 MB (+28 %) | 4.8 min | 7.5 min |
| x86_64-apple-darwin | 6,142,628 B | 8,025,448 B | +1.88 MB (+31 %) | 6.0 min | 7.7 min |
| aarch64-apple-darwin | 5,589,303 B | 7,314,621 B | +1.73 MB (+31 %) | 8.9 min | 3.8 min |
| x86_64-pc-windows-msvc | 6,189,363 B | 8,385,510 B | +2.20 MB (+35 %) | 10.8 min | 14.5 min |
| aarch64-pc-windows-msvc | 5,881,541 B | 7,678,404 B | +1.80 MB (+31 %) | 10.0 min | 13.3 min |

Two targets needed more than a dependency. Windows ARM64: BoringSSL's Visual Studio build links the
x86_64 assembly objects on that runner (`LNK1181` on `aes-gcm-avx2-x86_64-apple.obj`); setting the
processor for cmake did not help, and building it with Ninja and clang-cl, which aws-lc-sys needs on
that target too, does (a step of the `build` job, with a TODO to drop it). The Linux targets build
with cargo-zigbuild at glibc 2.28 without a change.

### What is left, said plainly

- **A check page of a vendor nobody knows can still be loaded in the browser.** A 2xx page with a
  `<noscript>` that asks for JavaScript (or an empty app root or custom element with scripts),
  next to no text in its content, and no mark, header or cookie in the catalog that names it,
  looks like a client-rendered shell, and is. That is inherent to deciding by what the page says of itself.
  Every product the catalog knows is data in `challenges`, and a user who meets one it doesn't
  adds its marks.
- **The other side of the same rule is deliberate.** A shell that carries a bot-management cookie
  or header and shows no text is a check (`needs_user`), though it may be an ordinary shell of a
  protected site. The way out is `web.quiet: false`, which loads every page in the browser.
- **Memory.** The body stops at 8 MiB of decoded bytes, but the client's decoder holds a window
  while it unpacks (zstd's may be up to 128 MiB, transiently), and a page at the cap is copied
  and parsed several times (the bytes, the text, the DOM). The limit is a few times 8 MiB for the
  one load in flight, four at most. 8 MiB is 40 times the largest page among the fixtures.
- **Not detected: a proxy set by a PAC file or WPAD, or by GNOME's settings.** The quiet fetch
  then runs without it and fails with a message that names `web.quiet`. There is a TODO with what
  to look for.
- **The session jar** drops cookies for a public suffix (`cookies-psl`, the `psl` crate the
  workspace already has, at the same version: no new code in the build). Its `Accept-Language` is
  the config's `lang`, else the machine's language, and the profile's own `en-US` for the `C` and
  `POSIX` locales. The client never retries a request itself (a refused stream or a GOAWAY would
  send it again outside the pacing), and when it can't be built at all the command goes on with
  the browser and says so.

## Alternatives

- **Always the browser** (what ssoxy did). It starts a browser for each run, and a bot check looks
  at it at each page.
- **A custom TLS config on rustls** (the client ssoxy already has). rustls can't send Chrome's
  extension set, its GREASE or its permutation, and the point is to send them.
- **Escalate to the browser on any failure of the quiet client.** It would also be the way around a
  connection a site reset on purpose. A person behind a TLS inspection sets `web.quiet: false` once. (Changed 2026-12-14, ADR 0064: a root in the system's store is now trusted, and `web.quiet: false` stays for a root only the browser has.)
- **Solve or wait out a check in the quiet tier, or rotate identities.** Out of bounds since
  ADR 0017 and not changed by ADR 0026.
- **curl-impersonate through a child process.** A binary to ship per target and to keep current,
  for the same fingerprint.

## Consequences

- A dependency of its own: wreq 0.16 and wreq-util 0.2, and through them BoringSSL, which is
  built from source with cmake (and NASM on Windows x86_64). wreq 0.16 depends on a release
  candidate of its runtime crate, `wreq-rt 0.2.2-rc.x`; the stable 0.16 line is the one the
  owner asked for, and the pin is in the manifest with a TODO.
- It uses the Mozilla roots that wreq bundles, not the operating system's store. A network that
  re-signs TLS with a company root fails the quiet tier with a message that names the switch.
  (Changed 2026-12-14, ADR 0064: it now trusts the bundled roots and the system's store.)
- Chrome changes its fingerprint now and then. The comparison test
  (`chrome_and_the_quiet_client_send_the_same_connection`) starts the installed Chrome headless on
  a throwaway profile and compares it with the quiet client; it runs wherever
  `SSOXY_REQUIRE_BROWSER` is set, and fails when wreq-util's newest profile no longer matches the
  browser, which is the sign to update wreq-util.
- A page that says it needs its scripts costs a load of each tier. A short page, a page of no
  results and a blank one load once.
- Under `extension`, nothing changed. The one plain request left is Epic's public JSON list
  (above), which stays until the owner decides.
