#!/usr/bin/env bash
# Prints a release's notes in Markdown, from the pull requests merged since the previous release
# tag: `notes.sh <tag>`. Set EXTENSION_CHANGED=true when the release publishes the extension.
# Needs the tags and history (fetch-depth: 0) and `gh` signed in with read access to pull requests.
set -euo pipefail

tag=$1
here=$(dirname "$0")
repo=${GITHUB_REPOSITORY:-$(gh repo view --json nameWithOwner --jq .nameWithOwner)}
previous=$(git describe --tags --abbrev=0 --match 'v*.*.*' "$tag^" 2>/dev/null || true)

# Squash merges end their subject with the pull request's number: "Do a thing (#123)".
commits=$(git log --reverse --format='%H%x09%s' "${previous:+$previous..}$tag" |
  jq -R 'split("\t") | {sha: .[0], subject: .[1], number: (.[1] | capture("\\(#(?<n>[0-9]+)\\)$").n // null)}' |
  jq -s .)

# All the pull requests in one query, one alias each.
fields='number title url body author { __typename login }'
query=$(jq -r --arg fields "$fields" \
  '"query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { owner { login } "
  + (map(.number // empty | "pr\(.): pullRequest(number: \(.)) { \($fields) }") | join(" ")) + " } }"' <<<"$commits")
# The bodies go through pipes: as arguments they can pass the system's length limit.
gh api graphql -f query="$query" -F owner="${repo%/*}" -F name="${repo#*/}" --jq .data.repository |
  jq --arg repo "$repo" --arg tag "$tag" --arg previous "$previous" \
    --argjson extension "${EXTENSION_CHANGED:-false}" --argjson commits "$commits" \
    '. as $data | {repo: $repo, owner: .owner.login, tag: $tag, previous: $previous, extension: $extension,
      commits: [$commits[] | {sha, subject, pr: (if .number then $data["pr" + .number] else null end)}]}' |
  jq -r -f "$here/notes.jq"
