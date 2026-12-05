# ADR 0027: The extension is the default method on every OS

Status: accepted (2026-12-05). Supersedes ADR 0025's per-OS default (`extension` on Windows,
`cookies` on macOS and Linux). Amended by ADR 0028, which gives the extension method `--browser`.

## Context

ADR 0025 kept three methods in one binary and picked the default by OS: `extension` on Windows,
where the cookies method can't read Chrome or Edge, and `cookies` elsewhere, where it needs nothing
installed. So the first run, the docs and the error messages differed by OS: a Linux user passed
`--browser`, a Windows user didn't, and every recipe said so.

The cookies method also reads the browser's cookie store from outside the browser, decrypting it
with the OS keyring. It works, but it is the kind of access endpoint security products and IT
departments look at twice. The extension asks the browser, through an extension the user adds from
the Chrome Web Store, and the user allows each site in its popup.

## Decision

`extension` is the default `--method`, and the default `method` in the config file, on every OS.
`cookies` and `capture` stay as they are, picked with `--method` or `method`. Nothing falls back
from one to another (ADR 0002).

When the extension's native messaging host isn't registered, ssoxy says how to install it
(`ssoxy install --browser …`, and the extension's Chrome Web Store page) and that
`--method cookies --browser <name>` reads the cookie store instead.

ssoxy is pre-1.0, so no migration is owed: a config or MCP entry that relied on `cookies` being the
default on macOS or Linux now needs `"method": "cookies"` or `--method cookies`, and a `--browser`
with no method is refused with `--browser is for --method cookies or capture, not extension`.

## Consequences

- One first run, one set of docs: install the extension, allow the site, run. Examples drop
  `--browser`.
- On macOS and Linux, the first run needs `ssoxy install --browser …` and the extension, where it
  used to need nothing. Firefox users there pass `--method cookies --browser firefox`, since the
  extension runs only in Chromium-based browsers.
- `ssoxy web` loads pages in the user's running browser by default on every OS (ADR 0025's
  webtools backends), and in its own headless browser only with `method` set to `cookies` or
  `capture`.
