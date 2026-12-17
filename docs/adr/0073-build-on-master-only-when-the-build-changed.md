# ADR 0073: A master push builds the release targets only when the build changed

Status: accepted (2026-12-17).

## Context

A release tag builds all six targets, and master's run of the same commit built the same six on every
push. GitHub runs 5 macOS jobs at a time for the account
([limits](https://docs.github.com/en/actions/reference/limits)), and everything that needs a macOS
runner shares them: master pushes, pull requests, manual runs and tags.

v0.12.7 was tagged right after its merge, and its two macOS builds waited 36.5 and 39.1 minutes. Of the
16 releases before it, the longest macOS wait was 4.8 minutes (v0.8.0). When the tag run was created, all
five slots were held by the pull request that was open then (three `flake-probe` shards, its `build`
and its `ci`), not by master: master's own macOS builds started at 00:33 and 00:36, about when the
tag's did. Skipping master's builds would have cut about 5 minutes of that wait. The rest was queueing
behind pull request jobs and probes, which this change does not touch, and GitHub does not start queued
jobs in the order they were created. This ADR takes master's share off the runners; it does not
promise a tag a free slot.

A tag run could skip its builds if master's were the same files. They are not. The tag's build job
stamps the tag's version into every `Cargo.toml` and `Cargo.lock` and into the extension's
`manifest.json` before it compiles, and a master build keeps `0.0.0-development` and `0.0.1`. That
version is compiled into the binary: `env!("CARGO_PKG_VERSION")` is in `--version`, the MCP server's
`serverInfo`, the extension protocol's `VERSION`, the check report, the hook, the schema and the
dashboard, and `install.rs` embeds the manifest with `include_str!`. A master binary shipped as
v0.12.8 would say it is 0.0.0-development to the extension and to every MCP host. Nothing else in a
tag run repeats master's work: the extension zip, packslip and release run only on tags, and `tested`
only waits.

## Evidence

Every `ci.yaml` run created from 2026-12-03 to 2026-12-16 (949 runs, every attempt of every job that
finished as success or failure), counted from the Actions API. The script is in the pull request that
added this ADR (#336).

Where the macOS minutes went (job-minutes, jobs run in brackets):

| macOS job | master push | pull request | manual run or tag |
|---|---|---|---|
| `build` (both targets) | 2,314 (300) | 2,615 (375) | 859 (148) |
| `ci` | 2,428 (198) | 5,998 (573) | 490 (66) |
| `e2e-macos` | 807 (114) | 1,396 (232) | 0 |
| `e2e-store` (macOS leg) | 562 (97) | 1,205 (219) | 0 |

Whether master's builds earn their slots. A failure is "shared" when a job of another OS failed in the
same attempt, and "alone" when none did:

| Job | Runs | Failed | Shared | Alone, never passed on that commit | Alone, passed later on that commit |
|---|---|---|---|---|---|
| `build` aarch64-apple-darwin | 412 | 2 | 1 | 1 | 0 |
| `build` x86_64-apple-darwin | 411 | 2 | 1 | 1 | 0 |
| `ci` (macOS) | 837 | 121 | 42 | 60 | 19 |
| `e2e-store` (macOS leg) | 316 | 9 | 2 | 6 | 1 |
| `e2e-macos` (no job of another OS to compare) | 346 | 17 | | 13 | 4 |

The macOS builds failed in two runs, both pull requests. One was a Renovate bump that failed every job.
In the other (2026-12-05) the macOS builds failed together with `ci` on Linux, `ci` on macOS and
`e2e-macos`, so no other job was needed to see it. Master pushes: 150 runs of each macOS build, 151 of
each of the other four, and none failed. `ci` (macOS) compiles the same code for aarch64 in the debug
profile and caught the macOS-only failures. The builds exist for dependencies and build settings,
which the `changes` job already detects for pull requests: 79 of the 187 master commits in the window
(42%) touch `Cargo.toml`, `Cargo.lock`, `build.rs`, `.cargo/`, `mise.toml`, `.mbx.toml`, a
`rust-toolchain` file or `ci.yaml`.

## Decision

The `build` job runs on a tag, on a manual run, and wherever `changes` says the build changed: on a
pull request, and on a master push, against the last master commit whose run passed. So a build that
fails on master runs again on the next push until one passes, as the e2e suites do. A master push that
changes none of those files skips it, for all six targets: none of them failed on master in the window,
and a manual run (`workflow_dispatch`) builds every target when someone wants to check before tagging.

## Consequences

- A master push without those changes saves 14.0 macOS job-minutes at the medians (7.4 for aarch64 and
  6.6 for x86_64): 108 of the 187 commits in the window, about 1,500 of its 18,700 macOS job-minutes
  (8%). It also skips the Linux and Windows builds, which sit on larger limits.
- A break that only the release profile shows (LTO, the linker, the x86_64 cross build, the glibc 2.28
  symbol check, the signature) in a commit that changed no build file is found by the tag's build, not
  by master's run. The cost is a release that fails and a new tag. No such failure showed in the 300
  master builds above.
- The binary size a pull request is compared with (ADR 0057) is the last master build that ran, which
  can lag by the commits since a build file changed.

## Not changed

The macOS legs of `e2e-store`, the pull request builds and everything else that runs on macOS. A
macOS-only break of the store entries or the cross build has no other job to show it, so moving them
to master would leave that break to master. Pull requests use most of the macOS minutes (11,200 of
18,700), so a larger limit would help a tag more than any of these. That is a GitHub Support request,
not something a workflow can do. Whether to move any of these to master only is not decided here.
