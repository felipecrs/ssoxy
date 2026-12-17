# ADR 0068: The browser that loads the pages need not be the one the session is in

Status: accepted (2026-12-15, the owner's decision). Amends [ADR 0050](0050-web-has-its-own-method-and-browser.md)
(`web`'s `method` and `browser`) and the sentence of [ADR 0025](0025-consolidate-the-methods.md)
that has one browser load every page "the method names". Narrows [ADR 0030](0030-extension-loads-every-page.md)
and [ADR 0066](0066-anonymous-first-under-the-extension.md), which say that under `extension` the
user's browser loads every page (and the quiet client a page of a site not allowed): with `render`
set, ssoxy's own browser does.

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
browser ssoxy starts to load the pages.** Any method can be a session's source, and any browser
ssoxy can drive can load the pages: the two are chosen apart.

| The session is read by | and the pages load in |
|---|---|
| `extension`, from the browser that runs the extension (`browser` picks it when it runs in several) | that same browser, in background tabs; or, with `render`, ssoxy's own headless browser, which the session is copied into |
| `cookies`, from the cookie store of `browser` | ssoxy's own headless browser: `render`, else `browser`, else the first installed |
| `capture`, from `browser`'s DevTools | the same |

- `render` takes the Chromium-based names `--browser` takes, without Firefox: ssoxy starts the
  browser itself, over a pipe, as it always has ([ADR 0003](0003-devtools-cookie-sources.md)).
  Not set, the browser is what it was before: `browser` when it is Chromium-based, else the first
  of Chrome, Edge, Brave, Chromium and Vivaldi that is installed. A file or a command without the
  key behaves as before. `render` alone, with no `browser` named, reads the session from the first
  installed browser, as `browser` unset always did, and loads the pages in `render`.
- The policy check and the browser's start use `render`; the cookie reader and the capture use
  `browser`. `via.browser` in an answer says the browser that loaded the pages, as it did.
- **Under `extension`, `render` is the one switch between the user's browser and ssoxy's.** Not
  set, nothing changes (ADR 0030). Set, `ssoxy web` reads the session through the extension, which
  `run` and `mcp` already do with `ExtensionSource` and which needs no new extension, and loads
  the pages in the browser `render` names, with the session copied in as under `cookies`. Both
  gates apply: the extension answers only for a site the user allowed in its popup, and ssoxy
  copies the session only for a host in `allow` (ADR 0040), and only when a page meets a sign-in
  wall, as under `cookies`. A host outside `allow`, or that the user hasn't allowed in the
  extension, loads in ssoxy's browser with no session. When a host in `allow` shows a sign-in page
  and the extension refuses to read it, the answer carries the extension's words, which name the
  click, and the call fails: ssoxy doesn't wait for the click as it does when the user's own
  browser loads the pages (ADR 0049), since that wait belongs to a tab it holds. A site that loads
  only in the user's own browser (`"browser": "user"`) fails with `extension_required`, as under
  `cookies`, and its advice says to leave `render` out.
- **`via.method` stays the config's `method`** (`extension`), as the contract says (ADR 0038): it
  says where the session came from, and `via.browser` says which browser loaded the pages. It no
  longer says who started that browser, so a field of `via` does: `via.started_by`, `user` for
  their own running browser and `ssoxy` for one ssoxy started (`cookies`, `capture`, and
  `extension` with `render`). `ssoxy web catalog check` reads it, so its report says "started by
  ssoxy" for such a page and its fix for a host outside `allow` is `ssoxy allow add`, not the
  extension's click (a field added to the output contract; none is removed or renamed).
- **The extension's words reach the answer where the session is read for ssoxy's own browser.** A
  read that finds no cookie for the host says "sign in", and now adds the source's first line, so
  the extension's sentence about a session cookie kept on a parent domain (`*.example.com`)
  reaches the user, with an address in it cut to where it points. The reads of an action's origins
  say why one failed, in a note. A page fetch that the extension refuses keeps its words, and the
  notification that a page needs the user says them too, or nothing when there is nothing left
  for the user to do.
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
- **Refuse `render` under `extension`**, which the first step of this ADR did. The case the owner
  asked to keep open is a session read by one method and loaded by another browser through
  another method, and the extension is the source that reads Chrome on Windows, where `cookies`
  can't. The extension's side needed nothing new.
- **Inject the session into a browser *through the extension*, so that a session read by
  `cookies` or `capture` loads in a running browser that has the extension.** Not built. It needs
  a new message in the extension (`chrome.cookies.set`, a permission it declares and uses only to
  read), and every change to the extension waits for a store review, while a new binary must work
  with the one users have (ADR 0029). It would also write a foreign session into that browser's
  own profile, where it mixes with the user's logins: only a browser the user keeps for it, with
  its own profile, is safe. Both are for a decision of their own, when someone needs it. The key
  leaves room: the browser it loads in would be another value of `render`, with the way it is
  reached said by a second key.
- **A `render` per site.** Sites don't load pages: `ssoxy web` does, and `web` already carries the
  keys that are about it.

## Consequences

- The case above works with `{"method": "cookies", "browser": "chrome", "web": {"render":
  "brave"}}`, or `--method cookies --browser chrome --render brave`, on macOS and Linux.
- On Windows the `cookies` method can't read Chrome or Edge 127 and later (App-Bound Encryption),
  so a session there is read from a browser it can (Firefox, or a closed Brave or Vivaldi), or
  through the extension: `{"web": {"method": "extension", "browser": "chrome", "render":
  "brave"}}` reads Chrome's session on any OS and loads the pages in Brave.
- Under `extension` with `render`, `allow` is read, which it isn't without: the list that guards
  the copy into ssoxy's browser guards this one too.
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
- The extension as the session's source for ssoxy's own browser, against a running browser with
  the extension. What ran was `ssoxy web` with the extension's endpoint pointing nowhere, to see
  that the pair is wired and that the error is the extension's.
