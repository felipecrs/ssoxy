# ADR 0077: A refused read of the browser's files is said, and a profile that couldn't be read is not skipped

Status: accepted (2026-12-17). Refs [issue 325](https://github.com/felipecrs/ssoxy/issues/325), which
stays open for its other ideas. Measured on Windows and Linux; macOS itself is not. Amended
2026-12-30 (at the end): the macOS message names the app that needs the grant.

## Context

**The cookies method blamed Chrome when the OS refused the read.** On macOS 27.2.1, a parent app
without the grant for Chrome's data got `local_state_invalid`, `installation_enumeration_failed` and
`no chrome profile was found`, which reads like a broken or missing Chrome. The same reads fail the
same way anywhere an OS refuses them.

**rookie-cookies 0.6.0 keeps neither the path nor the error of a discovery failure.** Reading its
source: a discovery issue's message is `anyhow`'s `to_string()`, the outermost context only (`read
directory <path>`), and the report writes `<path>` for the path, in the message and in the issue's
`samples`. The report's other APIs say the same (`browser_profiles` and `read` fail with `every
detected chrome installation failed profile enumeration: <path>: read directory <path>`). So the
`io::ErrorKind` can't be read from the report, and the folder can't be tried again. A cookie
database's path, the profile's and the source's, is in the report unredacted.

**A profile that couldn't be read was skipped when another had cookies.** `load_for` kept the
profiles with cookies and looked at the issues of the others only when nothing was found, so with
Chrome running on Windows (one profile's database share-locked) it sent the other profile's session,
whichever account that was. The promise in its doc comment, "never guesses which profile you meant",
did not hold.

## Evidence

A throwaway Chrome folder under `%LOCALAPPDATA%` with `icacls /deny user:(RD)` on it gave exactly the
issue's output (`installation_enumeration_failed at discovery: <path>: read directory <path>`, `no
chrome profile was found`), and `std::fs::read_dir` on it said `PermissionDenied`, `Access is denied.
(os error 5)`. The same folder before the deny gave `no chrome profile was found` alone, as it should.
A cookie database denied with `icacls` was found, listed, and failed; trying it again with
`File::open` gave `PermissionDenied`. A database that Windows holds open with no sharing (how Chrome
holds it) gave another error, so the check never mistakes the lock for a refusal. On Linux, a folder
with mode 000 under a temporary `HOME` gave the same issue code.

## Decision

- **A cookie database that failed is tried again, and `PermissionDenied` is a refusal** (`replay`,
  `denied`). One refusal among the failed reads is enough: it is the failure the user can fix, and
  every other line stays under `Checked:`.
- **A folder rookie found and could not list is a refusal too**, by its code,
  `installation_enumeration_failed`: it is raised only for a folder that `metadata` said is a
  directory and `read_dir` then refused, so it is the OS saying no in practice. This is a shortcut
  (a failing disk would be blamed on permissions), marked in the code with a TODO to read the real
  error once rookie keeps it. The upstream issue is [teng-lin/rookie-cookies#104](https://github.com/teng-lin/rookie-cookies/issues/104).
- **Firefox**, whose profile folders ssoxy knows itself, tries those again.
- **The message** says that the OS is blocking the app that runs ssoxy, names System Settings >
  Privacy & Security > Files and Folders on macOS, and offers `--method extension`. It is no new
  `Code`: `cookies`, `run` and `request` print an error as a message. It opens no settings pane:
  nothing of ssoxy opens a window on the user's desktop.
- **A profile ssoxy was to read that gave nothing and has an error-severity issue** stops the read
  when another profile has cookies and the user named none with `--profile`. With `--profile` naming
  the readable one, the others are not asked about, and it still works. The error's first line says
  what happened and what to do, with no path (a notification and a `401` show only that line); the
  profiles come on the lines after. It says to quit the browser only for a Chromium database that
  Windows reports as share-locked, which is what quitting mends. For any other cause, and for
  Firefox, which keeps no lock, it says to pick a profile or to use `--method extension`. It does
  not say to run `ssoxy cookies` to see why: that is the command that may be failing, and the lines
  under the first already have what it would print.
- **The refusal is checked before `--profile` is matched,** but only where no profile could be
  listed at all: the profile the user names may be in the folder the OS hid, and "no chrome profile
  matches" would blame the name. With a profile listed, a name that matches none is a wrong name
  (its answer notes that another folder could not be listed). For Firefox, the profile folder that
  `--profile` names by its full path (a relative path such as `Profiles/bad` never matched a
  profile), and the default profile's own folder, are tried again before the name or "has no
  cookies yet" is said.
- **A named profile asks the OS about itself only.** The databases of the profiles `--profile` does
  not name, and a folder rookie could not list, are no refusal for it: a named profile that read
  and has no session is "not logged in" (a `NoCookies`, so that core opens the login page), not
  "the OS refused".
- **A folder rookie could not list, beside a profile that read, is a warning, not a stop.** Chrome
  Beta's folder denied next to Chrome's may hold the session, but stopping would turn a read that
  worked into an error for anyone with a stale, root-owned or other-channel folder (rookie raises
  the issue for a permission denial, an I/O error, or a network home that stats and fails to list).
  So the read goes on with a note, "Another Chrome folder could not be listed ...", which
  `ssoxy cookies` (stderr, and `warnings` with `--json`) and `ssoxy run` (at start, and not with
  `--quiet`) say (`Found.warnings`). The lazy first read, the re-read lines and `ssoxy web` don't
  carry it. Where nothing was found, the note is a line under the first of the error, which stays
  as it is: a session that is later signed in in the browser that owns the folder is never seen,
  and the login wait would run to its end. Only where no profile could be listed at all is it a
  refusal.
- **The other first lines carry no path either**, and do not repeat what was typed after
  `--profile` (a full path has the user's name): "no profile matches", "no Firefox profile was
  found" and "has no cookies yet" put the paths on the lines under them (`Named:`, `Available:`,
  `Looked in:`, `Profile:`).

## Alternatives

- **A table of each browser's folder, per OS**, to try the folder again. About twenty paths that
  rookie's registry already holds, to drift from it; for a code that, in practice, already says it.
- **Reading the OS error number out of a message** (`(os error 1)`). The discovery messages carry
  none, as above.
- **Naming the app that needs the grant** (walking `ppid` to the nearest `.app`). TCC picks the
  responsible process, not the parent, so a walk would sometimes name the wrong app. Left out.
- **Stopping the read for a folder rookie could not list,** as for an unread profile. Not kept: it
  would turn a read that works into an error for anyone with a stale or root-owned folder.
- **A privileged helper that holds the grant** (the issue's fourth idea). Not built.

## Cost

A refusal costs a few `open` calls when a read has already failed. A profile with no cookies for the
site and an error of its own (a database locked or denied, a row that wouldn't decrypt) now stops a
read that used to take another profile's cookies, so a user with two profiles and one of them broken
(Firefox too: a profile whose store rookie fails to read) has to pass `--profile`, which the message
says. The rows of a profile that does have cookies are not looked at: a partly decrypted profile is
still taken. A session kept only in a folder rookie could not list is not seen, and the note is the
whole of what says so.

## Not measured

macOS itself. The grant, its stale toggle and `tccutil reset` come from the issue's follow-up (macOS
27.2.1), and the macOS text was never printed by a Mac.

The `share-locked` test is a substring of the message rookie's `WindowsDatabaseLocked` prints, so a
rookie that rewords it hides the advice to quit the browser; the tests use an invented message of
that shape.

The upstream issue stands: on 2026-12-17, with rookie-cookies 0.6.0 on Linux, a mode-000 browser
folder gave `samples: ["<path>"]` and the message `<path>: read directory <path>`, with no real
path and no error kind, so `replay` can't try the folder again.

Three refusals are still not told from what rookie says, all for the same reason as the shortcut
above (the report keeps neither the path nor the error). A profile folder, or its `Network` folder,
with mode 000 gives `profile_has_no_cookie_source` with `<path>`, the same as a profile with no
cookies, so ssoxy says no profile was found (measured on Linux). A `Local State` the OS refuses
gives `local_state_invalid` and a failed database query, with no refusal text. A refused `stat` of
the browser's root (`installation_metadata_failed`) was not tried. Each needs rookie to keep the
path and the error kind.

## Amendment (2026-12-30): the macOS message names the app

"Naming the app" was left out because the parent is not who TCC asks about. There is a call that says
who is: `responsibility_get_pid_responsible_for_pid`, the attribution TCC itself goes by
([Qt](https://www.qt.io/blog/the-curious-case-of-the-responsible-process)), which
[Chromium](https://chromium.googlesource.com/chromium/src/+/606f178bd02294de6187be5c0f4e2dcd86058dfa/base/process/process_info_mac.mm)
calls about itself. ssoxy names the innermost `.app` of that process's program, or its file name.

It is in no Apple header, so it is looked up with `dlsym`: linking it would stop ssoxy from starting
on a macOS that dropped it. Without it the message is as before. The path reading is tested on every
platform; the call was only type-checked for `aarch64-apple-darwin`, never run.

Still not built, and why the grant stays with the parent app:

- ssoxy could start itself again with `responsibility_spawnattrs_setdisclaim`, as
  [LLDB](https://lldb.llvm.org/cpp_reference/PosixSpawnResponsible_8h_source.html) does for what it
  debugs, and be responsible for itself. That is private too, and the release binary is ad-hoc
  signed, whose designated requirement is tied to that one build
  ([TN3127](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements)),
  so every update would lose the grant. It needs a Developer ID signature first.
- The extension method needs no grant at all, and exists.
