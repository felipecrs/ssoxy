# ADR 0049: Open the site and let it renew its own session before asking the user to sign in

Status: accepted (2026-12-10). Comes from [#244](https://github.com/felipecrs/ssoxy/issues/244).
Amends ADR 0011: the sign-in dialog now comes after this attempt. Notifications are ADR 0008's.

## Context

When a session expires, ssoxy opened the login page and showed the sign-in dialog at once (ADR
0011). For many sites the person has nothing to do: opening the site in the browser is enough, since
the site, or the single sign-on in front of it, renews the session on its own with a redirect and a
new cookie. The owner met this daily with Grafana on macOS. The dialog then asks for a sign-in that
needs no one.

## Decision

After the session reads as expired and ssoxy has opened the login page, it reads the session again
for a time that depends on the method, and shows nothing if the session comes back. Only a session
still gone when the time is up gets the dialog, which is as ADR 0011 describes it, in the page that
is already open: one open, never a second tab. If a read failed, the dialog's first screen says
why.

- **The time is the method's `renews_within`: 35 seconds for Chromium browsers, 20 for Firefox.**
  They are the times a new session takes to reach what ssoxy reads, which ADR 0011 measured from the
  sign-in to the database: Chromium writes new cookies 24.7 to 30.8 seconds after (5 runs), and
  Firefox saves a session cookie at most every 15 seconds (`browser.sessionstore.interval`). A wait
  of a few seconds would end before any renewal could show. **What was not measured** is the
  renewal itself: from opening a live single sign-on site, with page load, redirects and a cold
  browser start, to the cookie reaching the database. A renewal that takes longer than the window
  falls through to the dialog, which is the behavior before this ADR, so a window too short costs
  nothing but the dialog. A live check (Grafana on macOS with Brave) is still to do.
- **The reads come every `polls_every`: 5 seconds for Chromium, 3 for Firefox.** A Chromium read
  is not silent (`reads_silently` is false): it can ask for the macOS login password, ask to
  unlock the Secret Service or KWallet, or on Windows start a browser process, and nobody is there
  to answer. Five seconds make at most 7 reads in the window. This is acceptable because a normal
  request that finds the session expired already makes that same read each time, and on macOS the
  Keychain item is "Always Allow" after the first approval. It is still a cost: **polling can raise
  an unattended prompt**. That is why a first read that fails ends the wait at once (a prompt or a
  refusal would come again), and why a later single failure (a database locked while the browser
  writes it) gets one more try and a second in a row ends it. Firefox's read shows nothing, so it
  polls at the proxy's own 3-second gap.
- **A request that finds the session working ends the wait**, and so does `Declined`.
  **Cookies equal to the expired ones count as not renewed**, as for Continue (`new_only`).
- **What it costs.** A site that renews itself costs the person nothing and the command a delay up
  to the browser's cookie write, 30 seconds for Chromium. A site that needs a real sign-in costs
  the wait before the dialog (35 seconds for Chromium, with the login page already open for the
  person to use), less if they sign in meanwhile: the poll finds that session too, and the dialog
  never shows.
- **Requests wait for it, in a terminal, under an MCP host and without a dialog.** Every request
  of the process that finds the session expired meanwhile waits for the same attempt (a `renewing`
  state, checked before it reads the session itself), then goes again with what the attempt read.
  A terminal waits as long as it takes. Anything else waits at most 25 seconds, under the
  roughly 30 seconds MCP hosts give a call, and then gets the answer of an expired session as it
  always was (`401`, `session_expired`, "the session for X expired; log in at ..."), with a note
  that ssoxy opened the site to renew it and a retry in a moment may work. Clients, the e2e lab's
  checks and ADR 0038's contract match that answer, so it stays the same words; the Chromium wait
  (35 seconds) is longer than the cap, so there the answer comes first and the attempt carries on,
  and the retry finds the session. At the dialog, ADR 0011's rules apply
  (a 401 at once, except in a terminal).
- **Other wrappers** see a marker file (`renewing`, holding the time the wait ends, so one left by
  a crash runs out) and answer that same `401`, not "sign in as the dialog asks", since no dialog
  is up.
- **Without a dialog (`--ask never`, no desktop session, CI)** the open and the wait are the whole
  attempt, under the same site lock and cooldown as the dialog (`login::start`), then the old 401
  and notification, with the reason a read failed if one did.
- **The cooldown starts again when the attempt ends**, as it does when a dialog closes, not when
  the page opened: a site that needs a real sign-in is opened about once a minute for one wrapper,
  not once per wait, and ten wrappers of a site open one tab.
- **`SSOXY_NO_OPEN` skips it**: opening nothing renews nothing, so nothing waits, and the dialog is
  as before.
- **The capture method skips it** (`renews_within` is zero): its read takes the keyboard and mouse,
  which ADR 0011 allows only after the person clicks Continue.
- **The `extension` method is unchanged**; it has no such dialog.

### Why opening the site first is safe

It is the page ssoxy opened already, in the same browser and the same profile, with the same
dedupe. The browser makes an ordinary page request, as if the person had clicked a bookmark. ssoxy
sends no credential and types nothing. Only the order changes: the dialog came with the open, and now
waits for the result.

### The notice

A browser opening unasked would surprise a person who sees no dialog, so ssoxy says why, through
ADR 0008's `notify::tell` (so `--notify never` and `CI` silence it, and stderr has the line): "ssoxy
is renewing your session: ssoxy opened app.example.org in Chrome to renew the session. It asks you to
sign in only if that does not work." The host it opened, which is the login address's when
`--login-url` names another site, and no path or query, which can hold tokens (ADR 0044).

## Consequences

- A failed attempt shows the dialog up to 35 seconds later than before, for a site that needs a
  real sign-in. The login page is open meanwhile.
- A prompt can appear unattended, up to 7 times in a window, where a Chromium read asks for one and
  the first read did not.
- `SignIn::renews_within` and `polls_every` are the knobs. A method that can read without the person
  sets them; the defaults are zero, which is the behavior before this ADR.
