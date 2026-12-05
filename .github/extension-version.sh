#!/usr/bin/env bash
# Prints the browser extension's version as of a commit (HEAD by default): the version of the
# first release tag that contains the latest commit changing crates/extension/extension. So a
# release whose tag changed the extension gives it that tag's version, and one that didn't keeps
# the earlier tag's (docs/web-store.md). Needs the full history and the tags.
set -euo pipefail
if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
  echo "extension-version.sh: the clone is shallow; check out with fetch-depth: 0" >&2
  exit 1
fi
commit=$(git log -1 --format=%H "${1:-HEAD}" -- crates/extension/extension)
# Plain vX.Y.Z tags only: Chrome takes only integers, so a pre-release tag can't name a version.
tag=$(git tag --contains "$commit" --sort=v:refname --list 'v*.*.*' | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sed -n 1p || true)
if [ -z "$tag" ]; then
  echo "extension-version.sh: no release tag contains $commit, the latest change to the extension" >&2
  exit 1
fi
echo "${tag#v}"
