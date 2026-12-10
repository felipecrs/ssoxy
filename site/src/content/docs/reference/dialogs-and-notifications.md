---
title: Dialogs and notifications
description: When ssoxy asks you in a native dialog, when it shows a desktop notification, and how to turn each off.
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
  when they are opened. If it comes back, you see only the [notification](#notifications) and the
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
  notification as before. With `SSOXY_NO_OPEN` set, or for the capture method, which takes the
  screen only after you click Continue, there is no such wait.
- When you must sign in, at start or when your session expired and the site did not renew it, it
  opens the login page (the one page it opened, if it did already) and asks you
  to sign in there, with your method's extra step, then click Continue. Continue reads your session
  at once; for the capture method it also lets the capture take the screen, which the dialog says.
  One dialog per site, however many ssoxy processes need it. In a terminal, the requests of the
  process that shows the dialog wait for it and go on once Continue finds your session, so the
  command carries on. Under an MCP host, or in another ssoxy process, a request gets a `401` at once
  that says to sign in as the dialog asks. For an [`mcp`](/guides/remote-mcp/) server whose host
  shows ssoxy's sign-in page, the host guides the sign-in for a tool call instead.

Turn them off with `--ask never` or `SSOXY_ASK=never` (`off`, `false` and `0` work too), for example
to run the capture method unattended. They are off when `CI` is set, unless you pass
`--ask always`, and where no dialog can show: no desktop session, or Linux without `zenity` or
`kdialog`. ssoxy then sends a notification, and for the capture method a 5-second heads-up before it takes
the keyboard.

Windows shows a task dialog, macOS an alert through `osascript`, and Linux `zenity` or `kdialog`.
They work with no terminal, as under an MCP host that runs in the background. See
[ADR 0011](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0011-dialogs.md).

## Notifications

An MCP host usually hides ssoxy's stderr, so ssoxy also shows a desktop notification when you need
to know something:

- when ssoxy opens the site in your browser to let it renew your session, saying which site and
  that it asks you to sign in only if that fails (the host it opened, never the path or query);
- when you must act: it stopped (with the fix, such as logging in or quitting the browser), it found
  no session at start or your session expired and it opened the login page, re-reading your session
  failed for another reason (with the fix, once a minute across all ssoxy processes);
- before the capture method takes the keyboard, 5 seconds ahead so you can let go, when no
  [dialog](#dialogs) asked you, and after, with what it got (the site, and the cookie names for the
  capture method, never values).

The other methods stay quiet while they work. Every message is also a line on stderr.

Turn notifications off with `--notify never` or `SSOXY_NOTIFY=never` (`off`, `false` and `0` work
too); they are off when `CI` is set, unless you pass `--notify always`.

| OS | Shows them as |
|----|---------------|
| Windows | "ssoxy" (ssoxy registers that name under `HKCU\Software\Classes\AppUserModelId\felipecrs.ssoxy`) |
| macOS | Script Editor. On macOS 15 and earlier, allow Script Editor to notify: run `display notification "ssoxy"` once in Script Editor |
| Linux | Your desktop's notification service |

On macOS, dismiss a notification rather than click it while the capture method runs: clicking opens
Script Editor, and ssoxy stops rather than type into it. See
[ADR 0008](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0008-notifications.md).
