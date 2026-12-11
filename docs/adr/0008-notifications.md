# ADR 0008: Tell the user through desktop notifications

Status: accepted (2026-12-01). Amended by ADR 0057 (2026-12-11): the notice is a card on the overlay, and the toast backends described below are gone. Amended by ADR 0011 (2026-12-02): a dialog asks before a takeover and guides a sign-in, and notifications are the fallback where no dialog can show. It shipped in v0.3.0.

## Context

An MCP host starts ssoxy in the background and usually hides its stderr, which is where ssoxy says
everything. Two kinds of message get lost that way:

- The screen methods (`ssoxy-ui`, ADR 0006, and `ssoxy-capture`, ADR 0007) take the keyboard with
  no warning: at start, which the host may trigger while the user is typing, and again
  when a session needs refreshing. Keystrokes the user types meanwhile land in the browser, or ssoxy's
  land in the user's app.
- When the user must act (no session, the session expired and the login page opened, the browser has
  to be closed, DevTools has to be allowed), the server just stops working or answers 401, and the
  reason sits in a log nobody reads.

## Decision

Every such message stays a line on stderr and is also shown as a desktop notification, from
`ssoxy-core`'s `notify` module, since every method needs the failure notices:

- Before a screen method takes the keyboard, a heads-up, then, once it is on screen, a 5-second
  wait so the user can let go, and then ssoxy takes the heads-up down (macOS takes its banners down
  by itself). `ssoxy-capture` announces each capture (at start and on refresh, at most one a
  minute).
  `ssoxy-ui` drives the browser once per request, so it announces the first read of a run and reports
  when the screen has been idle for 10 seconds, or when ssoxy exits if that comes first: one heads-up
  and one report per run of reads, not one each per request.
- After it, the result: what it got (the site, and for `ssoxy-capture` the cookie names, never
  values) and that the keyboard and mouse are free again, or why it failed.
- For every method, a notice when the user must act: `run` stopping with an error (its first line,
  where ssoxy's errors name the fix), and a session that expired, once per site and minute across all
  wrappers (the same dedupe that opens the login page once). When re-reading the session fails for
  another reason than a logged-out session (a locked keychain, a dialog to allow, a browser to
  quit), ssoxy prints why each time, notifies the fix with the same once-a-minute dedupe, and
  leaves the login page shut, since logging in would not help. `ssoxy-browser`, and
  `ssoxy-devtools --devtools running`, also ask the user to click Allow in the browser's "Allow
  remote debugging?" dialog, and `ssoxy-browser` says once when it loses the browser, since every
  request fails from then on. Background methods show nothing when things work.
- `--notify auto|always|never` (or `SSOXY_NOTIFY`, which also takes `on`/`off`, `true`/`false` and
  `1`/`0`, since an unknown value stops ssoxy where only the hidden stderr says why) controls it. `auto`, the default, turns
  notifications off when `CI` is set, and the repository's tests pass `never` to the binaries they
  start, so `cargo test` never pops one on a developer's desktop. Only `run` notifies; the
  diagnostic subcommands run in a terminal that already shows stderr.

The 5 seconds match how long Windows shows a notification by default
([Microsoft Support](https://support.microsoft.com/en-us/accessibility/windows/make-windows-easier-to-hear)),
so the heads-up has usually left the screen when ssoxy starts typing and cannot catch a click meant
for the browser. The 10 seconds of quiet are a judgment: an agent's tool calls usually come a few
seconds apart, and the report should not lag the last read by much more than that.

### One mechanism per OS

| OS | Mechanism | Why |
|----|-----------|-----|
| Windows | WinRT toast (`ToastNotificationManager`, through the `windows` crate) under the AppUserModelID `felipecrs.ssoxy`, registered in `HKCU\Software\Classes\AppUserModelId` with `DisplayName` `ssoxy` | The shell drops toasts from an AppUserModelID it does not know, and an unpackaged console program has none. The Windows App SDK registers unpackaged apps with exactly this key (`RegisterAssets` in [AppNotificationUtility.cpp](https://github.com/microsoft/WindowsAppSDK/blob/main/dev/AppNotifications/AppNotificationUtility.cpp)); the SDK itself needs its runtime package, so ssoxy writes the key and calls WinRT directly. The common fallback, PowerShell's AppUserModelID, would label every toast "Windows PowerShell" and tie muting it to PowerShell. |
| macOS | AppleScript `display notification` through `osascript`, with the text passed as arguments | `UNUserNotificationCenter`, the current API, works only from an app bundle, and ssoxy is a bare binary. The deprecated `NSUserNotificationCenter` that `notify-rust` uses by default needs a borrowed bundle identifier, and on the hosted macOS 26 runner borrowing Terminal's made `usernoted` ask the user for a new permission for the binary instead of showing anything. `osascript`'s notifications are Script Editor's, which macOS 26 showed as banners with no prompt. Apple documents the command in the [Mac Automation Scripting Guide](https://developer.apple.com/library/archive/documentation/LanguagesUtilities/Conceptual/MacAutomationScriptingGuide/DisplayNotifications.html). |
| Linux, BSD | `org.freedesktop.Notifications` on the session D-Bus ([Desktop Notifications spec](https://specifications.freedesktop.org/notification-spec/latest/)), through `notify-rust` on `zbus` | Every desktop's notification daemon implements it, and an unsandboxed program needs no app ID for it, unlike the portal's notification interface. The body is escaped, since the spec lets a server read it as markup. `zbus` is pure Rust. With its tokio feature it does its I/O through tokio, which core already links, and runs its blocking calls on a small current-thread runtime of its own. |

Each notification goes out on its own thread, so a slow or missing notification service never
holds up a request; a failure prints one line to stderr, once per run. Each message opens with
what the user needs (that the keyboard is free again, or the fix), since a banner cuts long text;
stderr keeps the full line. When ssoxy exits, normally or with an error, it sends a report it was
still holding and waits up to 5 seconds for the notifications still going out: exiting would
drop them, and zbus sets no timeout on a D-Bus call, so a stuck daemon must not hold the exit.

### Dependencies

They live in `ssoxy-core`, since every method notifies, and only on the OS that uses them. On
Windows, the `windows` crate (the version the screen methods already use, with its notification
and XML APIs) and `windows-registry`. A wrapper such as `tauri-winrt-notification` cannot take a
toast down, which the heads-up needs. On Linux, `notify-rust` with `zbus` on tokio adds 19 crates (`cargo tree`
against core), without zbus's default `async-io` stack. macOS adds none. Release binaries from CI,
v0.2.0 against this change:

| Target | Growth per binary |
|--------|-------------------|
| `aarch64-apple-darwin` | 0 to 16 KiB |
| `x86_64-pc-windows-msvc` | 25 to 31 KiB |
| `x86_64-unknown-linux-gnu` | 402 to 432 KiB (about 14%) |

Linux pays for a D-Bus client. Shelling out to `notify-send` or `gdbus` would cost nothing but
works only where libnotify or GLib's tools happen to be installed, and a Wayland screen backend would
reach the desktop portals (RemoteDesktop, ScreenCast) over the same D-Bus.

## Consequences

- On Windows ssoxy writes one registry key, `HKCU\Software\Classes\AppUserModelId\felipecrs.ssoxy`,
  which is also the "ssoxy" entry under Settings > System > Notifications, where the user can mute
  it. Muted, ssoxy sees it (`ToastNotifier.Setting`) and skips the heads-up's wait. Removing ssoxy
  leaves the key; `reg delete HKCU\Software\Classes\AppUserModelId\felipecrs.ssoxy /f` removes it.
- On macOS the notifications show as Script Editor's. On the hosted macOS 26 runner they showed with
  no prompt. On macOS 15, users report that `osascript`'s notifications stay silent until Script
  Editor is allowed to notify (run `display notification "x"` once in Script Editor to get the
  prompt).
- Clicking one of them on macOS opens Script Editor, as clicking any `osascript` notification
  does ([herdr#1155](https://github.com/herdrdev/herdr/issues/1155), on macOS 26.5.1). During a
  read or capture that makes Script Editor the frontmost app, so the foreground checks stop it
  rather than type into Script Editor. Dismissing the banner is safe. Not reproduced on the runner.
- The hosted macOS runner image disables the Notification Center UI agent
  (`com.apple.notificationcenterui.agent`), so no app shows a banner there until it is enabled and
  bootstrapped with `launchctl`. That is how this change was checked; CI does not do it.
- On Windows a toast still on screen when the browser window ssoxy drove closes can keep the
  focus, and ssoxy then cannot bring a browser window forward. In the e2e Windows VM with
  notifications on, a heads-up left up that way made every later launched read and capture fail
  with "could not bring the launched browser window to the foreground", in two runs out of two.
  With the heads-up taken down at the end of its countdown, the same cases passed. ssoxy's other
  notifications come after a takeover, but another app's toast can still do this.
- A user who sees no notification still has the stderr lines, and Do Not Disturb or Focus hides
  notifications like any app's.
