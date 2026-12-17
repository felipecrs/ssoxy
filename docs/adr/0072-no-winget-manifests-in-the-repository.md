# ADR 0072: The repository keeps no copy of the winget manifests

Status: accepted (2026-12-16).

## Context

From 2026-12-09, `packaging/winget/` held the three manifests of the latest release, with
`packaging/refresh-winget.sh` and the mise task `winget:refresh` to point them at a new one. The
idea was a reviewable source for the package's pull request to
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs).

## Evidence

- **It cost a pull request a release.** Eight pull requests in five days only moved the copy:
  [#262](https://github.com/felipecrs/ssoxy/pull/262), #267, #280, #288, #295, #306, #322 and the
  closed #323. Each one changed nine lines of the same three files (the version, the date, two URLs and
  two hashes).
- **Nothing read it.** `git grep -i winget -- .github crates xtask e2e` found no hit: no workflow,
  test or task used the copy, except the mise task that rewrote it.
- **It was not the source of the pull request.** The first version, 0.12.3
  ([winget-pkgs#505636](https://github.com/microsoft/winget-pkgs/pull/505636)), carries its own
  manifests, committed to the branch `FelipeSantos.Ssoxy-0.12.2` of the maintainer's fork. By
  2026-12-16 the copy here was at 0.12.4, a version winget-pkgs had never seen.
- **The package is not live.** That pull request was open on 2026-12-16 and labelled
  `Validation-Executable-Error`, so the install page, which lists only what works
  ([AGENTS.md](../../AGENTS.md)), has no winget section.
- **Tools made for the job don't need a copy.** `wingetcreate update`, `komac update` and the
  `winget-releaser` action each take the previous manifest from winget-pkgs and write the new URL,
  hash and version themselves, then open the pull request
  ([wingetcreate](https://github.com/microsoft/winget-create/blob/main/doc/update.md),
  [Komac](https://github.com/russellbanks/Komac#readme),
  [winget-releaser](https://github.com/vedantmgoyal9/winget-releaser#readme)). All three are
  maintained (pushed on 2026-12-14, 2026-12-12 and 2026-10-13).

## Decision

Delete the manifests, the script and the task. What a later contributor can't get elsewhere stays in
[the winget section of `packaging/README.md`](../../packaging/README.md#winget): the package id, the
`InstallationMetadata` block with `--version` that an administrator can accept (a bare `ssoxy.exe`
exits with code 2, which is `Validation-Executable-Error`, and the validator ignored the block on
this package and on kjanat.actionlint), and which tool to send new versions with once the first one
is in.

## Consequences

- A release no longer needs a pull request for the winget copy, and `mise.toml` has one task fewer.
- Until the first version is accepted, the manifests live on the pull request's branch on the
  maintainer's fork. The copy at 0.12.4 stays in this repository's history, in
  [#322](https://github.com/felipecrs/ssoxy/pull/322), if that branch is ever deleted.
- The manifests are no longer validated here with `winget validate`. winget-pkgs' own pipeline does
  that for every pull request.
