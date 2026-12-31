---
title: Dialogs and notifications
description: When ssoxy asks you in a native dialog, when it shows the overlay card, and how to turn each off.
sidebar:
  order: 4
---

## Dialogs

ssoxy asks in a native dialog before it does something on your screen, and guides you when you must
sign in:

- Before the capture method takes the keyboard and mouse, it asks whether it may, naming the site
  and the browser. "Not now" is the default button, and no answer within a minute counts as Not
  now. Then nothing touches the screen, and the request fails with a message that says so (`503`).
  For a minute after that, requests that need the screen fail the same way without asking again;
  then the next one asks, and a restarted ssoxy asks at once. Only one ssoxy process drives the
  screen at a time: the others wait for it. The capture method asks at the first request that needs
  your session, not when it starts. Under [`mcp`](/guides/remote-mcp/) that request is the host's
  `initialize`, so the question still comes while the host waits for the server to start.
- If you type, click, scroll or move the mouse while it drives the browser, it stops before its
  next burst of keys and asks whether to try again. Try again counts as your OK; Cancel, the
  default, works as Not now. This works on Windows and macOS; on Linux the read stops only if the
  browser loses the focus.
- When your session expired, ssoxy first opens the site in your browser and waits, reading the
  session again, because many sites (Grafana, anything behind single sign-on) renew the session
  when they are opened. If it comes back, you see only the [card](#notifications) say so and the
  command carries on, and nothing asks you to sign in. The wait is 35 seconds for Chrome, Brave and
  other Chromium browsers (a read every 5 seconds, since each can ask for your keychain password or
  unlock prompt, with nobody there to answer) and 20 for Firefox (every 3). Those are the times a
  new session takes to reach the cookie database after a sign-in (about 30 seconds for Chromium,
  measured), not measured from opening a live single sign-on site: a renewal slower than the wait
  falls through to the dialog, which is safe. If you sign in during the wait, ssoxy finds that too.
  A first read that fails ends the wait at once, and the dialog says why. Requests of the same
  process wait for it; under an MCP host a request waits 25 seconds at most and then gets the usual
  expired-session `401`, with a note to retry in a moment, while the wait goes on. Other ssoxy
  processes answer `401` the same way. With `--ask never` the open and the wait are the whole attempt, then the `401` and
  notice as before. With `SSOXY_NO_OPEN` set, or for the capture method, which takes the
  screen only after you click Continue, there is no such wait.
- When you must sign in, at start or when your session expired and the site did not renew it, it
  opens the login page (the one page it opened, if it did already) and guides you to
  sign in there. With the `extension` and `cookies` methods, which read your session without you,
  a [card](#notifications) waits and reads it again every few seconds, so you click nothing: it
  turns green once the session shows up. With the capture method it is a dialog: sign in, with
  your method's extra step, then click Continue, which reads your session at once and lets the
  capture take the screen, which the dialog says. Where the card can't show, the dialog asks for
  all methods.
  One dialog per site, however many ssoxy processes need it. In a terminal, the requests of the
  process that shows the dialog wait for it and go on once Continue finds your session, so the
  command carries on. Under an MCP host, or in another ssoxy process, a request gets a `401` at once
  that says to sign in as the dialog asks. For an [`mcp`](/guides/remote-mcp/) server whose host
  shows ssoxy's sign-in page, the host guides the sign-in for a tool call instead.

- When a site the extension isn't allowed on is needed, ssoxy asks the extension to open its popup in
  your browser, with the site and an **Allow** button, once every five minutes at most. The browser
  opens it only in its active window, so when a call of `ssoxy web` or `ssoxy mcp`, or `ssoxy run`
  or `ssoxy request`, waits for you the extension brings the browser forward first (not for the
  [`ssoxy mcp <url>` bridge](/guides/remote-mcp/)); otherwise, when it isn't in front, the
  extension's icon shows a badge with the number of sites that wait. Your click is the one that
  allows the site, and the browser asks once more
  ([the extension](/getting-started/extension/#the-popup-opens-by-itself)). `--ask never` turns it
  off; `--notify never` does not.

Turn them off with `--ask never` or `SSOXY_ASK=never` (`off`, `false` and `0` work too), for example
to run the capture method unattended. They are off when `CI` is set, unless you pass
`--ask always`, and where no dialog can show: no desktop session, or Linux without `zenity` or
`kdialog`. ssoxy then shows a notice card, and for the capture method a 5-second heads-up before it takes
the keyboard.

Windows shows a task dialog, macOS an alert through `osascript`, and Linux `zenity` or `kdialog`.
They work with no terminal, as under an MCP host that runs in the background. See
[ADR 0011](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0011-dialogs.md).

## Notifications

An MCP host usually hides ssoxy's stderr, so ssoxy also puts a small card in a corner of your screen
when you need to know something: the bottom right on Windows and Linux, the top right on macOS. It
sits above the other windows, never takes the keyboard from what you are typing in, and has the
look of the extension's popup, light or dark as your desktop is. It stays still when your desktop
asks for less motion. Every message is also a line on stderr.

How it follows your desktop:

| | Dark or light | Less motion |
|---|---|---|
| Windows | The apps theme | Animation effects off |
| macOS | The appearance | Reduce motion |
| Linux | The `color-scheme` of the settings portal (GNOME, KDE and others), then GNOME's setting, then light | GNOME's animations switch |
| Any | | `SSOXY_REDUCE_MOTION=1` |

On Linux the card needs an X server to draw on (XWayland on GNOME and KDE), it sits in the primary
monitor's work area, and on a desktop with no compositor it is opaque with square corners. The Inter
font it uses is under the SIL Open Font License, whose text is in the release archive
(`Inter-LICENSE.txt`) next to the binary.

While ssoxy waits for you, the card says where the wait stands:

| Card | When |
|------|------|
| Renewing your session | ssoxy opened the site in your browser to let it renew your session (the host it opened, never the path or query). It asks you to sign in only if that fails. |
| Waiting for you to sign in | The login page is open and ssoxy reads your session every few seconds, so there is nothing to click when you are done. The buttons open the sign-in page again or stop waiting. |
| No sign-in cookie yet | The wait has gone on 30 seconds and ssoxy found no cookie that looks like a login. It says what it looked at (the site's cookies in your browser); keep signing in there. |
| Signed in | The session showed up. The card turns green and leaves after two seconds. |
| Stopped waiting | Ten minutes passed. Run the command again to retry. When you stop the wait yourself (the × or the stop button) the card just closes. |
| Allow this site in the ssoxy extension | A site is waiting for your yes in the extension's popup. The card names the browser the extension runs in and has one button, which brings that browser forward (your default browser when ssoxy doesn't know which one); it goes away when you have answered, and ssoxy carries on by itself. |
| Let ssoxy use your session on this site? | A page in ssoxy's own browser needs your session and the host isn't in [`allow`](/reference/configuration/#allowed-sites). **Allow** adds it, as `ssoxy allow add` does, and ssoxy loads the page again; it ignores a click in the first second after the card appears or moves. Running that command yourself ends the wait too. The × leaves your list as it is and the card doesn't come back until ssoxy restarts. A tool call that has to answer first takes the card with it, and the next one shows it again. |

A card for a wait waits only as long as ssoxy does: it goes away when the command ends. The cards
that say how something ended, and the notices below, stay a few seconds so you can read them, even
after the command exited. The × on a card, or Esc once you have clicked it, stops waiting.

One process shows up to eight waits at a time. A ninth is not shown: ssoxy says so on stderr and
the wait goes on without a card.

One card button approves something: **Allow**, for the host its card names in full. No key presses
it, it is never the default, and no tool argument or command-line flag answers it. An agent that
controls your screen could click it, as it could in the dialog that `request_access` shows
([ADR 0095](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0095-allow-from-the-card.md)).
The other buttons open the sign-in page, the browser or the page, or stop waiting. The text on a
button can't be changed by what a site or a tool says. Other questions that need your yes, such as
taking the screen, are the [dialogs](#dialogs) above, and the extension's permission for a site is
granted only in the extension.

Plain notices, with a title and a line, show on the same card when you must act or should know:

- when you must act: it stopped (with the fix, such as logging in or quitting the browser), it found
  no session at start or your session expired and it opened the login page, re-reading your session
  failed for another reason (with the fix, once a minute across all ssoxy processes);
- before the capture method takes the keyboard, 5 seconds ahead so you can let go, when no
  [dialog](#dialogs) asked you, and after, with what it got (the site, and the cookie names for the
  capture method, never values).

The other methods stay quiet while they work.

Turn the card off with `--notify never` or `SSOXY_NOTIFY=never` (`off`, `false` and `0` work too).
`--no-open` and `SSOXY_NO_OPEN` keep every window off your desktop, so they also keep every card
away, the 5-second heads-up before the capture method takes the keyboard included: stderr has the
line, and a dialog (if `--ask` allows one) is the only way ssoxy asks you anything.
It is off when `CI` is set, unless you pass `--notify always`, and when there is no desktop to draw
on (a Windows service, Linux without `DISPLAY`, a macOS session without a login): ssoxy then does
what it did before the card, and stderr has the line. A Linux desktop that runs only Wayland, with no
XWayland, can't show it yet.

One overlay process serves every ssoxy process of your user, and quits ten seconds after its last
card. It listens on a pipe (Windows) or a socket (elsewhere) that only you can open, and is started
by ssoxy itself, as `ssoxy overlay`. See
[ADR 0057](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0057-overlay.md).
