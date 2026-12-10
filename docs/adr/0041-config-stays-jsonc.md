# ADR 0041: The config stays JSONC, and a site keeps its own syntax

Status: accepted (2026-12-09), the owner's decision on [#174](https://github.com/felipecrs/ssoxy/issues/174).
Adds YAML to the comparison of ADR 0015, which weighed JSONC against TOML only.

## Context

#174 asks two things: should `config.jsonc` be YAML, so a command needs no escapes and quotes, and
should a site take an MCP server's entry exactly as Claude Code, Claude Desktop, Cursor or VS
Code write it, so it can be pasted in.

ssoxy edits the file itself (`shim add`, `shim remove`, `allow add`, `allow remove`, and
**Always allow** in `ssoxy web`) and must keep the user's comments and layout. That is why ADR 0015
chose JSONC: `jsonc-parser`'s CST edits in place and added the least to the binary.

## Decision

JSONC stays the one format of the config file. A site keeps its syntax: `command` an array,
`env`, `mcp`, `url`. ssoxy takes no `mcpServers`, `args` next to a `command` string, or `type`
from other hosts. The three reasons below carry the decision; the comparison is the evidence.

| | JSONC | YAML |
|---|---|---|
| Edit in place, comments kept | `jsonc-parser` CST, in use since ADR 0015 | `yaml-edit` and `noyalib` are 0.x crates and `serde_yaml` is archived; every write would depend on one of them |
| Editor checks it against a schema | VS Code does, from `$schema`, with no extension | needs the YAML extension and a `# yaml-language-server: $schema=` comment |
| Traps in a file of commands and wildcards | none new | `no` and `on` as booleans in older parsers, indentation, unquoted `*` and `:` (`*.example.com` is in `allow`) |
| What users already copy between hosts | every MCP host's config is JSON | |
| Quoting | `\\` in a Windows path, `\"` inside a value; a `command` array needs no shell quoting | none for most strings, block scalars (`\|`) for long ones |

Source: the comparison in #174 (2026-12-09). I did not re-measure the crates' versions; the
two 0.x claims are the issue's.

Paste compatibility is not built, because the site syntax is not only for MCP servers: it also
starts any CLI (`ssoxy run`), and what a CLI needs is the one syntax. Hosts differ from each other
too (`mcpServers` or `servers`, `type` or none), so a pasted entry would need more than one
translation. The owner's words on #174: the syntax "is not just for MCP but also any CLI as well.
It's clean as it is."

## Consequences

- YAML is revisited only if a Rust crate that edits YAML with comments matures, and then as a second
  accepted format that reads and writes the same keys.
- Printing a site as a host's entry is `ssoxy mcp config <site>` (ADR 0037): it reads the file and
  prints the host's own format, and doesn't change the file format.
