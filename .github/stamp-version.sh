#!/usr/bin/env bash
# Stamps a release's version into the checkout, so that what is built and what is published to
# crates.io are the same: the crates' version and their pins on each other (docs/adr/0088-install-channels.md),
# and the extension's version, which the binary embeds. Run from the repository's root, on a clone
# with the tags (the extension's version comes from them). The build job and the crates jobs call it.
# `--no-extension` leaves the extension's version out, for a manual run that has no tag for it.
set -euo pipefail
version=${1:?usage: stamp-version.sh <version, without the v>}
# The version goes into a Perl substitution, so it must be a version and nothing else.
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "stamp-version.sh: '$version' is not a version" >&2; exit 2; }
perl -pi -e "s/^version = \"0\.0\.0-development\"\$/version = \"${version}\"/" Cargo.toml Cargo.lock
grep -q "^version = \"${version}\"\$" Cargo.toml
grep -q "^version = \"${version}\"\$" Cargo.lock
# The crates' requirements on each other, which crates.io needs (ADR 0088).
perl -pi -e "s/version = \"=0\.0\.0-development\"/version = \"=${version}\"/" Cargo.toml
grep -q "^ssoxy-core = .*version = \"=${version}\"" Cargo.toml
# Fail if any crate kept the development version, so a missed rewrite can't ship silently.
# (`! grep` would not stop the step: `bash -e` ignores a negated command.)
if grep -n "0\.0\.0-development" Cargo.toml Cargo.lock crates/*/Cargo.toml; then exit 1; fi
if [ "${2:-}" = --no-extension ]; then exit 0; fi
# The extension built into the binary gets the version the extension job gives the stores'.
extension=$(bash .github/extension-version.sh)
manifest=crates/extension/extension/manifest.json
perl -pi -e "s/^  \"version\": \"0\.0\.1\",\$/  \"version\": \"${extension}\",/" "$manifest"
grep -q "^  \"version\": \"${extension}\",\$" "$manifest"
# The extension that ssoxy asks for (MIN_EXTENSION, ADR 0079) can't be newer than the one this
# release ships: the extension keeps the version of the release that changed it, so ssoxy would
# ask for a version that no release carries. Compared as numbers, a part at a time.
min=$(sed -n 's/^pub const MIN_EXTENSION: &str = "\([0-9.]*\)";.*/\1/p' crates/extension/src/protocol.rs)
if [ -z "$min" ]; then
  echo "::error title=MIN_EXTENSION::crates/extension/src/protocol.rs has no MIN_EXTENSION version to check"
  exit 1
fi
if ! awk -v a="$min" -v b="$extension" 'BEGIN {
  n = split(a, x, "."); m = split(b, y, ".")
  for (i = 1; i <= (n > m ? n : m); i++) if (x[i] + 0 != y[i] + 0) exit ((x[i] + 0 > y[i] + 0) ? 1 : 0)
}'; then
  echo "::error title=MIN_EXTENSION::MIN_EXTENSION is $min, newer than the $extension this release gives the extension. Tag $min or later, or lower the constant (CONTRIBUTING.md, Releases)."
  exit 1
fi
