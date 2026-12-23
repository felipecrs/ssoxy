---
name: release
description: Cut a new ssoxy release - pick the version, write release notes that tell users what they have to do, tag, push and check what was published. Use when asked to release, ship, publish or tag a new version of ssoxy.
---

# Releasing ssoxy

Pushing an annotated `vX.Y.Z` tag releases it. The tag's message is the release's notes, so write them for the person
upgrading. CI fails the release when the message has no "What you need to do".

## 1. Pick the version

```sh
git fetch origin --tags
git rev-parse origin/master                                    # the commit to release, SHA: master may move later
gh release view --json tagName --jq .tagName                   # the last published release, vLAST: a tag can exist without one
git log --oneline vLAST..SHA
gh run list --workflow ci.yaml --commit SHA --limit 1
```

Read [CONTRIBUTING.md, "Releases"](../../../CONTRIBUTING.md#releases) first: version numbers, holding the tag for
extension changes, and `MIN_EXTENSION`. The release waits for master's run of the tagged commit and fails if that run
failed.

## 2. Find what a user has to do

Read each merged pull request (`gh pr view N`) and `git diff vLAST SHA`. Replacing the program is not enough when one of
these changed:

| Changed | Look at | The user has to |
|---|---|---|
| A config or site-file key or value removed or renamed: ssoxy skips an unknown key with a warning, and refuses the whole file for an unknown value | `schema/` | edit `config.jsonc` or their own site files in `catalog/`: show before and after |
| A command, flag, environment variable, exit code, `--json` field, or `ssoxy web mcp` tool or argument | `site/src/content/docs/reference/cli.mdx`, `crates/ssoxy/tests/golden/`, `crates/webtools/src/mcp.rs` | change scripts, MCP host entries and hooks: show before and after |
| What ssoxy keeps on disk (sign-ins, allow list, names of state files) | `crates/core/src/` | sign in, or `ssoxy allow add`, again |
| The extension | `crates/extension/extension/` | store copy: nothing, but say that the change arrives after the store's review. Loaded unpacked: `ssoxy setup --browser <browser> --unpacked`, then reload it on the extensions page |
| A new extension permission that [shows a warning](https://developer.chrome.com/docs/extensions/develop/concepts/permission-warnings) | `manifest.json` | accept it: the browser turns the extension off until then |
| `PROTOCOL` raised: ssoxy refuses an older extension | `crates/extension/src/protocol.rs` | store copy: no `extension` method until the store's review passes, so upgrade after it, load it unpacked or set `"method": "cookies"` |
| `MIN_EXTENSION` raised | `crates/extension/src/protocol.rs` | nothing, but say which features wait for the store's review |
| The native messaging host, which the browser keeps running after an upgrade | `crates/extension/src/host.rs`, `protocol.rs` | restart the browser |
| The host's registration (the manifest, where it goes, the store IDs) | `crates/extension/src/install.rs`, `lib.rs` | `ssoxy setup --browser <browser>` again, with `--unpacked` if they load it unpacked (`--system`: an administrator) |
| How shims are made | `crates/core/src/shim.rs` | `ssoxy shim sync` |
| The agent plugin or the skill | `xtask/src/plugins.rs`, `packaging/agent-plugins/`, `skills/` | update the plugin with the host's own command (opencode does it by itself) |
| Something that keeps running the old program | | restart `ssoxy mcp --port` or a long `ssoxy run`. `ssoxy web mcp` and `ssoxy mcp <site>` replace themselves, unless `reload` is off; restart the MCP host for a change to `crates/core/src/reload.rs` itself |
| The oldest OS, browser or glibc supported | the install page, `.github/workflows/ci.yaml` | upgrade that first |

Whatever changed, Homebrew on Linux needs `ssoxy setup --browser <browser>` (`--unpacked` if loaded unpacked) and
`ssoxy shim sync` after every upgrade: the extension's registration and the shims point into the old version's folder,
which `brew upgrade` removes. Say so in the notes.
TODO: remove once `stable_exe` (`crates/core/src/shim.rs`) follows Homebrew's link.

## 3. Write the notes

In a file outside the repository:

```markdown
## What you need to do

Nothing: upgrade and carry on.

## New

- ...

## Changed

- ...

## Fixed

- ...
```

- "What you need to do" comes first. With steps, number them, give the exact command and say who it applies to ("If you
  load the extension unpacked: ..."). Say what happens to someone who skips a step. Anything that breaks goes here.
- One line per change a user can notice, in their words, with a link to its page of the docs when there is one. A handful
  of lines in all. No pull request lists or numbers, code names, refactors, tests, CI or dependency updates (a security
  fix gets a line under "## Security"). Leave out an empty section.
- Leave out how to upgrade and the link to the full changes: CI adds one line with both.
- No package manager tips and no troubleshooting.

Show the notes and wait for an OK, unless you were asked to release without asking.

## 4. Tag and push

`--cleanup=verbatim` keeps the headings: git's default drops every line that starts with `#`.

```sh
git tag -a vX.Y.Z -F notes.md --cleanup=verbatim SHA
git tag -l vX.Y.Z --format='%(contents)'   # read it back
git push origin vX.Y.Z
```

## 5. Check what was published

```sh
gh run watch "$(gh run list --workflow ci.yaml --branch vX.Y.Z --limit 1 --json databaseId --jq '.[0].databaseId')" --exit-status
gh release view vX.Y.Z
```

The release holds six archives, `ssoxy-web-store.zip`, `SHA256SUMS` and `packslip.sigstore.json`.

- The run failed before the release exists: fix it and re-run the failed jobs.
- The tag or its notes must change before the release exists: cancel its run (`gh run cancel ID`) and wait until it has
  stopped, or it can publish under the new tag. Then delete the tag (`git push origin :vX.Y.Z`, `git tag -d vX.Y.Z`,
  which only an administrator can) and tag again.
- A job failed after the release exists (a store, the tap, a registry): `gh run rerun ID --failed`.
- The release is published: it is immutable, so never move its tag, release the next version. Its notes can still be
  fixed with `gh release edit vX.Y.Z --notes-file notes.md`. Start from `gh release view vX.Y.Z --json body --jq .body`,
  so CI's last line stays.
