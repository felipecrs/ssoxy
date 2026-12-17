# ADR 0079: The binary tells the extension when to update

Status: accepted (2026-12-17). Adds to [ADR 0029](0029-cheap-to-maintain.md) ("The binary and the
extension update apart") and [ADR 0036](0036-extension-protocol-v2.md), whose `protocol` says only
whether the two can talk. Checked with the real host binary and a fake extension, and with the
extension's own `sites.js` against a fake DOM. Not checked: the popup in a real browser.

## Context

The owner asked that the extension's popup show which ssoxy is connected, next to its own version,
and that it say when it needs an update. Today it says so in one case only: the two `protocol`
numbers differ. A newer ssoxy that uses something only a newer extension has, with the protocol
unchanged, gets no word, and the user has a feature that quietly does not work until the store's
update arrives.

That case exists. ssoxy 0.12.1 asks the extension to open its popup when a request waits for an Allow
(`prompt`, [ADR 0061](0061-open-the-popup-for-the-allow.md)). The extension acts on `prompt` from
0.12.1; the extension of v0.11.2 (checked at the tag: `background.js` never reads it) ignores the
field and answers as ever, so the popup just never opens and nothing says why.

Two facts shape the fix:

- **An extension's version is not ssoxy's.** A release gives the extension the version of the first
  tag that contains its latest change (`.github/extension-version.sh`). `bash
  .github/extension-version.sh v0.12.7` prints `0.12.1`: the releases from v0.12.1 to v0.12.7 ship
  extension 0.12.1, and so does the store. So "the extension that ssoxy X needs" is a release version,
  and it is the same until an extension change ships.
- **Only the binary knows what it uses.** Whether an extension is too old depends on what this ssoxy
  asks of it. The extension can't know, and what it knew would be as old as the extension itself.

## Decision

**The binary decides, the extension displays.**

- `MIN_EXTENSION` in `crates/extension/src/protocol.rs` is the oldest extension that has everything
  this ssoxy uses. `update_to(version)` returns it when the extension that announced `version` is
  older, comparing numbers (`0.12.10` is newer than `0.12.9`, `0.13` equals `0.13.0`, a longer
  version is the newer one). It returns nothing for no version, for a version that is not dotted
  numbers, and for `0.0.1`, the version of an unpacked development build (`manifest.json` before a
  release stamps it): a guess never nags, and a developer never sees a notice about their own build.
- **`ready` gains one optional field, `update_extension`**: the version to update to, present only
  when `update_to` has one. An extension that doesn't know it reads `ready` as before, so old ones
  keep working, and `PROTOCOL` stays 2 (ADR 0036: a new field is not a new protocol). The extension
  keeps it in `host.update` and the popup reads that.
- **The popup** says "Connected to ssoxy v0.13.0" (the `version` of `ready`, which it kept already)
  and, in its footer, "Extension v0.12.1". When `host.update` is set, the status is instead "Update
  the extension" with both versions, the version to update to, how (the browser's extensions page, as
  the protocol notice says; `ssoxy setup --browser <browser> --unpacked` for one loaded unpacked) and
  an amber dot. The connection still works, so it is not the red of a mismatch.
- **ssoxy says the same where it already reports the connection**, from the same function: the
  `extension:` line of `ssoxy setup` (`data.report` of `--json` carries it, with no new field), the
  "What ssoxy sees" sentence of the errors that name the extension, and the dashboard's Extension and
  Services tabs. `ssoxy setup` says it as a note beside the extension, not under Missing: what is
  missing, its exit code and "Everything works." stay as they were, since the connection works and the
  user may not be able to fix it yet (see Consequences).
- **`status`, the host's answer to ssoxy, is unchanged.** It already carries the extension's
  `version`, and the ssoxy that asks judges it with its own `MIN_EXTENSION`: the host may be a
  process an older ssoxy started, with an older constant.

### Where `MIN_EXTENSION` starts

0.12.1. Everything master uses of the extension, `prompt` included, is in the extension of v0.12.1.
The changes to the extension since then (#345, which keeps a page's links out of the popup's list,
answers `too_large` and refuses a host with a `*`, and the fixes of its lows) are the extension's own
hardening: the binary does not rely on them (the host already reads through an older extension's too
large answer), so they do not raise the minimum. Starting at 0.13.0 would tell every user of the store's current 0.12.1
to update to a version that does not exist yet.

### When it changes

A pull request that makes ssoxy rely on a capability of the extension that an older one ignores
without a word, such as a field of a request that it drops, sets `MIN_EXTENSION` to the version of
the release that will carry that capability, which is the next minor, since a new feature is a minor
release before 1.0. No other pull request touches it. A new kind of request doesn't: an older
extension answers it `unsupported`, and ssoxy already says to update the extension (ADR 0036), so a
bump would send every user a notice for nothing. Nor does a change that only fixes or hardens the
extension: its users update when the store does. CONTRIBUTING.md has the rule under "Pull requests"
and the checks for the person who tags under "Releases".

## Alternatives

- **The extension compares itself** (`ready` always carries the minimum, the popup compares with its
  own version): the rule for a version that doesn't parse, the development version and the
  comparison would be in code that waits days for a store review for every fix, and the extension
  grows. The binary has the same rule in Rust, with tests, and ships the day it is released.
- **A boolean `update_extension`**: as small, but the popup could not say which version to update to.
  A string costs the extension the same truthiness check.
- **A list of features the extension announces** (`hello`: `features: [...]`): a list to keep in two
  places and the extension grows with each feature, to say what one number says.
- **A new `PROTOCOL` for each need**: stops every user until the store approves it (ADR 0036).
- **The minimum is the ssoxy's own version**: a release that doesn't change the extension keeps the
  earlier tag's version, so every such release would tell its users to update to a version that
  does not exist.

## Consequences

- **An old extension can't show the notice**, since it doesn't know the field: it is the extension
  that carries this change, and later ones, that say it. Until a user has one, `ssoxy setup` and the
  dashboard say it for them.
- The verdict is as fresh as the host process: an update of ssoxy replaces the binary, and a host
  the browser started before keeps its old constant until its port closes. The version in the popup
  has always been the host's.
- A pull request that bumps `MIN_EXTENSION` must be released as that version or a later one. If the
  release is a patch release (0.12.8 when the constant says 0.13.0), the extension is stamped 0.12.8
  and no later release without an extension change re-stamps it, so it would be told to update to a
  version that never ships. The `build` job checks it on a tag, where it stamps the extension's
  version, and fails the release when the constant is newer. No unit test can: a development build
  says `0.0.0-development`, and nothing tests after the stamp. The check can't tell a constant that
  is too low or was never raised, which only means no note. CONTRIBUTING.md asks the person who tags
  to look first.
- A release that changes the extension sends it to the two stores, and a review is days. That is why
  extension changes are batched (CONTRIBUTING.md, "Releases").
- **After a release that raises `MIN_EXTENSION`, users have the old extension for those days and
  can't fix it.** The store still serves the old one, and an unpacked copy is replaced only by the
  new release. So the notice is a note, never a failure: the popup is amber and says the connection
  works, `ssoxy setup` keeps its exit code, and nothing in ssoxy refuses a request for it. It is also
  why only the pull request that relies on the new capability moves the constant: any other would send
  every user a notice for nothing.
