# ADR 0071: The e2e Windows VM floats Chrome and pins its image

Status: accepted (2026-12-17), in [#338](https://github.com/felipecrs/ssoxy/pull/338). Reverses the
Chrome pin of commit 841e2bfa. See [e2e tests](../e2e-tests.md).

## Context

The Windows VM suite bakes Google's enterprise MSI into its image. Commit 841e2bfa pinned the MSI's
SHA-256, so that "a silent Chrome rollforward fails the image build loudly instead of changing what
the read runs against". The URL (`dl.google.com/dl/chrome/install/googlechromestandaloneenterprise64.msi`)
always serves the latest stable Chrome and has no versioned form, so the pin was wrong from the day of
every release, and each release failed the `e2e-windows-vm / vm` job on every pull request and on
master until a person edited two constants (#15, #195, #337). A red master run also blocks a release
tag, whose `tested` job needs it.

The owner asked for the pins to update by themselves, with Renovate or similar, and to merge by
themselves.

## Decision

**Chrome floats.** The constants for its version and hash are gone, and `e2e/logon.ps1` writes the
version it ran against as the first line of the run's `tests.log`. No other suite pins Chrome: the
macOS jobs use the runner's current one, and the GNOME desktop image installs
`google-chrome-stable_current`. A Chrome that breaks the capture method now fails the next run, which
is the signal the pin only delayed.

**The MSI's signature is checked, in place of the hash.** `e2e/logon.ps1` runs `Get-AuthenticodeSignature`
on the MSI before installing it, and the image build stops, saying what it found, unless the status
is `Valid` and the signer is Google LLC. That covers the publisher and that the file was not altered
since it was signed. It does not pin a version, so a Chrome release can still change behavior. The
xtask prints the status, its message and the signer on every image build.

**The dockur image stays pinned** by tag and digest, since a registry versions it and Renovate can
follow it. A custom manager in `renovate.json` reads the constant, and the PR it opens runs on any
day, alone, and merges itself once `required-checks-passed` is green, which includes the VM suite
booting the new image.

## Evidence

- No source gives the MSI's hash before a bump has to merge. Checked on 2026-12-16 and 17: the MSI's
  headers (`Last-Modified`, `ETag`, `Content-Length`, no hash), Chrome's version history and
  chromiumdash (versions only), and Google's Omaha update check (the version of a staged-rollout
  cohort and the hash of a 543 MB `.crx3`, which is another file). The winget-pkgs manifest for
  `Google.Chrome` does hold the MSI's hash for this URL, but it was committed on 2026-12-16 at 19:47
  UTC for an MSI last modified on 2026-12-15 at 21:53 UTC. Any source that follows the URL lags it,
  and a bump needs the VM job, 20 to 30 minutes, after that.
- In the 1,287 `ci.yaml` runs from 2026-11-30 to 2026-12-16 the VM job failed 12 times, and 9 of
  those were the hash check, three on Renovate's weekly pull request. The pin was wrong for about 26
  hours after the latest MSI.
- The three bumps changed only the two constants (and one doc line, in #337). The pin never caught a
  Chrome that broke the capture method.
- CI builds the image from scratch on every run, so the pin kept no cached image stable.

## Consequences

- A developer's cached image keeps the Chrome it was built with until the cache folder is deleted.
  Each image build downloads the current MSI, and nothing caches it.
- A Chrome release that breaks the capture method turns the next VM run red on whatever change runs
  it, not on a bump. The version in `tests.log` says which Chrome that was.
- If the pin is wanted back, a scheduled workflow has to download the MSI, hash it and open the pull
  request with a personal access token or a GitHub App token: a pull request opened with the default
  `GITHUB_TOKEN` starts no workflow, so `required-checks-passed` would never run. It would still
  leave a red window at each release.
- Not covered by Renovate, on purpose: the Agent Plugins schema version (no registry), the vendored
  Inter font subsets, and the unpinned installs of Chrome, Brave and Claude Code.
