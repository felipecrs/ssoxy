# ADR 0048: Open the site and let it renew its own session before asking the user to sign in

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
every 3 seconds (the proxy's own least gap between reads) for a time that depends on the method, and
shows nothing if the session comes back. Only a session still gone when the time is up gets the
dialog, which is as ADR 0011 describes it, in the page that is already open: one open, never a
second tab.

- **The time is the method's `renews_within`, 35 seconds for Chromium browsers and 20 for Firefox.**
  It is the time a new session takes to reach what ssoxy reads, which ADR 0011 measured: Chromium
  writes new cookies to its database 24.7 to 30.8 seconds after the sign-in (5 runs), and Firefox
  saves a session cookie at most every 15 seconds (`browser.sessionstore.interval`). A wait of "a few
  seconds" would end before any renewal could show, and every attempt would fail. The numbers
  are the same ones Continue already waits for after a sign-in, so they are not a new guess. Not
  measured again for this change: opening a browser is the owner's to do. A live check of Grafana on
  macOS with Brave is the open item.
- **A read that fails for another reason ends the wait at once** (a locked keychain, Chrome on
  Windows holding its cookie file until it is quit). Waiting would not fix it, and the dialog says
  what to do. A request that finds the session working ends it too.
- **Cookies equal to the expired ones count as not renewed**, as for Continue (`new_only`). A site
  that renews without changing a cookie still gets the dialog.
- **What it costs.** A site that renews itself costs the person nothing and the command a delay of
  up to the 3-second poll plus the browser's cookie write, 30 seconds at most for Chromium. A site
  that needs a real sign-in costs the wait before the dialog (35 seconds for Chromium, with the login
  page already open for the person to use), less if they sign in meanwhile: the poll finds that
  session too, and the dialog never shows.
- **Requests wait for it, in a terminal, under an MCP host and without a dialog.** Unlike a
  sign-in, the wait is bounded, so the call that found the session expired is held and then answered
  with the renewed session, not with a 401. This stops at the dialog, where ADR 0011's rules apply
  (a 401 at once, except in a terminal).
- **Without a dialog (`--ask never`, no desktop session, CI)** the open and the wait are the whole
  attempt, then the old 401 and notification.
- **`SSOXY_NO_OPEN` skips it**: opening nothing renews nothing, so nothing waits, and the dialog is
  as before.
- **The capture method skips it** (`renews_within` is zero): its read takes the keyboard and mouse,
  which ADR 0011 allows only after the person clicks Continue.
- **The `extension` method is unchanged**; it has no such dialog.
- **One attempt per site and minute across wrappers.** The attempt is what holds the sign-in lock
  and the login cooldown (`login::start`, `login::open_once`), and the cooldown starts again when it
  ends, so ten wrappers of one site open one tab, and a site that renews but loses the session again
  within the minute is not opened in a loop.

### Why opening the site first is safe

It is the page ssoxy opened already, in the same browser and the same profile, with the same
dedupe. The browser makes an ordinary page request, as if the person had clicked a bookmark. ssoxy
sends no credential and types nothing. Only the order changes: the dialog came with the open, and now
waits for the result.

### The notice

A browser opening unasked would surprise a person who sees no dialog, so ssoxy says why, through
ADR 0008's `notify::tell` (so `--notify never` and `CI` silence it, and stderr has the line): "ssoxy
is renewing your session: ssoxy opened app.example.org in Chrome to renew the session. It asks you to
sign in only if that does not work." The host only: no path or query, which can hold tokens (ADR
0044).

## Consequences

- A failed attempt shows the dialog up to 35 seconds later than before, for a site that needs a
  real sign-in. The login page is open meanwhile.
- `SignIn::renews_within` is the one knob. A method that can read without the person sets it; the
  default is zero, which is the behavior before this ADR.
