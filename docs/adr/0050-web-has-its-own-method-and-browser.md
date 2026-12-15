# ADR 0050: `ssoxy web` has its own method and browser

Status: accepted (2026-12-10). Amends [ADR 0015](0015-config-file.md) (the top-level keys) and
[ADR 0025](0025-consolidate-the-methods.md) (one method loads every page). Amended by
[ADR 0068](0068-the-browser-that-loads-the-pages-is-not-the-one-the-session-is-in.md) (2026-12-15):
`web` also has `render`, the browser that loads the pages under `cookies` and `capture`, while
`method` and `browser` say where the session is. Comes from
[#247](https://github.com/felipecrs/ssoxy/issues/247).

## Context

The top-level `method` and `browser` of the config file were the defaults of every site and also
the method and browser of `ssoxy web`. The owner wanted the extension in Brave for `ssoxy web` and
the `cookies` method with Chrome for every site run through `run`, `mcp` and shims. The only way
was to set the top-level values for `web` and add `"method": "cookies", "browser": "chrome"` to each
of 15 sites, which breaks the next time a site is added without the two lines.

## Decision

**The config file has a `web` object with its own `method` and `browser`** that `ssoxy web` reads.
A key it leaves out falls back to the top-level one, then to the default, so a file without `web`
behaves as before. `--method` joins `--browser` on every `web` command that loads pages, and a flag
wins over the file. The sites never read `web`.

Precedence for `ssoxy web`: flag, then `web`, then the top-level key, then the default. No
environment variable exists for `method` or `browser`, so none sits in that order.

`ssoxy setup` counts `ssoxy web` as a user of the extension, in the browser `web` names, so a
config whose sites are all on `cookies` no longer hears that the extension isn't needed while
`web` uses it. The hook reads `web.method` for the same reason.

## Alternatives

- **`--method` only.** Every MCP host entry that starts `ssoxy web mcp`
  would repeat it, and the hook and `setup` read the config without any flag. The file
  is where this setting has to live; the flag is the override.
- **A `web` default under each site.** That is the 15-sites problem again.
- **A bare `web-method` and `web-browser` at the top.** Two keys that always travel together, in
  the namespace of the sites' defaults. An object groups them and has room for what `web` may need
  next.

## Consequences

- A config with every site on `cookies` and no `method` at the top now has `web` on the extension
  (the default), so `setup` asks for the host. Setting `"web": {"method": "cookies"}`, or the
  top-level `method`, says that `ssoxy web` isn't used with the extension.
- `ssoxy web` with `--browser firefox` is still refused: its `--browser` takes the browsers the
  methods can drive.
