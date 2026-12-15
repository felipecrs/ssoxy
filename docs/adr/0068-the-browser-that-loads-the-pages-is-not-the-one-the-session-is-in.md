# ADR 0068: The browser that loads the pages need not be the one the session is in

Status: accepted (2026-12-15, the owner's decision). Amends [ADR 0050](0050-web-has-its-own-method-and-browser.md)
(`web`'s `method` and `browser`) and the sentence of [ADR 0025](0025-consolidate-the-methods.md)
that has one browser load every page "the method names".

## Context

`ssoxy web` has two jobs for a browser: the session is somewhere (a cookie store, a running
browser's DevTools, an extension), and some browser loads the page. Under `extension` they are the
same browser, and the session never leaves it ([ADR 0030](0030-extension-loads-every-page.md)).
Under `cookies` and `capture` they are two jobs, and until now one setting did both: `web()` in
`crates/webtools/src/cli.rs` took one `kind` from `--browser` (or `web.browser`, or `browser`, or
the first installed) and gave it to the cookie reader, to the capture, and to `Browser::new`, which
starts ssoxy's own headless browser. `--browser chrome` read Chrome's cookies and started a
headless Chrome to load the pages.

That is wrong where an organization manages one browser and not another. The owner's case: Chrome
has `RemoteDebuggingAllowed` set to `false`, so ssoxy's check before it starts a browser
(`cdp::check_policies`, [the company machines page](/guides/company-machines/#devtools)) stops
every `ssoxy web` call with the policy's name, and Brave, which IT doesn't manage, would load the
pages fine. A user could not say "read my session from Chrome, load the pages in Brave"; the policy
error told them to ask IT. The words made it worse: the docs, `--help` and the schema called
`method` and `browser` "how ssoxy reads your session" and also "which browser loads the pages",
about the same two keys, depending on the paragraph.

## Decision

**`method` and `browser` say where the session is. A new `web.render` (and `--render`) says which
browser ssoxy starts to load the pages.**

| | `extension` | `cookies` | `capture` |
|---|---|---|---|
| The session is | in the browser that runs the extension (`browser` picks it when it runs in more than one) | in the cookie store of `browser` | in `browser`, copied from its DevTools |
| Pages load in | that same browser, in background tabs | ssoxy's own headless browser: `render`, else `browser`, else the first installed | the same |

- `render` takes the Chromium-based names `--browser` takes, without Firefox: ssoxy starts the
  browser itself, over a pipe, as it always has ([ADR 0003](0003-devtools-cookie-sources.md)).
  Not set, the browser is what it was before: `browser` when it is Chromium-based, else the first
  of Chrome, Edge, Brave, Chromium and Vivaldi that is installed. A file or a command without the
  key behaves as before. `render` alone, with no `browser` named, reads the session from the first
  installed browser, as `browser` unset always did, and loads the pages in `render`.
- The policy check and the browser's start use `render`; the cookie reader and the capture use
  `browser`. `via.browser` in an answer says the browser that loaded the pages, as it did.
- **`extension` refuses `render`**, with a usage error, in `ssoxy web` and in the dashboard's
  check of the file. Under the extension your browser loads the page with the session it holds, so
  there is nothing for `render` to choose, and copying that session into a second browser would be
  a different decision: the extension's allow click would have to guard the copy as it guards
  `run`, and a page that must stay in the user's browser (`"browser": "user"`) would need its own
  rule. It can be added later, on top of this key.
- The policy error says what can be done: another browser that the organization doesn't manage can
  load the pages, with `--render` or `web.render`.

The key is called `render` because the owner called it that. A catalog entry also has a `render`
key (`"render": true`: load this site's pages with their scripts running). They are in different
files and mean different things; the docs of each say so. The embedded engine of
[ADR 0067](0067-obscura-as-the-anonymous-renderer.md), if it ships, is a third thing people call a
renderer: it isn't a browser, so it would be another value of this key, not another key.

## Alternatives

- **Make `browser` mean only the loading browser, and add a key for the session's.** Every
  existing file and every `--browser` in a recipe would change meaning. `browser` has always been
  where the session is for `run`, `mcp`, `request` and the sites, so the new key belongs on the
  other side.
- **Fall back to another installed browser when a policy stops the first.** ADR 0025 says ssoxy
  never switches, and a fallback would copy the user's session into a browser they didn't name.
- **Allow `render` under `extension` in the same change.** It needs the extension's read of a
  host's cookies (it exists, for `run` and `mcp`) to feed ssoxy's own browser, the allow click and
  the `"browser": "user"` rule above, and tests for each. The case that needed this change, a
  managed Chrome, has the extension as a way to get everything it needs, and it loads the pages in
  Chrome without DevTools.
- **A `render` per site.** Sites don't load pages: `ssoxy web` does, and `web` already carries the
  keys that are about it.

## Consequences

- The case above works with `{"method": "cookies", "browser": "chrome", "web": {"render":
  "brave"}}`, or `--method cookies --browser chrome --render brave`, on macOS and Linux.
- On Windows the `cookies` method can't read Chrome or Edge 127 and later (App-Bound Encryption),
  so a session there is read from a browser it can (Firefox, or a closed Brave or Vivaldi), or
  through the extension. A Chrome that a policy blocks is the extension's case on Windows, which
  loads the pages in Chrome with no DevTools, so `render` has little to add there until it works
  under `extension` too.
- `SSOXY_BROWSER_PATH` names the executable whichever browser `render` or `browser` says, as it did
  for `browser`; the policy error and `via.browser` still say the name.
- `capture` drives `browser`'s DevTools to copy the session, so a policy that blocks DevTools in
  that browser still stops it; `render` only moves the browser that loads the pages.
- Nothing is migrated: the key is new, and no old key changes.

## Not verified

- A managed Chrome with `RemoteDebuggingAllowed` set to `false`, which is a machine the owner has
  and this was not run on.
- That a session read from one browser's store loads signed-in pages in another one: the copy is
  the `Storage.setCookies` call that `cookies` and `capture` already make into their own browser,
  and it carries no browser-specific value, but no site was loaded signed in for this ADR.
