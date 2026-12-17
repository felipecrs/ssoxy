# ADR 0070: CI runs a failed test again before it fails the job

Status: accepted (2026-12-16).

## Context

A failed test in the `ci` job cost a whole job: the maintainer re-ran it, 3 to 27 minutes of
runner time again, and waited. From 2026-12-09 to 2026-12-16 (428 runs of `ci.yaml`) 25 `ci` jobs
failed in a test step and were then re-run. 16 of them passed on the re-run, on the same commit. Of
those, 3 were the quiet client's fingerprint test (`chrome_and_the_quiet_client_send_the_same_connection`),
which a runner image with another Chrome decides, so a retry on the same runner changes nothing. The
other 13 each failed in one test and passed alone on the re-run: `a_click_lands_in_a_frame_from_another_site`,
`run_gets_the_cookies_from_the_extension_in_chrome`, a popup test, a unit test. The other 9 failed
again, which is a real failure.

Most of the 13 are real-browser tests on a slow runner. On macOS the file `extension/tests/act.rs`
took 54 to 83 s in the 10 passing jobs checked (median 65 s), and 94 s and 141 s in the two failing
ones that named `a_click_lands_in_a_frame_from_another_site`, where the extension gives a script in
a tab 10 s (`RUN_MS`). The first causes found were fixed in the tests (#255, #271): re-runs of the
`ci` job fell from 6.7 a day before #255 merged to 2.3 a day after it, and 1.6 a day without the
fingerprint test. What is left looks like runner load, not a wait that is too short.

## Decision

The `ci` job runs its tests with [cargo-nextest](https://nexte.st) and the `ci` profile of
`.config/nextest.toml`: a test that fails runs again, twice at most, before the job fails. A test
that then passes is reported as flaky, with the output of each failed try in the log. A test that
fails every try fails the job. `mise run test` runs nextest with the default profile, which retries
nothing, so a developer sees a flaky test as before.

nextest runs each test in its own process, and at most as many at once as the runner has cores. That
is the load the extension tests already ran at under `cargo test` (a semaphore in `act.rs` held
them to one browser per core), now across binaries too.

The two `late_policy` tests are their own `main` (the fake browser is the test binary). They answer
nextest's `--list` as a single test.

## Not changed

- The policy steps, Firefox's step and the e2e suites keep running as they did. The first two run
  one test or a few and read their output; the e2e suites drive a desktop, where a repeat of a
  failed case could act on a desktop that the first try left changed.
- No assertion in a test was loosened to make this work. The popup tests' wait for the page grew
  from 10 s to a minute, as long as the other browser tests wait.

## Consequences

- A test that fails every try costs two more runs of itself. Locally, three tests that failed on a
  missing `node` took 1.4 to 2.1 s each and added 4.7 s to the run; a real break that fails many slow
  browser tests costs up to three times their wall time, within the job's 45 minutes.
- nextest runs the tests of different binaries at the same time, where `cargo test` ran the binaries
  one after another. `the_session_stays_on_its_hosts` lists the temp folder's browser profiles before
  and after and failed its first try in two fresh Linux runs, on a profile another test's browser had
  made. It now runs alone (`threads-required` in `.config/nextest.toml`). Any other test that reads a
  shared place such as the temp folder can fail the same way, and the retry covers it.
- A flaky test no longer fails a job, so nothing in a green job says it flaked except the `FLAKY`
  lines in the log. A test that flakes often is worth a fix, not a retry.
- The workspace has no doctests, which nextest doesn't run. `cargo test --doc` reports a new one.
