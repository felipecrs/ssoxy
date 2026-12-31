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

- ssoxy can't reach the extension's host (`extension_not_connected`: the browser is closed, the
  extension is off, several browsers are connected and none was named);
- the extension or its host gives a read no answer (`no_answer`): the browser closed during it, or it
  hangs. `background.js` ends a read in 35 s and the host waits 45 s, so silence past that is not a
  slow page.

Not covered: a tab that stalled or froze (`read_failed`, `timed_out`). The extension answered, the
browser works, and a retry after `retry_after_s` reads the user's own page. Reading it signed out
instead could give other prices for a site they allowed.

The answer says how it loaded: a warning names the reason, `via.started_by` is `ssoxy`, and the page
is not kept in the cache. `started_by` is now `ssoxy` for every page read with no session, the quiet
client's too: it said `user` for those, though the user's browser loaded nothing.

## Consequences

- Sites whose entry says `"sign_in": true` or `"browser": "user"`, actions, probes, and
  `web.quiet: false` or a machine proxy keep today's error.
- An allowed site can be read without the session while the browser is closed. The warning on the
  answer is what tells the agent.
- A hung extension still costs the host's 45 s on each load before the fallback.
