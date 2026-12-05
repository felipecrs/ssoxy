# ADR 0025: Keep three methods

Status: accepted (2026-12-05). Supersedes ADR 0003 (`ssoxy-devtools`), ADR 0004 (`ssoxy-browser`)
and ADR 0006 (`ssoxy-ui`).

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

What is left of `crates/devtools` is ssoxy-webtools' own profile (`login`, `dedicated_dir` and the
policy check). It goes when webtools drops its persistent profile and its DevTools connection to
the user's running browser.

## Consequences

- No method binary connects to the user's running browser over DevTools, injects code into a
  browser, or reads a page off the clipboard. ssoxy-webtools' `--devtools running` still does,
  until webtools drops it.
- Windows users reading Chrome or Edge need the extension. Firefox and the other Chromium browsers
  still work through `ssoxy-cookies`.
- The windows-vm, macOS and Wayland e2e suites stay, for `ssoxy-capture`.
