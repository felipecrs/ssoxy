# ADR 0045: `ssoxy web mcp` serves one skill

Status: accepted (2026-12-10). Comes from [#188](https://github.com/felipecrs/ssoxy/issues/188).
Builds on [ADR 0020](0020-mcp-prompts.md) (what the server offers besides tools) and
[ADR 0029](0029-cheap-to-maintain.md) (one source, data before code).

## Context

An agent asked to use an internal app through ssoxy has to work out the command: `run`, `run
--mcp`, `mcp` or a shim, how `{url}` and `{token}` go into the tool's environment, and that the
site must be in `allow`. That is in the docs and in the tested recipes, which an agent finds only
if it goes looking. The MCP skills extension (`io.modelcontextprotocol/skills`,
[SEP-2640](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/seps/2640-skills-extension.md),
Final) lets a server hand it over, loaded when it is needed.

## Decision

### One skill, `ssoxy-connect`, served by `ssoxy web mcp` only

`skills/ssoxy-connect/SKILL.md` walks an agent through the steps: `ssoxy setup`, pick the form,
map the placeholders, `ssoxy allow add` (after the user's yes), `ssoxy mcp config`, and check.
`ssoxy run --mcp` and `ssoxy mcp` bridge the wrapped server's messages untouched: a skill about
ssoxy has no place in another server's list. One sentence in the server's `instructions` gives
the URI (`skill://ssoxy-connect/SKILL.md`), which SEP-2640 allows ("Pointer from Server
Instructions") and which reaches hosts that never call `skills/list`.

### One source, embedded

- `SKILL.md` is the only file written by hand. It sits in `skills/` at the root of the repository,
  one folder per skill, so a plugin for coding agents can take the folder as it is.
- The recipes and the install guide under `references/` are the docs pages
  (`site/src/content/docs/recipes/**`, `guides/install-tools.md`), with the front matter turned into
  a heading and site-absolute links made full URLs. The binary builds them from the pages with
  `include_str!`, so it holds no second copy. The files in `skills/` exist for the plugin, and
  `the_skills_folder_is_what_the_server_serves` fails when they differ from what is served
  (`SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills` writes them). A recipe added to the
  docs fails `every_recipe_is_in_the_skill` until it is listed.
- `the_commands_the_skills_teach_parse` (crate `ssoxy`) runs every `ssoxy` command line in the
  skill's files (shell blocks, `"command": "ssoxy"` host entries, and inline code) through clap.
  With `--hostt` in place of `--host` it failed with clap's "a similar argument exists: '--host'".
  Inline code in prose may name a command without its arguments; a shell block or a host entry
  may not.

### Open questions of #188

**Can rmcp's catalog serve the embedded bytes? No.** rmcp 3.12.1's `SkillCatalog` has one
constructor, `from_dir(root)`, and reads the tree with `cap-std` and `cap-fs-ext`
(`handler/server/skill_catalog.rs:160`; the `skills-fs` feature adds `cap-std`, `cap-fs-ext`,
`yaml_serde` and `windows-sys`). The model types are not behind that feature: `Skill`,
`SkillFrontmatter`, `SkillResource::from_bytes` (the digest and size) and `Skill::validate`.
`ssoxy-webtools` builds the manifest from the embedded bytes with them (`skills.rs`, about 100
lines) and implements `list_skills`, `get_skill`, `list_resources` and `read_resource`. No feature
and no dependency is added to `rmcp`. rmcp checks every answer (`validate_skills`,
`Skill::validate`) before it is sent, so a manifest that breaks SEP-2640's rules fails the tests.

**`compare_prices` stays a prompt.** The prompt takes arguments (`product`, `stores`) that hosts
complete from the catalog (ADR 0020), and the user picks it on purpose. A skill takes none and is
loaded by the model. The difference that would favor a skill is reach: MCPProxy passes prompts
on only with `aggregate_upstream_prompts` and skills by default. But an agent that is asked to
compare prices already reaches `search_products` through the instructions and each tool's
description, so the skill would add a second copy of the steps and no new ability. MCP skills also
need more of the host (below), and a prompt works in the hosts a skill doesn't.

**A second skill for the web tools: not worth it.** What it would say is already in three places
the agent reads without loading anything: the 1,743-character `instructions` (each tool and
what it is for, how to read an `error`, what `needs_user` means), every tool's description (which
repeats which tool to use instead, and a test checks it), and each tool's output schema, which
describes the `error` object. A skill would copy them and drift from them. Where `instructions`
don't arrive (MCPProxy's `retrieve_tools` mode), the descriptions do. Revisit if an agent is seen
misusing the tools in a way the descriptions don't prevent.

## Consequences

- The skill is 5.9 KB, and the 13 references add 64 KB: the largest file is 14 KB and the whole
  skill 70 KB, under Claude Code's limits for scanned MCP skills (100 KB a text file, 400 KB a
  skill). The binary grows by about that much; A release build was not measured.
- MCPProxy in its default `scan` mode holds a changed skill for the user's approval, and a recipe
  edit changes `references/`. So a release that edits a recipe asks the user once more, there.
  Keeping the references out of the manifest would stop that, and leave the agent without the
  tested configs: not chosen.
- Hosts: Claude Code 2.1.331 and later (public beta) and MCPProxy load the skill; Claude Desktop
  and the other hosts ignore the extension and see the URI in the instructions. The site's
  [MCP server page](https://ssoxy.felipecrs.com/web/) lists them, with what was not verified.
- A new skill is a folder in `skills/` and an entry in `skills.rs`; the contract of every command
  stays as it is (ADR 0038).
