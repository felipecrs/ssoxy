# ADR 0073: A master push builds the release targets only when the build changed

Status: accepted (2026-12-17).

## Context

A release tag builds all six targets, and master's run of the same commit built the same six on every
push. GitHub runs 5 macOS jobs at a time for the account
([limits](https://docs.github.com/en/actions/reference/limits)), and everything that needs a macOS
runner shares them: master pushes, pull requests, manual runs and tags.

v0.12.7 was tagged right after its merge, and its two macOS builds waited 36.5 and 39.1 minutes. For
the releases tagged from 2026-12-03 until then, the longest macOS wait was 4.8 minutes (v0.8.0). When
the tag run was created (2026-12-16 23:59:55 UTC), all five slots were held by the pull request that
was open then (three probe shards, its `build` and its `ci`), not by master. Master's own macOS builds
started at 00:33 and 00:36, about when the tag's did, and GitHub does not start queued jobs in the
order they were created. This change would not have helped that release: the commits since master's
last passing run changed `Cargo.lock`, so master would still have built. It takes some of master's
load off the macOS runners in general; it does not promise a tag a free slot.

A tag run could skip its builds if master's were the same files. They are not. The tag's build job
stamps the tag's version into every `Cargo.toml` and `Cargo.lock` and into the extension's
`manifest.json` before it compiles, and a master build keeps `0.0.0-development` and `0.0.1`. That
version is compiled into the binary: `env!("CARGO_PKG_VERSION")` is in `--version`, the MCP server's
`serverInfo`, the extension protocol's `VERSION`, the check report, the hook, the schema and the
dashboard, and `install.rs` embeds the manifest with `include_str!`. A master binary shipped as
v0.12.8 would say it is 0.0.0-development to the extension and to every MCP host. Besides the two
`deny` jobs (about 30 seconds on Linux), nothing else in a tag run repeats master's work: the extension
zip, packslip and release run only on tags, and `tested` only waits.

## Evidence

Every `ci.yaml` run created from 2026-12-03 to 2026-12-16, each job counted once (a re-run lists the
jobs it carried over again). The script that produces every number below is in the description of the
pull request that added this ADR (#336).

Where the macOS minutes went, 19,538 job-minutes including jobs that were cancelled (jobs run in
brackets):

| macOS job | master push | pull request | manual run or tag |
|---|---|---|---|
| `build` (both targets) | 2,164 (284) | 3,056 (436) | 737 (136) |
| `ci` | 2,307 (190) | 6,664 (687) | 478 (64) |
| `e2e-macos` | 726 (105) | 1,450 (244) | 0 |
| `e2e-store` (macOS leg) | 534 (93) | 1,423 (244) | 0 |

Whether master's builds earn their slots, counting the jobs that finished as a success or a failure. A
failure is "shared" when the same job on another OS failed in the same attempt, and "alone" when it
did not:

| Job | Jobs | Failed | Shared | Alone, never passed on that commit | Alone, passed later on that commit |
|---|---|---|---|---|---|
| `build` aarch64-apple-darwin | 374 | 2 | 1 | 1 | 0 |
| `build` x86_64-apple-darwin | 373 | 2 | 1 | 1 | 0 |
| `ci` (macOS) | 796 | 120 | 41 | 60 | 19 |
| `e2e-store` (macOS leg) | 291 | 9 | 2 | 6 | 1 |
| `e2e-macos` (no job of another OS to compare) | 315 | 17 | | 13 | 4 |

Each macOS build failed in two runs, both pull requests. One was a Renovate bump that failed every
job. In the other (2026-12-05) the macOS builds failed together with `ci` on Linux, `ci` on macOS and
`e2e-macos`, so no other job was needed to see it. On master pushes none of the six targets' builds
failed in 141 jobs each. `ci` (macOS) compiles the same code for aarch64 in the debug profile and
caught the macOS-only failures. The builds exist for dependencies and build settings, which the
`changes` job already detects for pull requests.

## Decision

The `build` job runs on a tag, on a manual run, and wherever `changes` says the build changed: on a
pull request, and on a master push, against the last master commit whose run passed. So a build that
fails on master runs again on the next push until one passes, as the e2e suites do. A master push that
changes none of those files skips it, for all six targets: none of them failed on master in the window,
and a manual run (`workflow_dispatch`) builds every target when someone wants to check before tagging.

## Consequences

- Master only started building on every push on 2026-12-05. Of the 139 master pushes since that built
  a macOS target, the filter's own rule (compare with the last master push whose run had passed when
  the push arrived) skips the build on 52 and runs it on 87. The 52 would have saved 861 macOS
  job-minutes, 4.4% of the window's 19,538 (16.6 each). It also skips the Linux and Windows builds,
  which sit on larger limits.
- A break that only the release profile shows (LTO, the linker, the x86_64 cross build, the glibc 2.28
  symbol check, the signature) in a commit that changed no build file is found by the tag's build, not
  by master's run. The cost is a release that fails and a new tag. No such failure showed in the 846
  master build jobs above.
- The binary size a pull request is compared with (ADR 0057) is the last master build that ran, which
  can lag by the commits since a build file changed.

## Not changed

The macOS legs of `e2e-store`, the pull request builds and everything else that runs on macOS. A
macOS-only break of the store entries or the cross build has no other job to show it, so moving them
to master would leave that break to master. Pull requests use most of the macOS minutes (12,593 of
19,538): the pull request builds (3,056) or the `e2e-store` leg (1,423) would each save more than the
filter, and a larger limit would help a tag more than any of them. That is a GitHub Support request,
not something a workflow can do. Whether to move any of these to master only is not decided here.
