# Packaging

Templates for installing ssoxy from a package manager. The install page lists only the ways that
work today, so each section below ends with what to add there once its channel is live.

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

Setup, not done yet:

1. The public repository `felipecrs/agent-plugins`, created with an initial commit on `master` (a
   README will do: the job checks out `master` and can't push the first commit to an empty
   repository). The job replaces everything in it but its history.
2. A deploy key with write access on that repository. Its private half is the secret
   `AGENT_PLUGINS_DEPLOY_KEY` of the environment `agent-plugins` in this repository, which accepts only
   release tags (`ssh-keygen -t ed25519`; rotate it as the tap's).
3. The repository variable `AGENT_PLUGINS` set to `true`.

Until the repository has its first push, the install commands on
[the guide](../site/src/content/docs/guides/agent-plugin.md) can't work.

## winget

This repository keeps no winget manifest ([ADR 0072](../docs/adr/0072-no-winget-manifests-in-the-repository.md)).
The package is `FelipeSantos.Ssoxy` (publisher "Felipe Santos"), a portable package from the Windows
zips: `InstallerType: zip`, `NestedInstallerType: portable`, `ssoxy.exe` with the alias `ssoxy`. Its
first version, 0.12.3, is [microsoft/winget-pkgs#505636](https://github.com/microsoft/winget-pkgs/pull/505636),
from the branch `FelipeSantos.Ssoxy-0.12.2` of the maintainer's fork, which holds the manifests. It
was still open on 2026-12-16, so the install page doesn't list winget yet. On 2026-12-14,
`winget install --manifest` of 0.12.3 installed it, and `winget uninstall` removed it again.

winget-pkgs' validation runs `ssoxy.exe` with no argument after the install, and ssoxy prints its usage
and exits with code 2, so the first pull request got `Validation-Executable-Error`. The
[validation guide](https://github.com/microsoft/winget-pkgs/blob/master/doc/ValidationFailureGuide.md)
says to comment the argument to use, so that an administrator adds it as installation metadata. The
merged [kjanat.actionlint 1.17.0](https://github.com/microsoft/winget-pkgs/pull/450659) went that way:
its manifest has the block below, the validator ignored `InvocationParameter` and still ran the
program with no argument, and an administrator validated it by hand. The same happened here: the
block was added to the pull request on 2026-12-14, and after the next validation the label came
back. So the block doesn't make the validator pass. It is what an administrator accepts, so keep it
in every version, and ask in the pull request for a manual validation with `--version`:

```yaml
InstallationMetadata:
  Files:
    - RelativeFilePath: ssoxy.exe
      FileType: launch
      InvocationParameter: --version
      DisplayName: ssoxy
```

The zip also holds `Inter-LICENSE.txt`, the notice of the overlay's font (SIL Open Font License). The
Homebrew formula installs it into the keg; whether winget keeps it next to `ssoxy.exe` was not
checked.

Once the first version is in, send each new version with a tool made for it, which takes the
previous manifest from winget-pkgs and fills in the new URLs and hashes:
[`wingetcreate update`](https://github.com/microsoft/winget-create#readme),
[`komac update`](https://github.com/russellbanks/Komac#readme), or the
[`winget-releaser`](https://github.com/vedantmgoyal9/winget-releaser#readme) action in the release
workflow. All three need a classic token with `public_repo` for the pull request (a deploy key on the
fork can push a branch but not open one). The action's default `installers-regex` matches `.exe`,
`.msi`, `.msix` and `.appx`, not ssoxy's `.zip` assets, so set it (for example `windows-msvc\.zip$`).
After a version, check that the manifest it sent still has the block above. Then add this to the
install page:

````md
## With winget

```powershell
winget install FelipeSantos.Ssoxy
```
````
