# ADR 0107: Say what ssoxy sees of the computer when a page load times out

Status: accepted (2026-12-31).

## Context

A page load that got no answer in time is `timed_out`, with `retry_after_s: 10` and advice to call
again. The agent can't tell that the computer is locked, unattended or overloaded, so it retries,
switches engines and then says the browser isn't answering
([#477](https://github.com/felipecrs/ssoxy/issues/477)). Seen with ssoxy 0.22.2 on Windows 11: with
the display turned off for inactivity 4 of 4 reads timed out, with it on 0 of 21 and 9 of 26, and
under a CPU at 100% several stores and another browser tool timed out too. None of that isolates a
cause.

## Decision

Report what was measured, and nothing about what caused the timeout.

- The native messaging host measures. The browser starts it, so it runs in the browser's session:
  an `ssoxy` in another session (SSH, a service) would read that session's input and lock state
  instead. It also counts the page loads of every `ssoxy` process (ADR 0100).
- A page load that fails with `no_answer` or `read_failed` comes back with a `computer` object, and
  a request `computer` answers the same for `status`. Both are additions: an older host answers
  `bad_request` to the request and sends no object, and ssoxy then says nothing.
- No extension change. On Windows the platform says all of it:

  | Field | From |
  | --- | --- |
  | `locked` | [`WTSSessionInfoEx`](https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/ns-wtsapi32-wtsinfoex_level1_w), `SessionFlags` |
  | `display_off` | [`PowerSettingRegisterNotification`](https://learn.microsoft.com/en-us/windows/win32/api/powersetting/nf-powersetting-powersettingregisternotification) for [`GUID_SESSION_DISPLAY_STATUS`](https://learn.microsoft.com/en-us/windows/win32/power/power-setting-guids), which calls back with the current state at once |
  | `idle_s` | [`GetLastInputInfo`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getlastinputinfo), per session |
  | `cpu_percent` | [`GetSystemTimes`](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-getsystemtimes), from the start of the load to its end (half a second for `status`) |
  | `page_loads` | the host's own count |

  Linux has `cpu_percent` (`/proc/stat`) and `page_loads`; macOS `page_loads`.
- Only a load the user's browser didn't answer (no answer, or a stalled tab) says it. The call's own
  time limit (ADR 0091) says nothing of the computer: it also ends loads that never used that
  browser (the quiet fetch, ssoxy's own browser), and a locked screen is no reason for those. One
  load in the user's browser usually ends first, at the host's 45 seconds.
- A failure's `message` says only what stands out: locked, display off, 5 minutes or more without
  input, processors 90% busy or more, more than one page load. When nothing does, it reads as
  before.
- Locked or display off: `timed_out` loses `retry_after_s`, and `agent` and `user` say to ask the
  user and wait. Chromium itself treats every window as covered then
  ([`native_window_occlusion_tracker_win.cc`](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/ui/aura/native_window_occlusion_tracker_win.cc)),
  and nobody is there to answer a check either.
- Idle input alone, or a busy processor, changes no advice. An unattended run loads pages fine for
  hours, and a busy computer gets free by itself.

The code stays `timed_out`: a locked computer is not a check on a site, and `needs_user` would
claim to know why the load failed.

## Not taken

- [`chrome.idle.queryState`](https://developer.chrome.com/docs/extensions/reference/api/idle#method-queryState):
  a new permission and a store review, for less than the host can see (no display, no load).
- Measuring in the `ssoxy` process: see the session, above.
- Another error code, or a `reason`: agents branch on `code`, and this is a fact about the computer,
  not a new class of failure.

## What it does not cover

- ssoxy's own browser (`web.render`, `screenshot`): a headless browser doesn't care whether the
  screen is locked, and no host measures for it.
- A host started before the update keeps running until the extension reconnects (the browser
  restarts, or the user clicks the icon).
- With more than 64 logical processors, `GetSystemTimes` covers the host's processor group only.
