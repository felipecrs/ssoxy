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

`winget/` holds the manifest of v0.11.1 as a portable package, so winget puts `ssoxy.exe` on `PATH`.
`winget validate --manifest packaging/winget` accepts it. Nothing here has been sent to
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs).

The zip also holds `Inter-LICENSE.txt`, the notice of the overlay's font (SIL Open Font License).
The Homebrew formula installs it into the keg. Whether winget keeps the files of the zip other than
`ssoxy.exe` next to it is not verified: check the installed folder after the first release, and if
it keeps only the executable, the notice is still in the release's zip and in the repository.

To send the first version, the repository owner:

1. Forks `microsoft/winget-pkgs` and copies these three files to
   `manifests/f/FelipeSantos/Ssoxy/0.12.2/`, or a newer version with its URLs and SHA-256s: `mise run winget:refresh -- X.Y.Z`
   (`packaging/refresh-winget.sh`) points the three files at a release, with the SHA-256s of its real
   assets, and `winget validate --manifest packaging/winget` checks them. The files use manifest schema
   1.28.0, the newest in [winget-pkgs' schema docs](https://github.com/microsoft/winget-pkgs/tree/master/doc/manifest/schema)
   on 2026-12-10.
2. Opens a pull request. winget's maintainers review it.

Once it is in, have the release workflow send each new version with a tool made for it, such as
`wingetcreate` or `komac`, and a token kept for that. Then add this to the install page:

````md
## With winget

```powershell
winget install FelipeSantos.Ssoxy
```
````
