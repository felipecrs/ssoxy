# ADR 0082: The Defender scan waits for Defender to come back after its update

Status: accepted (2026-12-17). The step is ADR 0025's check of the merged binary under Microsoft Defender.

## Context

The `build` job of `e2e-windows-vm.yml` ends with the step "Scan the binary with Microsoft Defender":
it lifts the runner's exclusions, takes today's signatures with `Update-MpSignature`, checks that
Defender flags the EICAR test file, then scans `ssoxy.exe`. From 2026-12-15 it failed in 15 of the
127 jobs that ran it, which turned `required-checks-passed` red on pull requests and on master, and a
red master holds a release back (`tested` waits for master's run). The 200 runs of `ci.yaml` from
2026-12-14 to 2026-12-17 are the sample.

All 15 failed the same way. `Get-MpPreference`, the exclusions and the first `Get-MpComputerStatus`
worked. `Update-MpSignature` then failed after 12 to 55 s with "The remote procedure call failed", and
in 12 jobs the next `Get-MpComputerStatus` failed with "Provider load failure". In the other 3 it
answered with `AMRunningMode: Not running` and no signature version, and both `MpCmdRun.exe` scans
failed with `hr = 0x800106ba`. The step took 17 to 61 s to fail.

What tells them apart is the platform Defender had when the step began:

| Platform at the start of the step | Jobs from 2026-12-15 01:12 | Failed |
|---|---|---|
| 4.18.26100.4 | 15 | 15 |
| 4.18.26110.10 | 112 | 0 |

Before 01:12, 16 jobs began on 4.18.26100.4 and passed, with the platform unchanged by the update. The
runner image does not decide it: images 20261207.335.1 and 20261213.340.1 each had jobs that began on
either platform. So `Update-MpSignature` installs the newer platform on a runner that has not taken it
yet, and the platform update restarts Defender's service. Microsoft says the monthly platform updates
come through the same channels ([updates](https://learn.microsoft.com/en-us/defender-endpoint/microsoft-defender-antivirus-updates)),
and that the core service restarts on a successful one
([September 2025 notes](https://learn.microsoft.com/en-us/defender-endpoint/msda-updates-previous-versions-technical-upgrade-support)).
The runner-images team reproduced that Defender updates itself on a live runner soon after boot,
including a platform update, and that stopping the Windows Update services does not prevent it
([actions/runner-images#15542](https://github.com/actions/runner-images/issues/15542)). The "Stop
background updates" step is already here; the 6 old-platform jobs after it failed too. Other
repositories hit the same two errors from 2026-12-15
([hyperframes#10150](https://github.com/heygen-com/hyperframes/pull/10150)).

Not measured: how long the service takes to come back. Every failing step ended within a second of its
first error, and no step after it uses Defender.

## Decision

The step waits for Defender to answer, and still fails when it never does.

- `Wait-Defender` tries up to 12 times, 10 s apart. A try starts the `WinDefend` service if it is not
  running, reads `Get-MpComputerStatus`, and succeeds when `AMRunningMode` is `Normal` and there is a
  signature version, which all 144 passing jobs had. An error or any other state is a warning and a
  new try. After the 12th the step throws, so a scan that did not run is never a clean verdict. The
  `Start-Service` is a guess: no log shows the service stopped, and Defender may refuse it (an error
  is a warning and the try goes on).
- The wait follows an `Update-MpSignature` that failed, and the update then runs once more: the
  restart cut the first one off, or it ended with errors. The second case is not rare. In 6 of the
  144 passing jobs (4%) the first update failed in about 0.2 s with "completed with errors" while
  Defender was healthy. They now take this path: no wait, and a second update. Whether it helps
  there is not shown. The one job found where it ran (`e2e-windows-vm / build` 154832764225, on
  master `a2eccc3f`, 2026-12-18) failed again in 0.19 s with the same words and passed on the
  signatures it had. So the retry costs next to nothing in that case, and is unproven. (For
  comparison, a first update that worked took 0.5 to 58 s, median 1.4 s, in the 138 passing jobs
  where it did.) In any other job the wait replaces the step's second status, so it makes the same
  calls as before, plus one `Get-Service`, and waits 0 s.
- The scan, the EICAR check and the exclusions stay as they were.

The numbers: 2 minutes is a guess. In the runner-images report Defender's service was up 26 s after
the VM booted, boot included. That is how long a start took, not a restart, and 2 minutes is a little
over 4 times it. The wait writes a warning for each try, and the log timestamps every line, so the
first warning to the last measures the restart: read it from the first jobs that take this path and
change the number. 10 s is long enough for a service to move between tries and short enough to leave
little slack. No sleep follows the 12th try, so the sleeps add up to 110 s, and the tries a few
seconds more. The wait, and the update after it (up to 1 min), ride on a job that took 18.6 min at
the median, 21.5 at the 90th percentile and 27.7 at most, of 30. The tail can still time out on this
path, as it could before.

## Not done

- Ignoring a failed update, or letting the step pass without a status: the scan would run on the stale
  signatures of the image (1.467.11.0 on 2026-12-15, 1.467.49.0 on 2026-12-17), or not at all.
- `MpCmdRun.exe -SignatureUpdate` in place of the cmdlets: the service is down for both (the scans
  failed with `0x800106ba`).
- Taking the signatures earlier in the job, so the restart ends during the build: one more step to
  keep, for what the wait covers. If 2 minutes turns out too short, this is the next thing to try.

## Consequences

- A job that starts on the old platform now costs the wait and the second update: the 15 above would
  have taken up to 3 minutes more, if the service comes back within 2.
- If it takes longer, the step fails with "Defender did not answer in 12 tries over about 2 minutes",
  not with a cmdlet error, and the number is the one thing to change.
- The step has a TODO to go once runners start with the newer platform. This ADR tracks it: no
  upstream issue names this failure yet. [#15542](https://github.com/actions/runner-images/issues/15542)
  is related only: it is about the I/O and CPU of Defender's updates. Its maintainers say Defender
  updates itself on a live runner, a platform update included
  ([comment](https://github.com/actions/runner-images/issues/15542#issuecomment-7766876162)), and
  they do not name this failure.
