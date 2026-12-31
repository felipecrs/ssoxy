# ADR 0100: raise a browser's background tabs while a page is read

Status: accepted (2026-12-30). Windows only.

## Context

The extension method reads pages in background tabs. Some reads failed with "the tab didn't answer
in time (frozen or busy)", or took many times longer than the same read minutes before. #393 reports the same error; why its
reads stalled was never traced.

On Windows, Chromium runs the renderer of a hidden tab at `IDLE_PRIORITY_CLASS` with EcoQoS
([`Process::SetPriority`](https://github.com/chromium/chromium/blob/159.0.8154.113/base/process/process_win.cc),
read at 159.0.8154.113). Windows gives an idle-class process little CPU while anything above it
wants some. While a build or a video encode keeps every core busy, the tab's page loads and the
extension's scripts run past their limits (25 s to settle, 10 s a script, `background.js`). [ADR 0090](0090-multi-store-search-sorts-and-stalls.md) had already reproduced a
stall this way.

Two other causes were checked in Chromium's source and don't apply. A tab is frozen only on a vote
(a collapsed group, which ssoxy doesn't use; Battery Saver; a memory feature that is off by
default), and a loading page can't be frozen. A hidden tab is not discarded in its first 10 minutes.

Evidence: headless Chrome 159 on Windows 11, 16 logical cores, four `readPage` at once of a local
320 KB page whose script takes 0.5 s, two rounds of the four with the cores free and nine in each
busy row (2026-12-30).

| Cores | Reads | Stalled | Time per read |
|---|---|---|---|
| Free | 8 | 0 | 1.2 to 1.6 s |
| Busy | 36 | 3 | 5 to 41 s, median 16 s |
| Busy, with the change below | 36 | 0 | 1.1 to 2.4 s, median 1.7 s |

"Busy" is 8 busy processes on top of builds already using about 80% of the CPU. The two busy rows
ran in turns, three rounds a turn. In the last row the host's own code ran against the lab's browser,
before it began raising only the browser's own executable.
In a running Brave Origin 159 on Windows 11, every page renderer was a direct child of the browser,
at the idle class with EcoQoS, which is what the change looks for.

## Decision

While a page request (`read`, `act`) waits for the extension, the native messaging host raises to
`NORMAL_PRIORITY_CLASS` the child processes of the browser that are at the idle class with EcoQoS
and run the browser's own executable, looking again every 200 ms. When no request waits, or the host
ends, those still at the normal class with EcoQoS go back to idle. The host looks again after that
change: Chromium takes EcoQoS off before it sets the class of a tab it shows, so one shown between
the first look and the change is put back at the normal class.

Chromium's child processes on Windows run the browser's executable
([`GetChildPath`](https://github.com/chromium/chromium/blob/159.0.8154.113/content/browser/child_process_host_impl.cc)),
and every child of the running Brave and Edge here did (2026-12-30). So a process running another
program is left alone: an app the browser started, an orphan whose parent's ID the browser now has,
or what a shell runs when that, not a browser, started the host.

With Chromium's default features, a tab it shows meanwhile loses EcoQoS and is left as it is. With
[`kUserVisibleProcessPriority`](https://github.com/chromium/chromium/blob/159.0.8154.113/content/browser/renderer_host/render_process_host_impl.cc)
on (off by default), Chromium can put a process at the normal class with EcoQoS, which looks like
one the host raised, so the host would put it back to idle until Chromium next sets its priority.

The host does it because it is a child of the browser, runs outside the sandbox and ships in the
binary, so it works with every installed extension. No extension call raises a hidden tab's
priority: Chromium does that for the user's `ForceForegroundPriority*` policies, for a tab captured
after a click, and for its own reasons.

Not chosen:

- Retrying (ADR 0090): the cause is still there, and one read in four succeeded.
- Longer timeouts: an extension change and a store review, and a starved tab stays slow.
- The policies: they are the user's browser settings, not ssoxy's to change.
- The below-normal class: it still gives way to every normal process.

## Consequences

- The browser's other background tabs run at the normal class too while a page is read. ssoxy can't
  tell which process holds its own tab: no extension API gives it.
- While a page is read, the host walks the process list every 200 ms. One look took 19 ms with
  about 650 processes (debug build, busy machine). Every 500 ms was measured too: in 24 reads each,
  no stall either way, median 1.8 s against 1.5 s.
- Before Windows 11 22H2, Chromium sets no EcoQoS
  ([`win_util.cc`](https://github.com/chromium/chromium/blob/159.0.8154.113/base/win/win_util.cc)),
  so the host can't tell its background processes apart and changes none.
- macOS and Linux are unchanged.
- A host that is killed mid-read leaves them at the normal class until Chromium next sets their
  priority.
- A security product may report a program that changes another's priority
  ([SECURITY.md](../../SECURITY.md)).
