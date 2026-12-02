# ADR 0011: Ask in native dialogs before taking the screen, and to guide a sign-in

Status: proposed (2026-12-02).

## Context

An MCP host starts ssoxy in the background, often at login and with no terminal: mcpproxy's tray
app, for one, runs `mcpproxy serve` with no console window, and its MCP servers inherit that.
ADR 0008 made ssoxy tell the user what it does through notifications, but a notification cannot
take an answer:

- The screen methods (`ssoxy-ui`, ADR 0006, and `ssoxy-capture`, ADR 0007) take the keyboard and
  mouse five seconds after a heads-up, whatever the user is doing. A session that expires in the
  middle of their work starts a takeover nobody asked for, and there is no way to say "not now".
- Nothing stopped two ssoxy processes, say `ssoxy-ui` for one site and `ssoxy-capture` for
  another, from driving the screen at once: each process only kept its own reads apart.
- With no session, or an expired one, ssoxy opens the login page and notifies "log in, then
  retry". The user has to work out the method's extra step (quit the browser so `ssoxy-cookies`
  can read its cookies on Windows, close the window `--devtools dedicated` opened), and ssoxy never
  learns that they are done: the cookie methods read again on the next failure, and
  `ssoxy-capture` and `ssoxy-browser` stop at startup instead.

## Decision

ssoxy asks in a native dialog, from `ssoxy-core`'s `ask` module, and falls back to ADR 0008's
notifications wherever no dialog can show.

### Consent before each takeover

Before a screen method takes the screen it waits for a lock that one ssoxy process holds at a time
(`<cache>/ssoxy/screen.lock`, locked with `std::fs::File::lock`, which is `LockFileEx` on Windows and
`flock` elsewhere), then asks:

> **Can ssoxy-ui use your screen?**
>
> To read https://grafana.example.org, ssoxy-ui will open a Chrome window and type into it, a few
> seconds per page. Don't type or click until it says it's done.
>
> [Use the screen] [Not now]

`ssoxy-ui` asks once per run of reads, where ADR 0008 showed its heads-up; in `--attach` mode the
dialog also gives the user five seconds after they answer to click into the browser.
`ssoxy-capture` asks before each capture, and says it takes about 10 seconds (ADR 0007 measured 4
to 7).

- Not now is the default button, so a dialog that appears while the user types cannot be answered
  by a stray Enter. A question nobody answers within a minute counts as Not now.
- After a Not now nothing touches the screen, and the request fails with a message that says so:
  `ssoxy-ui` answers 503 with it, `ssoxy-capture` answers 503 `screen_declined` through core, and
  at startup `ssoxy-capture` runs without a session instead of stopping.
- For a minute after that, requests that need the screen fail the same way without asking. Then
  the next one asks again. A minute is the rhythm of ssoxy's other prompts (the login page and the
  failure notices are deduped per minute): an agent that retries in a loop cannot pop a dialog per
  call, and every failed call still tells it why, so the problem never goes quiet.
- The lock waits up to three minutes, the length of a question and a few reads, then fails the
  request.

### A guided sign-in for every method

When the first read finds no session, or a session expires, ssoxy opens the login page as before
and shows:

> **Sign in to grafana.example.org**
>
> ssoxy opened https://grafana.example.org/login in Chrome. Sign in there, then quit Chrome, and
> click Continue.
>
> [Continue] [Cancel]

Only the method's own step changes between methods: `ssoxy-cookies` on Windows adds "then quit
Chrome", `--devtools dedicated` opens "the Chrome window ssoxy opened" and adds "then close that
window", `--devtools running` adds that Chrome then asks to allow remote debugging, and
`ssoxy-capture` adds that it then uses the screen for about 10 seconds.

- Continue reads the session right away. If it is still missing the dialog comes back as "Still
  not signed in to …", and if the read failed for another reason it shows that reason (a locked
  keychain, a browser to quit). Cancel, or ten minutes with no answer, closes it.
- The request that hit the expiry still gets its 401 at once, now saying to sign in as the dialog
  asks: an MCP host would time the call out long before a sign-in with a second factor is done.
- One dialog per site across all wrappers, held by a lock file while it is open, and the login
  cooldown starts again when it closes, so a closed dialog does not come back at once. In that
  minute the 401 says to log in in the browser, as before.
- While it is open, requests do not read the session (Continue does), so `ssoxy-capture` cannot
  take the screen while the user types their password.
- `ssoxy-capture` starts without a session (it used to stop) and `ssoxy-browser` starts with the
  tab logged out (it used to stop), since Continue can now tell them when to read.
- For `ssoxy-capture`, Continue captures at once, so it counts as consent to that capture and the
  dialog says so; Cancel is then the default button. For `ssoxy-ui`, Continue only closes the
  dialog. The next read may come minutes later, from an agent, so it asks then.
- Before showing it, ssoxy waits for the screen lock and lets go of it, so the dialog does not
  appear in the middle of another process's takeover, where it could catch the keys being typed.

### `--ask auto|always|never`

`--ask` (or `SSOXY_ASK`, with the same spellings `--notify` takes) controls the dialogs. `auto`, the
default, turns them off when `CI` is set or no dialog can show, and the repository's tests pass
`never`, so the end-to-end tests keep driving the screen with no one to answer, as before. With
dialogs off, ssoxy does what it did before: the heads-up, then the takeover; and the login page and
a notification. `--ask never` is also the way to keep a screen method unattended, as the e2e tests
do.

### One mechanism per OS

| OS | Mechanism | Why |
|----|-----------|-----|
| Windows | `TaskDialogIndirect`, loaded from `comctl32.dll` while an activation context made from `shell32.dll`'s manifest (resource 124) is active | The task dialog takes custom button labels, a default button, a heading and a timer, which closes it after the wait. It lives only in Common Controls 6, and a binary without a manifest gets version 5: `System32\comctl32.dll` on Windows 11 does not export it, only the WinSxS copy does. Linking it would stop the binary from starting at all, so ssoxy loads it at run time under an [activation context](https://learn.microsoft.com/en-us/windows/win32/sbscs/activation-contexts) that asks for version 6, as [cTaskDialog64](https://github.com/fafalone/cTaskDialog64/issues/9) and [Windhawk](https://github.com/ramensoftware/windhawk-mods/blob/main/mods/common-controls-hook.wh.cpp) do. The dialog is topmost but does not take the focus, which Windows keeps from a background process anyway, so keys typed elsewhere do not land in it. In session 0, where services run and nobody sees a window, ssoxy does not ask. |
| macOS | AppleScript's `display alert … giving up after`, run through `osascript` with the text as arguments | AppKit's `NSAlert` must run on the main thread, which ssoxy's tokio runtime holds. `osascript` works from any thread, as ADR 0008's notifications do. |
| Linux, BSD | `zenity --question`, else `kdialog --warningyesno`/`--yesno` (KDE first on KDE) | The XDG desktop portals have no question dialog. Both tools take custom labels, GNOME and KDE ship them, and `rfd`'s own Linux backend runs zenity for the same reason. kdialog has no option for the default button and makes its yes button the default, so where Not now or Cancel should be, ssoxy puts that label on the yes button and swaps the answers. The child dies with ssoxy (`PR_SET_PDEATHSIG` on Linux) and is killed after the wait. |

The text never goes through a shell: it is passed as arguments, and escaped where zenity and kdialog
would read markup.

### Why not a crate

ssoxy-cookies, release build (`opt-level = "z"`, LTO, stripped), with one two-button question
through each option, against the same build without one. Windows: x86_64-pc-windows-msvc, rustc
1.100.1. Linux: x86_64-unknown-linux-gnu in WSL 2.

| Option | Windows | Linux | What rules it out |
|--------|---------|-------|-------------------|
| [rfd](https://github.com/PolyMeilex/rfd) 0.18 | +2 KiB | +12 KiB | On Windows custom labels need its `common-controls-v6` feature; without it `OkCancelCustom` becomes a plain OK/Cancel `MessageBoxW` (`src/backend/win_cid/message_dialog.rs`). With it (+4 KiB) the binary imports `TaskDialogIndirect` at load time and does not start without a manifest. On macOS it panics when called off the main thread with no running `NSApplication` ("it is impossible to spawn dialog from thread different than main in this env"), and release builds abort on a panic. On Linux its default backend runs zenity anyway, with no kdialog fallback. No timeout. |
| [native-dialog](https://github.com/native-dialog-rs/native-dialog-rs) 0.9.7 | +1.5 KiB | +21 KiB | Yes/No only (`MB_YESNO` on Windows). On macOS it dispatches the alert synchronously to the main queue, which never runs while tokio's `block_on` holds the main thread: a deadlock. |
| [tinyfiledialogs](https://crates.io/crates/tinyfiledialogs) 3.9.1 | +32 KiB | +23 KiB | Bundles tinyfd 3.8.8, which builds shell commands from the title and message: [CVE-2023-47104](https://nvd.nist.gov/vuln/detail/CVE-2023-47104), fixed in 3.15.0. No custom labels. |
| ssoxy's own | +1 KiB | +2.5 KiB | |

None of them added a shared library on Linux (`readelf -d`: libgcc_s, libm and libc in every
build), and none needs GTK for a message box with these features.

## Consequences

- A user who answers Not now gets requests that fail for a minute, with a message that names the
  dialog, instead of a takeover. An agent sees the message in the tool result.
- An unattended screen method needs `--ask never`, or `CI` set, or it waits up to a minute for an
  answer and then fails the request.
- `ssoxy-capture` and `ssoxy-browser` no longer stop when started logged out with dialogs on; an
  MCP host keeps them running while the user signs in.
- On macOS the dialogs come from `osascript`, whose script brings it to the front (`activate`) so
  the alert shows over the app the user is in, and so takes the focus while it shows. ssoxy shows
  one only while no ssoxy process drives the screen.
- On Linux without zenity or kdialog (a minimal desktop or container), ssoxy falls back to
  notifications and says so once on stderr.

## Verification

The unit tests in `crates/core/src/ask.rs`, `takeover.rs` and `expiry/login.rs` answer the
dialogs through a fake: the screen lock, the minute after a Not now, Continue's grant and re-reads,
and the dialog texts. The end-to-end workflows (e2e-macos, e2e-wayland, e2e-windows-vm, e2e-sso)
run with dialogs off and passed unchanged.

On Windows 11 Pro (26300), debug builds ran with no console (`CreateNoWindow`, as an MCP host
such as mcpproxy starts them) and `SSOXY_ASK=always`. A script captured each dialog and closed it
with `WM_CLOSE`, as Esc does, without clicking or typing:

| Scenario | Result |
|----------|--------|
| `ssoxy-cookies`, session expired | "Sign in to …", Continue the default button |
| `ssoxy-ui`, first read | "Can ssoxy-ui use your screen?", Not now the default and focused button. Closed: 503 "ssoxy-ui did not read …: you chose Not now …", and no browser started |
| `ssoxy-ui`, the next request | the same 503 at once, with no second dialog |
| `ssoxy-capture`, Not now at startup | kept running; the request got 503 `screen_declined` |
| All of them | no console window, and no window of ssoxy's but the dialog |

On Linux, `ssoxy-ui` and `ssoxy-cookies` ran in Ubuntu containers on WSL 2, against a local site
that answers every request with 401. On WSLg a script captured the dialog and closed it; on Xvfb,
a display nobody sees, `xdotool` pressed keys in it:

| Scenario | Result |
|----------|--------|
| zenity 4.0.1 (24.04), zenity 3.42.1 (22.04) and kdialog 23.08.5 on WSLg | the question with its heading, text and labels; closed: Not now |
| Enter, Space or Esc in the consent dialog, zenity and kdialog | Not now. Before the swap above, Enter in kdialog answered Use the screen |
| Tab, then Enter | Use the screen: `ssoxy-ui` went on to take the screen |
| No answer | after 60 seconds, 503 "nobody answered within a minute" |
| Enter on the sign-in dialog (Continue), seeded session | re-read the session and closed; the next 401 within the minute said to log in in the browser, with no new dialog |

Not tested: the dialogs on macOS (the runners set `CI`, so they stay off there); whether the
Windows dialog shows in front when a background MCP host starts ssoxy (the test's launcher was
allowed to take the foreground); "Still not signed in" and Continue after a real sign-in in a
browser; and `ssoxy-capture`'s sign-in, whose texts only the unit tests cover.
