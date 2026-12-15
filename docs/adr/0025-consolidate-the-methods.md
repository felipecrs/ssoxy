# ADR 0025: Keep three methods, in one binary

Status: accepted (2026-12-05). Its sentence that one browser loads every page, the one the method names, is amended by [ADR 0068](0068-the-browser-that-loads-the-pages-is-not-the-one-the-session-is-in.md) (2026-12-15): `render` names the browser ssoxy starts. Supersedes ADR 0003 (`ssoxy-devtools`), ADR 0004 (`ssoxy-browser`), ADR 0005 (one binary per method), ADR 0006 (`ssoxy-ui`) and ADR 0021 (ssoxy-webtools' sign-in window). Amended the same day to put the three methods and the web tools in one `ssoxy` binary (see [One binary](#one-binary)). The sections before it name the binaries as they were then. Its per-OS default method is superseded by [ADR 0027](0027-extension-by-default.md) (2026-12-05): `extension` on every OS. Its plain request for a page outside the catalog under the extension is superseded by [ADR 0030](0030-extension-loads-every-page.md) (2026-12-09): the user's browser loads every page. Its `webtools.allow` is the top-level `allow` of [ADR 0040](0040-one-allow-list.md) (2026-12-09), which every method reads.

## Context

ssoxy grew into a gallery of seven binaries: `ssoxy-cookies`, `ssoxy-extension`, `ssoxy-devtools`,
`ssoxy-browser`, `ssoxy-ui`, `ssoxy-capture` and `ssoxy-webtools`. Each method is code, CI time,
README and SECURITY.md text, and something a user has to choose between. An audit of what each one
does that no other does, and what it costs, found that most of that cost buys little:

| Method | What only it does | What it costs |
|---|---|---|
| `ssoxy-cookies` | Reads Firefox on every OS, and Chromium browsers on macOS and Linux with nothing installed or running | 136 crates. On Windows it can't read Chrome or Edge 127+ (App-Bound Encryption) without injecting code |
| `ssoxy-extension` | Reads the running Chrome or Edge on Windows with no prompt per run, and sees a new login at once. One extension an IT department can review and allow | The extension and a native host |
| `ssoxy-capture` | Works when the cookie store can't be read and the extension isn't allowed: it copies the request out of DevTools on screen | Takes the keyboard for a few seconds; three e2e suites |
| `ssoxy-devtools` | Cookies over the DevTools port, `running` (an Allow click every run) or `dedicated` (ssoxy's own profile) | A debugging port endpoint security products watch (company-machines.md) |
| `ssoxy-browser` | The cookie never leaves the browser | An Allow click every run, a forced `Origin`, answers only at the end, a 5-minute limit; the extension reads the same browser silently |
| `ssoxy-ui` | Reads a page without touching the cookie store | GET only, small JSON bodies, takes the keyboard and the clipboard (ADR 0006 called it a last resort) |

The opt-in `app-bound` build feature of `ssoxy-cookies` read Chrome's v20 cookies on Windows by
injecting code into a Chrome it started, as infostealers do. No release ever carried it, and it
read nothing the extension can't. The hidden `--token-env` flag only said what replaced it in
v0.5.0, and its own TODO promised to drop it after that.

## Decision

ssoxy keeps three ways to borrow the session:

- `ssoxy-cookies`, the default on macOS and Linux.
- `ssoxy-extension`, the default on Windows, and the most honest one: the user installs one
  extension, and their browser hands over the cookies for the sites they allowed.
- `ssoxy-capture`, the fallback when the cookie store can't be read and the extension isn't
  allowed. It keeps `crates/ui` as the library of screen helpers it drives the browser with.

It drops `ssoxy-devtools`, `ssoxy-browser` and `ssoxy-ui` with their CI, docs and tests; the
`app-bound` feature, so `ssoxy-cookies` points at `ssoxy-extension` when it meets v20 cookies; and
`--token-env`. ssoxy is pre-1.0, so no migration is owed. A config file whose `method` names a
dropped method fails to load with the usual unknown-value error; the `devtools` key is skipped with
the usual warning for an unknown key.

`ssoxy-extension` gains `serve` (ADR 0014 planned it), so `serve` keeps working on Windows with
Chrome or Edge, where `ssoxy-cookies` can't read v20 cookies.

## Webtools backends

ssoxy-webtools had its own ways into a browser: its own persistent profile of the user's browser,
signed in with `ssoxy-webtools login` or a sign-in window it opened while serving (ADR 0021), and
DevTools into the user's running browser (`--devtools running`), an Allow click per start. With
`--devtools auto` it tried its own profile first and fell back to the user's browser, remembering
per site which one worked. A fallback hides which browser read a page, and with whose session.

ssoxy-webtools now has two backends, and the config's `method` picks one:

- `extension`: the user's running browser, through the extension.
- `cookies` or `capture`: ssoxy's own headless browser on a throwaway profile, a new temporary
  directory per run, deleted on exit, on Ctrl-C and on SIGTERM. A run that is killed leaves it, and
  the next run deletes it: the profile's lock file, which the system frees when its process ends,
  tells a live run's profile from a left one. It starts with no cookies. When a host in the site
  catalog or in `webtools.allow` shows it a sign-in page, ssoxy reads the user's cookies for that
  host by the same method the proxy uses, copies them in over CDP and loads the page once more.
  Under `cookies` a bare 401 or 403 there counts too, since reading the store is silent. Under
  `capture` it doesn't: each read asks for the user's screen and opens a browser window with
  DevTools for a few seconds, which a store's bot block (a 403) is no reason for. It reads them
  again at each wall, so a sign-in in the user's browser counts on the next call. When the wall
  stays, it opens no window: the answer tells the user to sign in in their own browser. When the
  read fails (a locked keyring, a declined capture), the answer says why instead. A host the user
  let in once has its cookies deleted from that browser when the call ends; if they can't be, the
  browser quits and the whole profile goes, or else the call fails.

Nothing falls back, between the backends or inside one. When the extension doesn't answer, the
tool fails with `browser_unreachable` and says why; a site that turns automated browsers away
(`"browser": "user"`) fails the same way under ssoxy's own browser, saying how to switch to the
extension.

A page outside the catalog and `webtools.allow` must not load with the user's session. In ssoxy's
own browser it loads in a private context, as before. Under the extension, it used to need a
private tab, which only DevTools opens; it now loads as a plain HTTP request with a Chrome user
agent, read by the same Markdown converter. Measured on 30 public pages on Windows 11 (plain
request against Chrome headless on a fresh profile, both through `markdown::convert`):

| Outcome | Pages |
|---|---|
| Same text, within 10% | 19 |
| Plain request read more (headless was bot-checked: x.com, openai.com, linkedin.com, nytimes.com) | 4 |
| Headless read more (crates.io renders in script; theverge.com) | 2 |
| Both refused (Cloudflare bot checks: stackoverflow.com, npmjs.com, reddit.com, cloudflare.com) | 4 |
| Neither (amazon.com 404) | 1 |

All 30 took 19 s as plain requests and 256 s headless. The "Let this host load with your session?"
question still covers a host where the session would help.

One catalog site loads that way too: Google Hotels (`search_stays`), the only one of the 12 whose
results page is outside its host's `session_paths` (www.google.com's `/search`). Google answers a
plain request with its results already in the page: `ssoxy-webtools stay "Belo Horizonte"` under
the extension read 10 priced places from one plain request on 2026-12-05, with no captcha, as many
as the site reads in a browser.

This removes `crates/devtools`, the persistent profile and `login`, the sign-in window and its
local page (ADR 0021, superseded), the per-site memory of which browser worked, and `--devtools`.
`crates/cdp` keeps only the pipe to a browser ssoxy starts: no WebSocket client for a running
browser is left.

## One binary

ADR 0005 split ssoxy into one binary per method for two reasons: a build of one method could not
pull another's risky code (the `app-bound` decryptor above all), and a security product that
objected to one approach would have one small binary to object to. With three methods left and
`app-bound` gone, neither holds much. No method carries code that injects into a browser or reads
the system account's keys. What's left costs every user something: they have to pick a binary
before they know which method works on their machine, and shims, the native messaging host, the
config file and the release each have to know which binary runs which site (four binaries ×
six targets, and a packslip project per method).

ssoxy is now one binary, `ssoxy`, built from `crates/ssoxy`. The method is a flag, `--method`, and
a config key, `method` (at the top of the file or per site), that `run`, `mcp`, `serve` and
`cookies` take:

- `extension` is the default on Windows, where the cookies method can't read Chrome or Edge.
- `cookies` is the default on macOS and Linux. It reads one browser's store, so it needs
  `--browser` or the config's `browser`.
- `capture` is never a default. It takes the keyboard, so the user picks it.

The web tools are `ssoxy web …` (`web mcp`, `web read`, …), and `serve` stays. There is no `login`:
the DevTools sign-in and ssoxy-webtools' own profile went with ADR 0021. The native messaging host
is the same binary: the browser starts it with the extension's origin as its first argument, which
no subcommand takes. A release is one archive per target, listed in one packslip at the repository's
own project, `github.com/felipecrs/ssoxy`.

The method crates (`cookies`, `extension`, `capture`, `webtools`) stay libraries, so each one's
dependencies are still declared in one place and Cargo still keeps a method's code out of core. The
binary links them all.

A security product that flags any method now flags all of them. Microsoft Defender's on-demand
scan, with cloud protection on and the day's signatures, and a VM run of the capture tests under
real-time protection and behaviour monitoring both check the merged binary in CI
(e2e-windows-vm.yml). [Company machines](https://ssoxy.felipecrs.com/guides/company-machines/) has what they found.

### The seam

ADR 0005 made core's proxy generic over an `Upstream` trait so a method could serve a request
without cookies (`ssoxy-browser`, `ssoxy-ui`). With those gone, one production type implements
it: `CookieReplayUpstream`, which every method uses, fed by a `CookieSource` (`RookieSource`,
`ExtensionSource`, `CaptureSource`). Six proxy tests implement `Upstream` themselves, to stand in
for the site without a server: an upstream that signs in again, one that reads slowly, one that
refuses. The trait stays as that test seam. The paths only the dropped methods used are gone:
`run::run` and `run::run_signed_out` for an `Upstream` other than cookie replay, and the
`sends_silently` hook that kept a browser-backed upstream from showing itself on a page's request.

## Consequences

- No ssoxy binary connects to the user's running browser over DevTools, injects code into a
  browser, or reads a page off the clipboard.
- Windows users reading Chrome or Edge need the extension. Firefox and the other Chromium browsers
  still work through `ssoxy-cookies`.
- The windows-vm, macOS and Wayland e2e suites stay, for `ssoxy-capture`.
- ssoxy-webtools' own browser opens no window, and ssoxy-webtools reaches the user's browser only
  through the extension, or under `capture` through a capture at a sign-in page, which shows it on
  screen. Under `cookies` or `capture`, the search engines and stores that turn automated browsers
  away (Google, DuckDuckGo, Google Shopping, Magazine Luiza, Casas Bahia) are left out.
