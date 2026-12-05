---
title: Install
description: Install ssoxy with mise or Cargo, on Linux, macOS or Windows.
sidebar:
  order: 1
---

ssoxy is one binary, `ssoxy`. Install it with [mise](https://mise.jdx.dev) (2026.9.16 or later):

```sh
mise use -g packslip:github.com/felipecrs/ssoxy
```

Then [set up the browser extension](/getting-started/extension/), which the default method uses.

## How mise checks the download

mise installs through its [packslip backend](https://mise.jdx.dev/dev-tools/backends/packslip.html).
Every release publishes a signed [packslip](https://packslip.dev): a manifest of its builds, signed
by the repository's release workflow. Before installing, mise checks that signature against the
repository, picks the build for your OS and architecture, and checks the download's digest.

`latest` skips a release for its first 24 hours (mise's `minimum_release_age`). To install a newer
one sooner, name its version:

```sh
mise use -g packslip:github.com/felipecrs/ssoxy@X.Y.Z
```

Each archive also ships a build-provenance attestation, and each release a `SHA256SUMS` file. To
verify a download by hand, see
[Release integrity](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#release-integrity).

## Platforms

Each release has builds for:

| OS | Architectures | Notes |
|----|---------------|-------|
| Linux | x86_64, aarch64 | glibc 2.28 or later: Debian 10, RHEL 8, Ubuntu 20.04 and newer |
| macOS | Apple silicon, Intel | Not notarized (below) |
| Windows | x86_64, ARM64 | ARM64 from v0.7.0 |

The macOS builds aren't notarized, so Gatekeeper blocks them when they come from a browser
download. mise's downloads don't carry that quarantine flag. For a browser download, see
[Downloads and Gatekeeper](/guides/company-machines/#downloads-and-gatekeeper).

## From source

```sh
cargo install --locked --git https://github.com/felipecrs/ssoxy ssoxy
```

:::note[Windows ARM64]
The `aws-lc-sys` crate also needs `clang-cl`
([aws-lc-rs's Windows requirements](https://aws.github.io/aws-lc-rs/requirements/windows.html)):
the "C++ Clang Compiler for Windows" component of Visual Studio Build Tools, or LLVM's installer
with `C:\Program Files\LLVM\bin` on `PATH`, which is where CI's ARM64 builds find it.
:::

## Upgrading from per-method binaries

Releases before the single binary shipped one binary per method, each its own packslip project
under `github.com/felipecrs/ssoxy/`. Remove those with `mise unuse -g`, and run
`ssoxy install --browser <browser>` again for each browser that has the extension, so the browser
starts `ssoxy`.

## On a company machine

No administrator rights, managed browsers, security software or a proxy? See
[Company machines](/guides/company-machines/).
