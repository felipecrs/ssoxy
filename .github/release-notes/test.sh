#!/usr/bin/env bash
# Checks notes.jq against test/: the notes it writes for release.json, and what it finds wrong in
# each body of checks.json.
set -euo pipefail
cd "$(dirname "$0")"

jq -r -f notes.jq test/release.json | diff -u --strip-trailing-cr test/release.md -

jq -c '.[]' test/checks.json | while IFS= read -r case; do
  got=$(jq '{body}' <<<"$case" | jq -r -f notes.jq)
  want=$(jq -r '.problems | join("\n")' <<<"$case")
  if [ "$got" != "$want" ]; then
    printf 'Body: %s\nWanted: %s\nGot: %s\n' "$(jq .body <<<"$case")" "$want" "$got" >&2
    exit 1
  fi
done
echo "notes.jq passes its tests."
