# ADR 0088: Install channels: one-line scripts, crates.io and npm

Status: accepted (2026-12-19). Builds on [ADR 0072](0072-no-winget-manifests-in-the-repository.md),
which kept the install page to the ways that work today. [ADR 0035](0035-start-cmd-scripts-by-name.md)
and [AGENTS.md](../../AGENTS.md) have the docs call tools by name and avoid `npx` in examples; this
ADR is about how ssoxy itself is installed, a separate question.

## Context

Until now the install page offered mise 2026.9.16 or later with its `packslip:` backend, a Homebrew
tap that needs its URL, the per-platform archives, and `cargo install --git`. The winget package is
[microsoft/winget-pkgs#505636](https://github.com/microsoft/winget-pkgs/pull/505636), open on
2026-12-19. There was no one-line installer for any OS, and ssoxy was on neither crates.io nor npm.

The official MCP Registry lists a server through a package on npm, PyPI, NuGet, crates.io, an OCI
registry or an MCPB bundle, and checks an ownership marker in it
([package types](https://github.com/modelcontextprotocol/registry/blob/main/docs/modelcontextprotocol-io/package-types.mdx),
read 2026-12-19). `ssoxy web mcp` is the server to list.

## Evidence

- **The names are free** (2026-12-19, `curl` against each registry's API): `ssoxy` on crates.io,
  npm and PyPI all answered 404, and so did the ten crates it needs (`ssoxy-core`, `ssoxy-overlay`,
  `ssoxy-endpoint`, `ssoxy-cdp`, `ssoxy-extension`, `ssoxy-cookies`, `ssoxy-ui`, `ssoxy-capture`,
  `ssoxy-webtools`, `ssoxy-tui`), `@ssoxy/linux-x64`, `@ssoxy/win32-x64` and `ssoxy-linux-x64`. The
  `@ssoxy` scope itself can't be checked without an account: npmjs.com answers 403 to a script.
- **The registry accepts each type, with its own check.** npm: `mcpName` in `package.json`. PyPI and
  NuGet: `mcp-name:` in the README. crates.io: the same token, as visible text, since crates.io
  strips HTML comments. OCI: an image label. MCPB: a file on GitHub Releases and its SHA-256. For
  Rust, the registry says authors choose between crates.io (source, so a toolchain on the user's
  machine) and MCPB (a prebuilt binary, no toolchain).
- **A build from source is the slow way in.** The v0.16.0 release's six `build` jobs took 359 to 976
  seconds (run [50221735498](https://github.com/felipecrs/ssoxy/actions/runs/50221735498)), with
  BoringSSL compiled from source and CMake, a C++ compiler, `libclang` and, on Windows x86_64, NASM
  needed on the machine (the install page's note). A client that follows a `cargo` registry entry
  runs `cargo install ssoxy`, which does that on the user's machine.
- **Biome and esbuild ship a Rust or Go binary through npm without a toolchain.** Both put the
  binary in one package per platform with `os` and `cpu` fields, and list them as
  `optionalDependencies` of the package people install (`@biomejs/biome` 2.6.11 lists ten,
  `esbuild` 0.28.2 twenty-six, read from `registry.npmjs.org`). npm installs only the one that
  fits. Biome has no install script and sets `"libc": ["glibc"]` on its glibc Linux packages with
  separate `-musl` ones; esbuild keeps a `postinstall` that npm doesn't need to run for this to work.
- **The npm launcher costs about 40 ms.** On Windows 11 with Node 26.15.1, `ssoxy --version` took
  18 ms run directly and 60 ms through `bin/ssoxy.js` (mean of 30 runs each). Node alone took 38 ms.
  The launcher forwards SIGTERM and SIGHUP, which is how an MCP host stops a server, and exits with
  the program's code or signal (tested on Linux with a program that waits). It does not forward
  SIGINT: a terminal's Ctrl-C reaches the program on its own, and a second one, or on Windows a
  hard stop, would cut its handling short. A SIGINT sent to the launcher alone is lost.
- **The release archives need no change.** Their names carry no version, and each holds `ssoxy` at
  its root (and `Inter-LICENSE.txt`). `cargo binstall --manifest-path … --dry-run` found and
  downloaded the v0.16.0 archive for `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`,
  `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` from the `[package.metadata.binstall]`
  block, and a real install to a temporary root ran `ssoxy --version`.
- **The workspace builds from its packages once three files are inside their crates.** In the
  unpacked packages, the `include_str!` of `ssoxy-webtools` (the docs pages, `SKILL.md`, the icon)
  named files that the package doesn't hold, and so did `ssoxy-tui`'s (`schema/config.schema.json`).
  No other crate embeds a file from outside itself, except in tests. After the change, with the release
  workflow's stamp applied (version 0.16.1, in a copy of the tree), all eleven crates built from
  their `.crate` files on Windows, `cargo package` exiting 0. The packages are 9 KiB to 3.7 MiB,
  under crates.io's 10 MiB limit.

## Decision

**One-line installers.** `site/public/install.sh` (POSIX `sh`, Linux and macOS) and
`site/public/install.ps1` (Windows PowerShell 5.1 and 7) are served from the docs site. Each
resolves the latest release once (or takes `SSOXY_VERSION`), downloads the archive for the platform
and `SHA256SUMS`, and compares them. If `packslip` runs, it verifies the release's signed packslip
against this repository's pinned fingerprint and checks that the version it signs is the tag being
installed, since a signed older release's files under a newer tag would otherwise pass; else if a
recent `gh` is signed in, it verifies the build-provenance attestation, from this repository's
`ci.yaml` and the tag's ref. A failing check stops the install; no tool means a line saying that
part was not checked. The script installs for the user (`~/.local/bin`, or
`%LOCALAPPDATA%\Programs\ssoxy`), says how to put the folder on `PATH` and changes nothing else, and
runs nothing but the download tools and the checks. It does not run the program it installed.
The fingerprint is in the scripts and in SECURITY.md, and a test fails when they differ.

**crates.io.** The `ssoxy` crate gets a README, a `homepage` and a
`[package.metadata.binstall]` block that points `cargo binstall` at the release archives, so
`cargo binstall ssoxy` downloads the release's binary and `cargo install ssoxy` builds it. The
workspace's crates name each other through the root manifest's `[workspace.dependencies]`, one
`version = "=<the release>"` pin each, which the release job stamps as it stamps the workspace
version (a test fails on a path left in a crate's `[dependencies]`), and the files outside `ssoxy-webtools` and `ssoxy-tui` are
copied into a `vendored/` folder in each, which `build.rs` takes in place of the originals when
the repository's root isn't there, and a test keeps equal to them. The `crates-io` job of the release
workflow publishes them (see *Publishing from the release*).

**npm.** `packaging/npm/` builds, from the release's archives, one `ssoxy` package with a launcher
script and `mcpName: io.github.felipecrs/ssoxy`, and six `@ssoxy/<os>-<cpu>` packages that each
carry one build and `optionalDependencies`-pin to the release's version, as Biome does. The Linux
packages say `"libc": ["glibc"]`, so a musl system gets no package and the launcher says where else
to install ssoxy. `packaging/mcp-registry/server.json` is the registry entry, which starts
`ssoxy web mcp` through `npx`. The `npm` and `mcp-registry` jobs publish them (next).

**Publishing from the release.** Three jobs follow the release job: `crates-io`, `npm` and
`mcp-registry`, with a fourth, `crates-package`, that builds the crates first. None holds a token. Each proves the workflow's identity with OIDC: crates.io's and
npm's trusted publishing, and the registry's `github-oidc` login, which proves the namespace
`io.github.felipecrs/`. A job that can trade that identity for a token must not compile anything,
since a dependency's build script could ask for the token too, so the crates are built and checked by
a job of their own, `crates-package`, with no `id-token`, and `crates-io` only uploads them
(`cargo publish --no-verify`). `crates-package` also runs on a manual run of the workflow, with a
throwaway version, so the crates are checked on Linux before a tag. The npm job builds its packages
from the release's archives, after the checksums and the attestations (pinned to this workflow and
the tag, as `install.sh` pins them), and npm adds a provenance. `crates-package` and `crates-io` run
the same stamp as the build job, now one script (`.github/stamp-version.sh`), so the published crates
carry the extension's version that the binaries do. A job runs only while its repository variable (`PUBLISH_CRATES`, `PUBLISH_NPM`,
`PUBLISH_MCP_REGISTRY`) is `true`, in an environment that admits only release tags, and skips what
is already published, so a run again after a failure finishes the rest. `packaging/README.md` has the
one-time setup. Each npm trusted publisher is created with `--allow-publish`, so the job publishes
at once.

**Not chosen.**

- *A long-lived token in a secret*, for crates.io and npm. A leaked token publishes anything until
  someone revokes it, and the owner has to rotate it; a trusted publisher's token lasts minutes and
  works only from this workflow, in that environment.
- *npm's `--allow-stage-publish` alone*, where the job stages each package and the owner approves it
  with 2FA. Safer if the workflow were hijacked, but every release then waits for the owner, and `ssoxy`
  can't be installed until all seven packages are approved. It can replace `--allow-publish` per
  package later, with no change to the job beyond `npm stage publish`.
- *Only the `cargo` registry entry.* It makes every MCP client compile ssoxy, for the 6 to 16
  minutes above, and needs a toolchain it may not have. The crates.io package stays for
  `cargo binstall` and for people who build from source, and carries the `mcp-name:` marker so that
  listing it later needs no change.
- *An MCPB bundle.* It is one bundle per platform, each with its own hash in `server.json`, for
  hosts that open `.mcpb` files. The registry lists one file per package entry; the npm packages
  let one entry serve every platform.
- *A container image.* ssoxy reads the session of a browser on the user's machine and registers a
  native-messaging host with it; a container has neither.
- *One npm package that downloads the binary in a `postinstall` script.* It fails under
  `--ignore-scripts` and runs code at install time. The platform packages need no script.
- *Replacing the launcher with the program at install time*, as esbuild does, to save the 40 ms:
  that needs the install script above.
- *One source for the docs pages the skill carries.* Moving them into `crates/webtools/` would make
  the `vendored/` copies unnecessary, but AGENTS.md puts user docs in `site/src/content/docs/`, and
  the site's pages would then have to read from a crate. A symlink from the crate into `site/` is
  checked out as a text file by git on Windows unless the developer enables symlinks. The copies
  cost about 2,000 lines and two sync tests.

## Consequences

- The install page lists the one-liners first, then Cargo and npm, which have the release a few
  minutes after it ships.
- `ssoxy setup` registers the path of the program that ran it with the browser (`current_exe`,
  `crates/extension/src/install.rs`), so it belongs to an install that stays put: `npm install -g
  ssoxy`, or any other channel. Through `npx`, that path is in npm's cache, which npm may delete.
  The npm package's README says so. Not tested: it follows from the code.
- A new release target must be added to the build matrix, to `packaging/npm/build.mjs`, and to the
  scripts; `crates/ssoxy/tests/install_channels.rs` fails when the lists differ.
- Editing a docs page that the skill carries, `skills/ssoxy-connect/SKILL.md`, the icon or the
  config schema leaves a stale copy in `vendored/` until the test that names the command is run.
  In a checkout the build embeds the originals, so a binary is never built from a stale copy.
- The install scripts are run by CI on Linux, macOS and Windows, against v0.16.0 and with the job's
  `gh` token, so the unpack, checksum and provenance paths are exercised there. That step needs
  v0.16.0's assets to stay on the releases page, and a `gh` that has `--source-ref`.
- A new crate or npm package can't start with a trusted publisher: each registry needs the package
  to exist, so its first version is published by hand with a token, and then its trusted publisher is
  added (`packaging/README.md`). crates.io also takes only five new crates at once, then one every 10
  minutes, which is why the first release took an hour for the last six.
- The three publishing jobs can't be run as a dry run: a publish is the only test. The first tag after
  the setup is their first run, and each is written to be run again after a failure. What can run
  without publishing, the crates' packaging, runs on a manual run of the workflow. The release job
  does not wait for `crates-package`: a tag whose crates don't package still gets its release and
  the other channels, and only `crates-io` is skipped.
- 0.17.0, the release published by hand, stamped the crates' versions but not the extension's, so its
  crates embed extension version 0.0.1, which `update_to` takes for a development build and never
  asks to update. A `cargo install` build that sets up the unpacked extension gets one that reports
  0.0.1, so it is never told it is old. A crates.io version can't be replaced, so the next release
  fixes it.
- `cargo install ssoxy` builds with Cargo's default settings, not the release's: neither the
  workspace's `[profile.release]` (size-optimized, `panic = "abort"`) nor `.cargo/config.toml`
  (the static C runtime and an 8 MB stack on Windows) reaches a crate built from crates.io. The
  crate's README says to use `cargo binstall` for the release's binary. The registry's build of 0.17.0
  started on Windows 11 and printed its version (2026-12-21); it needs Rust 1.100 or later, which
  the crates don't declare as `rust-version`. It is untested on Linux and macOS.
- No macOS machine was at hand: the macOS branches of `install.sh` were shellchecked and read, and
  CI's macOS runner (Apple silicon) runs the script. The Rosetta detection, for an x86_64 shell on
  that hardware, is only read.
