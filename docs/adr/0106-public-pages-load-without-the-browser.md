# ADR 0106: With the browser closed, public pages still load

Status: accepted (2026-12-31). Comes from [#472](https://github.com/felipecrs/ssoxy/issues/472).
Extends [ADR 0066](0066-anonymous-first-under-the-extension.md) and
[ADR 0094](0094-pages-that-need-no-session-never-ask.md) from a site the extension refuses to a
browser that can't be asked.

## Context

Under `extension`, `fetch` and the searches failed with `extension_not_connected` as soon as the
user closed their browser, for a public page too, while `screenshot` of the same address worked. The
price research of a whole session stopped there. The report also saw several `timed_out` failures
("the browser extension did not answer in time") just before the browser was gone.

## Decision

When the extension can't be asked, a page that may load with no session (ADR 0066, 0094) is read
that way: the quiet client, or ssoxy's own guarded browser for a page that needs its scripts. It is
the answer only when nothing questions it. Everything else fails as before, with the same code, plus
why the page couldn't be read without the session. "Can't be asked" is:

- ssoxy can't reach the extension's host because the browser isn't running: it is closed, the
  extension is off, or the chosen browser is closed while another is connected. `ssoxy_extension`
  already marks these apart (the failures that don't stop a command from starting);
- the extension or its host gives a read no answer (`no_answer`): the browser closed during it, or it
  hangs. `background.js` ends a read in 35 s and the host waits 45 s, so silence past that is not a
  slow page.

Not covered: a failure where setup or a choice has to come first (`ssoxy setup` never ran, every
host registration broken, a policy that blocks the extension in every browser it is set up in,
several browsers connected and none chosen). Its error says the fix, and a read with no session
would hide it for good. Where a closed browser may be the cause all the same (one registration of
two is broken, the extension may still be off, a policy blocks it in some browsers), the page is
read, and the warning carries everything ssoxy found.

Not covered either: a tab that stalled or froze (`read_failed`, `timed_out`). The extension
answered, the browser works, and a retry after `retry_after_s` reads the user's own page. Reading it
signed out instead could give other prices for a site they allowed.

A `404` or `410` on that read fails as without the browser, with the status in the message and in
`status`: a private page, such as a private repository, answers a stranger so. A lookup that tries
several addresses, as the cashback one does, goes on to the next.

The answer says how it loaded: a warning names the reason, `via.started_by` is `ssoxy`, and the page
is not kept in the cache. `started_by` is now `ssoxy` for every page ssoxy loaded itself, the quiet
client's and a PDF's too. It said `user` for those, though the user's browser loaded nothing, so
this is a fix to the field's documented meaning, whose browser loaded the pages
([ADR 0038](0038-one-output-contract.md)).

**`download`** (amended 2026-12-31) goes the same way for a host in `allow`, the only one it reads a
session for: when the extension couldn't be asked, its one request carries no cookie and reaches
public addresses only, as for any host outside `allow` ([ADR 0099](0099-download.md)). The file is
saved with a warning, and anything else fails as `extension_not_connected` with why the request
without the session gave no file.

**The `fetch` hook** ([ADR 0046](0046-agent-plugins.md)) passed every call while the browser was
closed. It now stops a fetch whose pages are all catalog pages that load without it (not
`"browser": "user"`, not `"sign_in": true`), and says they load without the session. A host that is
only in `allow` is left to the agent's own tool, which reads it as well as ssoxy would with no
session, and so is every search. `status` and the MCP server instructions say what still loads.

## Consequences

- Sites whose entry says `"sign_in": true` or `"browser": "user"`, actions, probes, and
  `web.quiet: false` or a machine proxy keep today's error. `download` is the exception to the last
  two: it makes its own request with no proxy whatever either says, with the browser open too
  ([ADR 0099](0099-download.md)), so its fallback takes away only the cookie. It reads no
  `"sign_in"`, and requests nothing from a `"browser": "user"` site either way.
- An allowed site can be read without the session while the browser is closed. The warning on the
  answer is what tells the agent.
- A public page that is gone fails as `extension_not_connected` while the browser is closed, not as
  `http_status`.
- A hung extension still costs the host's 45 s on each load before the fallback.
