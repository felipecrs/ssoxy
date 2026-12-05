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
tag=$(git tag --contains "$commit" --sort=v:refname --list 'v*.*.*' | sed -n 1p)
if [ -z "$tag" ]; then
  echo "extension-version.sh: no release tag contains $commit, the latest change to the extension" >&2
  exit 1
fi
version=${tag#v}
# Chrome takes 1 to 4 dot-separated integers, so a pre-release tag (v1.0.0-rc1) can't name it.
if ! [[ $version =~ ^[0-9]+(\.[0-9]+){0,3}$ ]]; then
  echo "extension-version.sh: $tag isn't a version the browser stores take (1 to 4 dot-separated integers)" >&2
  exit 1
fi
echo "$version"
