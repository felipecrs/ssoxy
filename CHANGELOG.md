# Changelog

The release notes of every version are on [GitHub Releases](https://github.com/felipecrs/ssoxy/releases).
They are written from the "Release notes" section of each merged pull request
([`.github/pull_request_template.md`](.github/pull_request_template.md)), so this file does not
repeat them. A release lists the changes a user will notice under **Breaking changes**, **Security**,
**New**, **Changed** and **Fixed**, folds the internal ones into one list, and says when it updates
the browser extension.

Before 1.0, a release with a new feature or a breaking change is a minor bump (`0.N.0`), and a patch
release (`0.N.P`) is only for fixes ([CONTRIBUTING.md](CONTRIBUTING.md#version-numbers)).

## What is stable

ssoxy is before 1.0: a change may break the CLI, the config file or a recipe when that makes the
design better, and nothing is owed a migration. A break is listed under **Breaking changes** in
that release's notes. What holds in the meantime:

| Part | Holds across releases | May change in a minor release |
|---|---|---|
| CLI | The exit codes `0`, `1`, `2` and `70` are ssoxy's own, part of the output contract below. [The exit codes page](https://ssoxy.felipecrs.com/reference/exit-codes/) names the exceptions: `web catalog check`, `hook` and `request` have their own, and `run` and a shim exit with the code of the command they run. | Commands, subcommands and flags. |
| `--json` output | The `{ok, data, error, warnings}` envelope: a field may be added in any release, and none is removed, renamed or given another meaning within a contract version (`ssoxy schema` reports it; [ADR 0038](docs/adr/0038-one-output-contract.md)). An error `code` keeps its meaning, and a new kind of failure gets a new one ([errors](https://ssoxy.felipecrs.com/web/errors/#error-codes)). | A new contract version, which the release notes say. |
| Config file | JSON with comments, checked against [the schema](https://ssoxy.felipecrs.com/schema/v0/config.json). A key ssoxy doesn't know is skipped with a warning ([configuration](https://ssoxy.felipecrs.com/reference/configuration/)). | Keys: one may be renamed or removed. |
| Extension protocol | `protocol` stays `2`: a new field or message type doesn't change it. A new ssoxy keeps connecting to the extension you have and tells you when to update it ([ADR 0036](docs/adr/0036-extension-protocol-v2.md), [ADR 0079](docs/adr/0079-the-binary-tells-the-extension-when-to-update.md)). | `protocol` for a change that breaks the messages, and the extension version ssoxy tells you to update to. |
| `ssoxy web` tools | Each tool's `structuredContent` is the `data` of the output contract above, and a failure has an error `code` as above. | The tools and their arguments, and which sites are built in: sites are data and change in any release. |
