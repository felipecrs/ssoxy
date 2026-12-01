# ADR 0008: Tell the user through desktop notifications

Status: proposed (2026-12-01).

## Context

An MCP host starts ssoxy in the background and usually hides its stderr, which is where ssoxy says
everything. Two kinds of message get lost that way:

- The screen methods (`ssoxy-ui`, ADR 0006, and `ssoxy-capture`, ADR 0007) take the keyboard and
  mouse with no warning: at start, which the host may trigger while the user is typing, and again
  when a session needs refreshing. Keystrokes the user types meanwhile land in the browser, or ssoxy's
  land in the user's app.
- When the user must act (no session, the session expired and the login page opened, the browser has
  to be closed, DevTools has to be allowed), the server just stops working or answers 401, and the
  reason sits in a log nobody reads.

## Decision

Every such message stays a line on stderr and is also shown as a desktop notification, from
`ssoxy-core`'s `notify` module, since every method needs the failure notices:

- Before a screen method takes the keyboard and mouse, a heads-up, then a 5-second wait so the user
  can let go. `ssoxy-capture` announces each capture (at start and on refresh, at most one a minute).
  `ssoxy-ui` drives the browser once per request, so it announces the first read of a run and reports
  when the screen has been idle for 10 seconds: one heads-up and one report per run of reads, not
  one each per request.
- After it, the result: what it got (the site, and for `ssoxy-capture` the cookie names, never
  values) and that the keyboard and mouse are free again, or why it failed.
- For every method, a notice when the user must act: `run` stopping with an error (its first line,
  where ssoxy's errors name the fix), and a session that expired, once per site and minute across all
  wrappers (the same dedupe that opens the login page once). Background methods show nothing when
  things work.
- `--notify auto|always|never` (or `SSOXY_NOTIFY`) controls it. `auto`, the default, turns
  notifications off when `CI` is set, and the repository's `.cargo/config.toml` sets `never` for
  `cargo test`, so tests never pop one on a developer's desktop. Only `run` notifies; the diagnostic
  subcommands run in a terminal that already shows stderr.

The 5 seconds match how long Windows shows a notification by default
([Microsoft Support](https://support.microsoft.com/en-us/accessibility/windows/make-windows-easier-to-hear)),
so the heads-up has usually left the screen when ssoxy starts clicking and cannot catch a click meant
for the browser. The 10 seconds of quiet are a judgment: an agent's tool calls usually come a few
seconds apart, and the report should not lag the last read by much more than that.

### One mechanism per OS

| OS | Mechanism | Why |
|----|-----------|-----|
| Windows | WinRT toast (`tauri-winrt-notification`) under the AppUserModelID `felipecrs.ssoxy`, registered in `HKCU\Software\Classes\AppUserModelId` with `DisplayName` `ssoxy` | The shell drops toasts from an AppUserModelID it does not know, and an unpackaged console program has none. The Windows App SDK registers unpackaged apps with exactly this key (`RegisterAssets` in [AppNotificationUtility.cpp](https://github.com/microsoft/WindowsAppSDK/blob/main/dev/AppNotifications/AppNotificationUtility.cpp)); the SDK itself needs its runtime package, so ssoxy writes the key and calls WinRT directly. The common fallback, PowerShell's AppUserModelID, would label every toast "Windows PowerShell" and tie muting it to PowerShell. |
| macOS | AppleScript `display notification` through `osascript`, with the text passed as arguments | `UNUserNotificationCenter`, the current API, works only from an app bundle, and ssoxy is a bare binary. The deprecated `NSUserNotificationCenter` that `notify-rust` uses by default needs a borrowed bundle identifier, and on the hosted macOS 26 runner borrowing Terminal's made `usernoted` ask for a new permission for the binary. `osascript`'s notifications are Script Editor's, which macOS 26 accepted and scheduled as a banner with no prompt. Apple documents the command in the [Mac Automation Scripting Guide](https://developer.apple.com/library/archive/documentation/LanguagesUtilities/Conceptual/MacAutomationScriptingGuide/DisplayNotifications.html). |
| Linux, BSD | `org.freedesktop.Notifications` on the session D-Bus ([Desktop Notifications spec](https://specifications.freedesktop.org/notification-spec/latest/)), through `notify-rust` on `zbus` | Every desktop's notification daemon implements it, and an unsandboxed program needs no app ID for it, unlike the portal's notification interface. `zbus` is pure Rust and runs on the tokio core already has. |

Each notification goes out on its own thread, so a slow or missing notification service never
holds up a request; a failure prints one line to stderr, once per run.

### Dependencies

They live in `ssoxy-core`, since every method notifies, and only on the OS that uses them. On
Windows, `tauri-winrt-notification` and `windows-registry` add the `windows` crate family the screen
methods already use. On Linux, `notify-rust` with `zbus` on tokio adds about 19 small crates
(`cargo tree` against the workspace). macOS adds none.

## Consequences

- On Windows ssoxy writes one registry key, `HKCU\Software\Classes\AppUserModelId\felipecrs.ssoxy`,
  which is also the "ssoxy" entry under Settings > System > Notifications, where the user can mute
  it. Removing ssoxy leaves it; `reg delete HKCU\Software\Classes\AppUserModelId\felipecrs.ssoxy /f`
  removes it.
- On macOS the notifications show as Script Editor's. Before macOS 26, users report that
  `osascript`'s notifications stay silent until Script Editor is allowed to notify (run
  `display notification "x"` once in Script Editor to get the prompt). The hosted runner has no
  Notification Center UI agent running, so CI can show that `usernoted` accepts the notification but
  cannot screenshot the banner.
- A user who sees no notification still has the stderr lines, and Do Not Disturb or Focus hides
  notifications like any app's.
