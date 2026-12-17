# ADR 0073: A master push builds the release targets only when the build changed

Status: accepted (2026-12-17).

## Context

A release tag builds all six targets, and master's run of the same commit built the same six on every
push. GitHub runs 5 macOS jobs at a time for the account
([limits](https://docs.github.com/en/actions/reference/limits)), and a tag run's two macOS builds
queue behind master's macOS jobs when the tag goes on the commit right after its merge, as the release
docs now say. v0.12.7 was tagged right after its merge: its two macOS builds waited 36.5 and 39.1
minutes. Of the 16 releases before it, the longest macOS wait was 4.8 minutes (v0.8.0), and when each
tag run started, no macOS job of any other run was going, since the docs then said to wait for
master's CI.

A tag run could skip its builds if master's were the same files. They are not. The tag's build job
stamps the tag's version into every `Cargo.toml` and `Cargo.lock` and into the extension's
`manifest.json` before it compiles, and a master build keeps `0.0.0-development` and `0.0.1`. That
version is compiled into the binary: `env!("CARGO_PKG_VERSION")` is in `--version`, the MCP server's
`serverInfo`, the extension protocol's `VERSION`, the check report, the hook, the schema and the
dashboard, and `install.rs` embeds the manifest with `include_str!`. A master binary shipped as
v0.12.8 would say it is 0.0.0-development to the extension and to every MCP host. Nothing else in a
tag run repeats master's work: the extension zip, packslip and release run only on tags, and `tested`
only waits.

Whether master's macOS builds earn their slots, from 106 runs of each between 2026-12-02 and
2026-12-16 (`ci.yaml`, every attempt):

| macOS job | Runs | Failed | Also failed on another OS | macOS only, never passed on that commit | macOS only, passed later on that commit |
|---|---|---|---|---|---|
| `build` aarch64 | 106 | 1 | 1 | 0 | 0 |
| `build` x86_64 | 106 | 1 | 1 | 0 | 0 |
| `e2e-store` (macOS leg) | 84 | 1 | 1 | 0 | 0 |
| `ci` (macOS) | 140 | 42 | 11 | 22 | 9 |
| `e2e-macos` (no job of another OS to compare) | 102 | 12 | | 10 | 2 |

The macOS builds caught nothing that the other targets did not. `ci` (macOS) compiles the same code for
aarch64, in the debug profile, and caught the macOS-only failures. The builds exist for dependencies
and build settings, which the `changes` job already detects for pull requests: 78 of the 186 master
commits since 2026-12-02 (42%) touch `Cargo.toml`, `Cargo.lock`, `build.rs`, `.cargo/`, `mise.toml`,
`.mbx.toml` or `ci.yaml`.

## Decision

The `build` job runs on a tag, on a manual run, and wherever `changes` says the build changed: on a
pull request, and on a master push, against the last master commit whose run passed. So a build that
fails on master runs again on the next push until one passes, as the e2e suites do. A master push that
changes none of those files skips it.

## Consequences

- A master push without those changes uses 15.2 macOS job-minutes less (the medians of the aarch64 and
  x86_64 builds, 8.0 and 7.2) and two of the five macOS slots stay free for a tag pushed after it:
  master's run still has `ci`, and `e2e-macos` and `e2e-store` when their paths changed. That is 108 of
  the 186 commits since 2026-12-02. A release commit that does change the build still overlaps.
- A break that only the release profile shows on macOS (LTO, the linker, the x86_64 cross build, the
  signature) in a commit that changed no build file is found by the tag's build, not by master's run.
  The cost is a release that fails and a new tag. No such failure showed in the 106 runs above.
- The binary size a pull request is compared with (ADR 0057) is the last master build that ran, which
  can lag by the commits since a build file changed.

## Not changed

- The macOS legs of `e2e-store` and the PR builds. Their failures in the table are shared with other
  targets, which says they are stable, not that they are redundant: a macOS-only break of the store
  entries or the cross build has no other job to show it. Moving them to master would save 6.0
  macOS job-minutes on the 40 of 65 pull request runs that run `e2e-store`, and 19.8 on the 38 that
  run the builds (10.7 and 9.1), and leave a macOS-only break to master. That is the owner's call.
- A larger macOS concurrency limit is a GitHub Support request, not something a workflow can do.
