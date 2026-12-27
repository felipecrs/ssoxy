# Packaging

Templates and notes for installing ssoxy from a package manager. The install page lists only the ways
that work today. A section below that ends with what to add there is a channel that isn't live yet.
[ADR 0088](../docs/adr/0088-install-channels.md) has the reasons for the install scripts, crates.io
and npm.

## Install scripts

`site/public/install.sh` (Linux, macOS) and `site/public/install.ps1` (Windows) are served from the
docs site as `https://ssoxy.felipecrs.com/install.sh` and `/install.ps1`, and the install page's
first section runs them. They need nothing to be published: they resolve the latest release and read
its assets. Both carry the packslip signer fingerprint of SECURITY.md, and a test fails when the
three differ. If the release workflow's signing identity ever changes, change all three, and
mise's pin with it (`mise packslip pins --json`).

Tested on 2026-12-19 against v0.16.0, with `SSOXY_NO_OPEN=1`, installing into a throwaway folder:

- `install.sh` under dash in WSL (Ubuntu 26.04): no verifier, `packslip` on `PATH`, a signed-in `gh`
  (a stand-in that exits 0 and 1), a pinned older version, an unknown version, an unsafe version.
  Also with a curl stand-in that served a replaced archive: with its `SHA256SUMS` untouched, and with
  it rewritten to match. The first stops at the checksum, the second at `packslip verify`. And one
  that served v0.16.0's files as the latest release, v0.17.0: `packslip verify` passed, and the
  script stopped on the version it signs.
- `install.ps1` in PowerShell 7.7.1 and Windows PowerShell 5.1: no verifier, real `packslip` (7.7.1
  only), real authenticated `gh` (both, with its `--signer-workflow` and `--source-ref` checks), a running `ssoxy.exe` that is moved to `ssoxy.old.exe`, a second run while that
  one still runs (stops, leaves the program in place), and the same two replaced archives as above.
- `shellcheck -s sh` is clean, and CI runs it. CI also runs both scripts against v0.16.0 on its
  Linux, macOS and Windows runners (the first run of the macOS one is that PR's own CI).
- `packaging/test/install-sh.sh` runs `install.sh` against stand-ins for `curl`, `packslip` and `gh`,
  offline, and CI runs it on Linux and macOS: a changed archive, a failed check, a signature for
  another release, the pin and the flags `gh` is given. `install.ps1` has no such test.
- Not run by hand: macOS. Its runner is Apple silicon, so the Rosetta check
  (`sysctl -n hw.optional.arm64`, for an x86_64 shell on that hardware) was read, not run. Not run
  either: a musl system (Alpine), where the script stops with a message.

To try a change without touching your own install: `HOME=$(mktemp -d) sh site/public/install.sh`, or
`$env:SSOXY_INSTALL_DIR = "$env:TEMP\ssoxy-try"; Get-Content -Raw site\public\install.ps1 | iex`.

## Homebrew

`homebrew/ssoxy.rb.in` is the formula for the tap `felipecrs/tap` (the repository
[felipecrs/tap](https://github.com/felipecrs/tap)). The `homebrew-tap` job of
`.github/workflows/ci.yaml` fills in each release's version and SHA-256s and pushes the result to
`Formula/ssoxy.rb` in the tap, with a deploy key that can write to that one repository. The job runs
only while the repository variable `HOMEBREW_TAP` is `true`.

Setup, already done for `felipecrs/tap`:

1. The public repository `felipecrs/tap`, with the formula of the current release.
2. A deploy key with write access on that repository. Its private half is the secret
   `HOMEBREW_TAP_DEPLOY_KEY` of the environment `homebrew-tap` in this repository, which accepts only
   release tags. To rotate it, generate a new key pair (`ssh-keygen -t ed25519`), replace the deploy
   key and the secret, and delete the old key.
3. The repository variable `HOMEBREW_TAP` set to `true`.

The tap is not named `homebrew-tap`, so Homebrew can't find it on its own: users give the URL once.
The install page has the commands.

The template was tested with `brew style`, `brew audit`, `brew install` and `brew test` against the
v0.10.0 Linux x86_64 archive, and the live tap with `brew tap`, `brew install` and `brew test`. The
macOS and ARM branches follow the same shape but were not run.

## Agent plugins

`agent-plugins/` holds the text files of the plugin for Claude Code, GitHub Copilot and opencode
that [felipecrs/agent-plugins](https://github.com/felipecrs/agent-plugins) serves: its README, the
CI workflow it runs and the opencode entry point. `cargo xtask plugins [--version X.Y.Z] [OUT]`
(`mise run plugins:build`) writes the whole tree from them, `xtask/src/plugins.rs` and the `skills/`
folder, and a test in the `ssoxy` crate checks it. The `agent-plugins` job of
`.github/workflows/ci.yaml` pushes the tree to `master` of the repository on each release, with a deploy
key that can write to that one repository. The job runs only while the repository variable
`AGENT_PLUGINS` is `true`.

Setup, already done for `felipecrs/agent-plugins`:

1. The public repository `felipecrs/agent-plugins`, created with an initial commit on `master` (a
   README will do: the job checks out `master` and can't push the first commit to an empty
   repository). The job replaces everything in it but its history.
2. A deploy key with write access on that repository. Its private half is the secret
   `AGENT_PLUGINS_DEPLOY_KEY` of the environment `agent-plugins` in this repository, which accepts only
   release tags (`ssh-keygen -t ed25519`; rotate it as the tap's).
3. The repository variable `AGENT_PLUGINS` set to `true`.

## winget

This repository keeps no winget manifest ([ADR 0072](../docs/adr/0072-no-winget-manifests-in-the-repository.md)).
The package is `FelipeSantos.Ssoxy` (publisher "Felipe Santos"), a portable package from the Windows
zips: `InstallerType: zip`, `NestedInstallerType: portable`, `ssoxy.exe` with the alias `ssoxy`. Its
first version is [microsoft/winget-pkgs#505636](https://github.com/microsoft/winget-pkgs/pull/505636),
from the branch `FelipeSantos.Ssoxy-0.12.2` of the maintainer's fork, which holds the manifests. The
pull request has been moved to newer releases since it opened (0.12.2, 0.12.3, 0.12.7, then 0.17.0
on 2026-12-21) and is still waiting for a moderator, so the install page doesn't list winget yet. On 2026-12-21,
`winget install --manifest` of 0.17.0 (winget 1.30.320, Windows 11 x64) checked the hash, added the
`ssoxy` alias, and `ssoxy --version` printed 0.17.0 and exited with code 0. `winget uninstall` removed
the package and the alias. The arm64 zip was not installed.

winget-pkgs' validation runs `ssoxy.exe` with no argument after the install, and ssoxy prints its usage
and exits with code 2, so the first pull request got `Validation-Executable-Error`. The
[validation guide](https://github.com/microsoft/winget-pkgs/blob/master/doc/ValidationFailureGuide.md)
says to comment the argument to use, so that an administrator adds it as installation metadata. The
manifest of 0.12.3 has this block, added on 2026-12-14, and the label came back after the next
validation:

```yaml
InstallationMetadata:
  Files:
    - RelativeFilePath: ssoxy.exe
      FileType: launch
      InvocationParameter: --version
      DisplayName: ssoxy
```

A moderator removed the same label by hand from both kjanat.actionlint pull requests that hit it
([1.17.0](https://github.com/microsoft/winget-pkgs/pull/450659) and
[1.17.1](https://github.com/microsoft/winget-pkgs/pull/478458)), so expect to ask in the pull request
for a manual validation with `ssoxy.exe --version`.

The zip also holds `Inter-LICENSE.txt`, the notice of the overlay's font (SIL Open Font License). The
Homebrew formula installs it into the keg, and winget keeps it next to `ssoxy.exe` (checked on
2026-12-21 with 0.17.0).

Once the first version is in, send each new version with a tool made for it, which takes the
previous manifest from winget-pkgs and fills in the new URLs and hashes:
[`wingetcreate update`](https://github.com/microsoft/winget-create#readme),
[`komac update`](https://github.com/russellbanks/Komac#readme), or the
[`winget-releaser`](https://github.com/vedantmgoyal9/winget-releaser#readme) action in the release
workflow. All three need a classic token with `public_repo` for the pull request (the action also
asks for `workflow`), and a deploy key on the fork can push a branch but not open one. The action's
default `installers-regex` matches `.exe`, `.msi`, `.msix` and `.appx`, not ssoxy's `.zip` assets, so
set it (for example `windows-msvc\.zip$`). Check that the manifest a version sends still has the block
above. Then add this to the install page:

````md
## With winget

```powershell
winget install FelipeSantos.Ssoxy
```
````

## Publishing to crates.io, npm and the MCP Registry

The release workflow publishes to all three after the release job, each from a job of its own
(`crates-io`, `npm`, `mcp-registry`; a fourth, `crates-package`, builds the crates first) with no
token in the repository: the job proves the workflow's
identity with OIDC, and the registry accepts it as a trusted publisher
([ADR 0088](../docs/adr/0088-install-channels.md)). Each job runs only while a repository variable is
`true`, so a release before the setup below doesn't fail; each runs in an environment that admits only
release tags, as the `homebrew-tap` one does.

The setup, once:

1. The environments `crates-io`, `npm` and `mcp-registry` (Settings, Environments), each admitting only
   the tag pattern `v*`.
2. crates.io, for each of the eleven crates (Settings, Trusted Publishing, Add, GitHub): owner
   `felipecrs`, repository `ssoxy`, workflow `ci.yaml`, environment `crates-io`.
3. npm, for each of the seven packages, with the account's 2FA code each time:
   `npm trust github <package> --repo felipecrs/ssoxy --file ci.yaml --env npm --allow-publish`
   (`npm trust` needs npm 11.15 or later).
   A trusted publisher that doesn't complete a publish within two days after it is made expires
   ([npm's docs](https://docs.npmjs.com/trusted-publishers#trusted-publisher-configuration-expiry)),
   so do this just before the release that uses it. Afterwards, each package's Settings, Publishing
   access can be set to "Require two-factor authentication and disallow tokens".
4. The repository variables `PUBLISH_CRATES`, `PUBLISH_NPM` and `PUBLISH_MCP_REGISTRY` set to `true`.

The MCP Registry needs nothing besides the environment and the variable: the workflow's identity
proves the namespace `io.github.felipecrs/`.

`--allow-publish` lets the job publish at once, with a provenance. The alternative is
`--allow-stage-publish` alone, where the job stages each package and the owner approves it with 2FA
(`npm stage approve`): safer if the workflow were ever hijacked, but every release then waits for the
owner, and `ssoxy` can't be installed until all seven are approved.

A new crate or npm package can't start with a trusted publisher, since each registry needs the
package to exist: publish its first version by hand with a token, then add its trusted publisher.
That is how the first release went (0.17.0, on 2026-12-21): crates.io takes five new crates at once,
then one every 10 minutes ([its rate limits](https://crates.io/docs/rate-limits)), so the other six
took an hour, and the six `@ssoxy/<os>-<cpu>` packages took about 5 minutes to show at npm after
`npm publish` printed `+`. npm also lists a `0.0.0-stage` version on each package, "Temporary
package placeholder for staged publishing", which it creates on a first publish; `latest` is the
real version, so leave it.

None of the three jobs has run yet. Their steps were checked with `actionlint`, and what they do was
done by hand for 0.17.0; the first tag after the setup is their first run, which can't be a dry run.
The crates' packaging can: run the workflow by hand (`gh workflow run ci.yaml --ref <branch>`), and
`crates-package` builds the eleven crates on Linux with a throwaway version, with no credentials.

## crates.io and `cargo binstall`

`crates/ssoxy/Cargo.toml` has a `[package.metadata.binstall]` block that points `cargo binstall` at
the release archives, and the eleven crates of the workspace build from their packages: the files
that live outside `crates/` are copied into `crates/webtools/vendored/` and
`crates/tui/vendored/`, which `build.rs` uses only when the repository's root isn't there. Check what
would be published, without uploading, from a checkout of the release tag with its tags:

```sh
bash .github/stamp-version.sh 0.17.0   # the release workflow's stamp: versions, the pins on each other, the extension's
cargo package --locked --allow-dirty -p ssoxy-endpoint -p ssoxy-overlay -p ssoxy-core -p ssoxy-cdp \
  -p ssoxy-extension -p ssoxy-cookies -p ssoxy-ui -p ssoxy-capture -p ssoxy-webtools -p ssoxy-tui -p ssoxy
```

The `crates-package` and `crates-io` jobs run that stamp, which the `build` job runs too, so that
the crates carry what the binaries do (the extension's version is embedded in both; the 0.17.0
crates, published before the stamp was shared, embed 0.0.1, which ssoxy takes for a development
build). `crates-package` builds and checks the crates with `cargo package`, in a job that can't get a
token, since that compiles every dependency's build script. `crates-io` then trades the OIDC token
for a crates.io token, which lasts 30 minutes, and uploads the crates in dependency order with
`cargo publish --no-verify`, skipping any that are up already, so a run again after a failure
finishes the rest. It runs
after the release job: `cargo binstall` reads the version of the newest crate and fetches
`releases/download/v<version>/`. The repository's `.cargo/config.toml` tells Cargo to skip versions
published less than three days ago, and the crates of one release need each other at once, so the job
turns that off for itself (whether it would get in the way was not checked).

On Windows, `cargo package` builds BoringSSL with the real `nasm.exe`, not mise's shim: set
`ASM_NASM` to it, and clear `target/debug/build/btls-sys*` if the shim was used, since CMake caches
the path.

Checked on 2026-12-19: the command above, with the stamp applied to a copy of the tree (version
0.16.1), built all eleven crates from their packages on Windows 11 (exit 0), and the crates'
packages are 9 KiB to 3.7 MiB. Not checked: a build from the registry's copies on Linux or macOS.

The install page has the commands.

Tested: `cargo binstall --manifest-path` (dry run) against the four targets whose archives
cargo-binstall 1.26.1 can fetch from a Linux host, and a real install of the Linux x86_64 one,
with a stub crate at version 0.16.0 and the real `[package.metadata.binstall]` block. On 2026-12-21,
after the publish, `cargo binstall ssoxy` against crates.io (WSL Ubuntu, cargo-binstall 1.26.1, a
temporary root) downloaded the 0.17.0 Linux x86_64 build from the release, and `ssoxy --version`
printed 0.17.0. `cargo install --locked ssoxy` built the registry's copies on Windows 11 and printed
0.17.0 too, once the shell's environment was trimmed to under 1 KB: from a shell with a 6.5 KB
environment, MSBuild's NASM step failed ("Your environment block is 66562 bytes long", its limit
is 65535, the rest being the variables Cargo sets for the build script). `cargo install` of 0.17.0
needs Rust 1.100 or later (1.99.1 fails on `str::trim_prefix`), which the crates don't declare as
`rust-version`. Releases after it need 1.101 (`CommandExt::inherit_handles`, Windows). Not tested:
Linux or macOS builds from the registry's copies, and the other binstall targets.

## npm

`packaging/npm/` builds the npm packages of a release from its archives, and tests them
(`node --test packaging/npm/test/npm.test.mjs`, which CI runs). The `ssoxy` package is a launcher
(`ssoxy/bin/ssoxy.js`) with `@ssoxy/<os>-<cpu>` packages for the six release targets as optional
dependencies, as Biome does ([ADR 0088](../docs/adr/0088-install-channels.md)).

```sh
version=0.17.0
mkdir assets && gh release download "v$version" -R felipecrs/ssoxy -D assets --pattern 'ssoxy-*' --pattern SHA256SUMS
rm assets/ssoxy-web-store.zip
gh attestation verify assets/ssoxy-x86_64-unknown-linux-gnu.tar.gz -R felipecrs/ssoxy   # and each other archive
node packaging/npm/build.mjs --version "$version" --assets assets --out out
```

The `npm` job does that on Linux, with the attestation check pinned to this workflow and the tag
(`--signer-workflow`, `--source-ref`, as `install.sh` does), where the executable bit is kept (a build on Windows leaves it off,
which the launcher puts back, but the packages should be as CI would make them), and then runs
`npm publish --access public` on each package, the platform packages first, since `ssoxy` depends on
them, skipping any that are up already (npm's index can lag a publish by minutes, so a rerun that
meets one it just published reads npm's "previously published" error as done). Trusted publishing
needs npm 11.5.1 or later, which the job's Node 24 has. If the scope `@ssoxy` is ever lost, change it in `build.mjs`, `ssoxy/bin/ssoxy.js`
and the test.

The install page has the commands.

Tested on Linux (WSL, Node 26.15.1) and Windows 11 with the real v0.16.0 archives: the build, the
packs (`bin/ssoxy` keeps mode 755 when built on Linux), `npm install` of the packed `ssoxy` and the
platform tarball into an empty project, `npx --no-install ssoxy --version`, and the exit code of a
usage error (2). Published on 2026-12-21 (0.17.0), and `npx -y ssoxy --version` printed the version
on Windows and in WSL; `npm install -g`, `npm update -g` and `npm uninstall -g` into a temporary
prefix worked on Windows 11. Not tested: macOS and arm64 builds (the build step unpacked every
archive, but nothing ran them).

## MCP Registry

`mcp-registry/server.json` is the entry for `ssoxy web mcp`. It lists the npm package, which the
registry accepts once `mcpName` in the package (`io.github.felipecrs/ssoxy`) matches the entry's
`name`. The crate's README carries the same name as visible text, which the registry's `cargo`
type checks, so a `cargo` package entry can be added later without a change to the crate. The file
validates against the registry's published schema (`ajv`, 2026-12-19). It carries the placeholder
version `0.0.0-development`; the `mcp-registry` job writes the release's version into a copy, installs
a pinned `mcp-publisher` after checking its Sigstore bundle, signs in with `mcp-publisher login
github-oidc` and runs `mcp-publisher publish --skip-existing --retry-timeout 15m`, which waits for
the npm packages to show. It runs after the `npm` job. To raise the pinned version
(`MCP_PUBLISHER_VERSION`), take a release that has the bundle `mcp-publisher_linux_amd64.tar.gz.sigstore.json`.

`io.github.felipecrs/…` is the GitHub-authenticated form. A name under `com.felipecrs` would need a
DNS or HTTP proof of the domain. The first listing, for 0.17.0 on 2026-12-21, was made by hand with
`mcp-publisher login github` and `mcp-publisher publish`.
