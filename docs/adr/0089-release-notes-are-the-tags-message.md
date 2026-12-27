# ADR 0089: The release notes are the tag's message

Status: accepted (2026-12-23). It replaces the notes assembled from a "Release notes" section of each
pull request (#143).

## Context

The generated notes listed what had merged, not what somebody upgrading had to do. v0.13.0 ran to
1,171 words, and a step it asked of users (an MCP host connected through `ssoxy serve` signs in once
more, since state files were renamed) was the second bullet under "Changed"
(`gh release view v0.13.0 --json body`). v0.17.1's notes don't say whether there is anything to do.

## Decision

- The message of the annotated `vX.Y.Z` tag is the release's notes. It starts with
  `## What you need to do`, which says "nothing" when there is nothing.
- An agent writes it at release time with the [`release` skill](../../.claude/skills/release/SKILL.md),
  which lists the kinds of change that need a step from the user. felipecrs/mmate releases this way
  since v0.16.0.
- CI reads the message through the GitHub API, strips a signature, and fails the release without the
  heading. It appends one line: how to upgrade, and the compare link. Package manager tips and
  troubleshooting stay out of the notes.
- The pull request section, its check workflow and the scripts are gone. The ruleset requires only
  `required-checks-passed`, which never needed that workflow.

## Consequences

- Nothing checks the notes beyond the heading. Somebody reads them before the tag is pushed.
- A tag without them fails before anything is published.
- `git tag` needs `--cleanup=verbatim`: its default drops every line that starts with `#`.
