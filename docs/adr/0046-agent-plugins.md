# ADR 0046: ssoxy as an agent plugin, and the hook that steers the host's fetch to it

Status: accepted (2026-12-10). Comes from [#189](https://github.com/felipecrs/ssoxy/issues/189), after
[#188](https://github.com/felipecrs/ssoxy/issues/188) (skills over MCP). Part of the v0.11.0 batch. The
repository `felipecrs/agent-plugins` is created by the owner, and this change only produces its
content.

## Context

An MCP server can't stop a host's own tools. Claude Code's `WebFetch`, Copilot's `web_fetch` and
opencode's `webfetch` fetch from the host's side, with no cookies, and a site that turns plain
fetches away answers them with a captcha or a login page while ssoxy would have read the page in the
user's own browser. A plugin can carry a hook that runs before a tool call and denies it with a
reason the model reads. It also installs the MCP server and the skills with one command, from Git,
with nothing published to a registry.

## Decision

### One repository, generated from one source

`felipecrs/agent-plugins` holds, for each plugin, a folder under `plugins/`; ssoxy is the first.
`cargo xtask plugins` (`mise run plugins:build`) writes the whole tree from
`xtask/src/plugins.rs` and the text files in `packaging/agent-plugins/`, plus this repository's
`skills/` folder (the same files #188 serves over MCP) and `LICENSE`. The release workflow runs it
for the release's version and pushes the result to `master` of the plugin repository, as the tap
job does for the formula, while the repository variable `AGENT_PLUGINS` is `true`, with the deploy
key in `AGENT_PLUGINS_DEPLOY_KEY` (`packaging/README.md`). Nothing is written by hand over there.

```
.claude-plugin/marketplace.json  .github/plugin/marketplace.json   README.md  LICENSE
.github/workflows/validate.yml   (claude plugin validate, the Agent Plugins schemas, node --check)
plugins/ssoxy/
  .claude-plugin/plugin.json  hooks/hooks.json  .mcp.json            Claude Code
  plugin.json  com.github.copilot/hooks/hooks.json  mcp.json         Copilot CLI and VS Code (Agent Plugins 1.0)
  opencode/{package.json,index.js,skills/}                           opencode 1 and 2
  skills/                                                            every host that reads skills
```

A test in the `ssoxy` crate includes the generator, writes the tree, checks its file set, that the
manifests agree, and that every `ssoxy` command line in it (the hooks, the MCP entries, the
README, the opencode script) parses with the real `Cli`.

### The binary decides: `ssoxy hook pre-tool-use --host <host>`

The plugin files stay thin: the matching and the decision are in `crates/webtools/src/hook.rs`, so
a change of rules ships with ssoxy, not with a plugin release. `--host` is `claude-code`,
`copilot`, `vscode` or `opencode`, and sets only the format of the answer: two formats, so
four names for them is more than the code needs. They stay, because a plugin file says which host
it is for and the formats may then part without a plugin release (the cost is one `match` arm). The call is read from
stdin: `tool_name` and `tool_input` (Claude Code, the Copilot hosts' compatible format, and what
the opencode script sends) or `toolName` and `toolArgs` (Copilot's own, `toolArgs` a JSON text or
an object). A hook file's matcher is not trusted to filter, because VS Code's deprecated Local
harness ignores matchers, so the command filters by tool name itself.

| Host | Tool names the hook stops | Deny it prints |
|---|---|---|
| Claude Code | `WebFetch`, `WebSearch` | `{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": …}}` |
| Copilot CLI, VS Code | `web_fetch`, `web_search`, `fetch_webpage` | `{"permissionDecision": "deny", "permissionDecisionReason": …}` |
| opencode | `webfetch`, `websearch` | the same, which the plugin's script turns into a thrown `Error` |

**Which calls.** The issue asked: every fetch and search, or only what ssoxy knows? Only what it
knows, by default.

- A fetch is stopped when its URL is `http` or `https` on a host that the user named in `allow`, or
  that a catalog entry (built in, or the user's own) lists as a `session` host. Those are the
  sites where ssoxy reads something the host can't: a signed-in page, or a store that turns plain
  fetches away. An intranet name (`wiki`) or an address the user allowed counts like any other: the
  signed-in intranet is what ssoxy is for, and naming it in `allow` is the user's word. For any
  other host ssoxy loads the same page, slower, with no session, so stopping it would only cost
  the user time. `*` in `allow` counts for nothing here: it is a permission, not a list of sites.
- A search is never stopped, unless `"hook": { "search": true }` is in the config file. A search
  names no site, so ssoxy has no reason to take it, and a user who wants their own browser's
  results asks for it. `"hook": { "fetch": false }` turns the fetch side off. Both keys are in
  `schema/config.schema.json`.
- A call is left alone when ssoxy couldn't do it: the session is read through the extension (the
  default method) and no extension is connected. With the config's `browser` set, that browser's
  extension is the one asked; without it, any connected extension will do, including two or more
  (`ssoxy web` then asks which, and says so: giving up there would silence the hook for a user
  who has the extension in two browsers). The `cookies` and `capture` methods need no extension.

**Never a loop.** The reason names the tool to use and ends "if ssoxy can't read the page, call
`WebFetch` again with the same URL: it will go through". The hook remembers a stopped call by a
hash of the session, kind and URL (never the URL: it may carry a token) in `hook-denied.json`, in the
`state` folder of the data folder (or in `$COPILOT_PLUGIN_DATA` when Copilot sets it, because a
sandboxed Copilot session lets a plugin's hook write only there: documentation, not seen), for
ten minutes; the same call in that time passes. When the record can't be kept,
the call passes, because a stop that can't be remembered would repeat for ever. This is state, not
a record, so it is no event of ADR 0042's log.

**Fail open.** Any error (no data folder, a config or catalog file that doesn't parse, input that
isn't JSON, a state file that can't be written) prints nothing and exits `0`. The files the plugin
writes make that hold for what the binary can't do:

| Case | Claude Code | Copilot |
|---|---|---|
| `ssoxy` not installed | "can't start" is a non-blocking error unless `onFailure: "block"` is set; the command also ends `; exit 0` | a non-zero exit of a `preToolUse` command **denies the call**, so the command ends `\|\| exit 0` (bash) or `; exit 0` (PowerShell) |
| `ssoxy` before 0.11, with no `hook` command (clap exits `2`) | exit `2` **blocks the call**, so `; exit 0` | the same |
| A shell that can't parse `\|\|` (Windows PowerShell 5.1, which Claude Code runs shell-form hooks in when Git Bash isn't installed: measured, exit 1 with "The token '\|\|' is not a valid statement separator") | Claude's commands have no `\|\|` or `&&`: `ssoxy … ; exit 0` parses and exits 0 in `sh` and in PowerShell 5.1 and 7, with stdout kept (measured). Its `"onFailure": "continue"` (Claude Code 2.1.295 and later) covers a failure that still happens | its `powershell` field has no `\|\|` |
| The hook times out | non-blocking, except in that Windows case with `onFailure` unset, which blocks: the same `"onFailure": "continue"` | always fails open; `timeoutSec` is 10 |
| Arguments the binary can't read (a `--host` from a newer plugin) | clap's error is printed and the exit code is `0`: `hook` is the one command whose usage errors don't exit `2` | the same |

Sources: Claude Code, [Hooks](https://code.claude.com/docs/en/hooks.md) ("PreToolUse decision
control", "Block the action when a hook fails", "Exit code 2"); Copilot,
[Hooks configuration](https://docs.github.com/en/copilot/reference/hooks-configuration)
("preToolUse decision control": `permissionDecisionReason` is the "reason shown to the agent"; the
fail-closed rule for command `preToolUse` hooks; the PascalCase `PreToolUse` alias and the tool
names `web_fetch`, `web_search`); VS Code, [Hooks](https://code.visualstudio.com/docs/copilot/customization/hooks)
(the Copilot harness shares the CLI's runtime and formats; the Local harness is deprecated and
ignores matchers); opencode, [Server plugins](https://opencode.ai/docs/build/plugins/server/)
(`ctx.tool.hook("execute.before")`, `ctx.mcp.transform`) and
[Migrate from V1](https://opencode.ai/docs/build/plugins/migrate-v1/) (one default export with
`Plugin.define`'s `id` and `setup()` for V2 and `server()` for V1, a thrown `Error` denies).

### Session start

`ssoxy hook session-start --host <host> --min-version X.Y.Z` prints a notice, in the host's format
(plain text for Claude Code, whose stdout becomes context at `SessionStart`; `{"additionalContext"}`
for Copilot, the only field it reads there), when this ssoxy is older than `--min-version`: a constant of the generator, `0.11.0`, the oldest
ssoxy with `hook`, raised only when the plugin's files need more. It is not the plugin's own
version, which is the release's: a plugin updated from Git must not scold users whose package
manager lags a release. The notice advises, and doesn't forbid ssoxy's tools.
Claude Code's command is plain `ssoxy hook session-start …` with `"onFailure": "continue"`: a
shell that can't parse `||` rules out a fallback `echo` in the command, so when ssoxy isn't there
or is too old to have the command, the failure shows to the user as a hook error (the shell's
"not recognized" or clap's usage error), not to the agent. Copilot's `bash` and `powershell`
fields each use their own shell's fallback (`|| echo '…'`, `if (-not $?) { … }`) with the same
notice. It checks, and installs nothing. opencode has no such step: its MCP server fails to start
when ssoxy is missing, and opencode shows that.

When two browsers are connected and the config names none, the deny reason also lists them and
says to pass `--browser <name>` (or set `browser` in the config file), so the agent doesn't spend a
round on `ssoxy web`'s question.

### Hook protocol, not ADR 0038's contract

ADR 0038 says every command that prints data prints `{ok, data, warnings}` under `--json` and exits
with its four classes. A hook can't: the host reads stdout as its own JSON and an exit code as its
own verdict (Claude Code blocks on `2`, Copilot on any non-zero). So `hook` has no `--json`, prints
the host's format, and **always exits `0`**, fail-open being the point. It is the second exception
after `request`: its entries in `CONTRACTS` (`hook pre-tool-use`, `hook session-start`) have no
`data` schema, with a comment saying why, and it has no golden file, because there is no envelope
to freeze. The host formats are frozen by the tests in `crates/ssoxy/tests/hook.rs`.

### Not in the plugin

- **CLI shims (`bin/` for Claude Code, `shell.env` for opencode, #162).** `ssoxy shim` already puts
  a shim on `PATH` for every host and every terminal; a second route inside each host would make
  two places that say which commands go through ssoxy.
- **Installing the binary** (#183): the plugin checks and says so.
- **opencode 2's skills through `ctx.skill`.** Its `Skill.Info` takes branded ids and a path, and
  the plugin runs with no dependency installed to make them. Skills reach opencode 2 over MCP
  (#188); opencode 1 gets them through `config.skills.paths`.

Amended 2026-12-31: with the browser closed, the hook still stops a fetch of catalog pages that
load without it ([ADR 0106](0106-public-pages-load-without-the-browser.md)).

## Answers to the issue's open questions

| Question | Answer | Evidence |
|---|---|---|
| Which calls to redirect | Fetch only for `allow` and catalog hosts; search only by opt-in | Above |
| Does Copilot's deny reason reach the model | The documentation says so ("Reason shown to the agent", "Required when decision is deny"). Not seen live | Hooks configuration, "preToolUse decision control" |
| Does Copilot read `.claude-plugin/marketplace.json` | Yes. Copilot CLI 1.0.124, with a throwaway `COPILOT_HOME`: `marketplace add`, `browse` and `install ssoxy@agent-plugins` worked on a folder with only that file. The documentation says it too. The generator still writes `.github/plugin/marketplace.json`, because VS Code's reading is only documented as "existing Copilot, Claude and legacy formats" | CLI plugin reference, "marketplace.json" |
| Can opencode install from a subdirectory | opencode 2.5.1, yes: `opencode plugin add 'git+file:///…/repo#master::path:plugins/ssoxy/opencode'` installed `ssoxy-opencode` (its `index.js` and `package.json`) and opencode loaded the entry point, which set the `ssoxy` MCP server up (it tried to start `ssoxy web mcp`). opencode 1: not verified, only 2.5.1 is installed here. If 1 can't, its install needs its own repository | `opencode plugin add --help` |
| `bin/` shims | Out of scope | Above |

## Evidence

- `crates/ssoxy/tests/hook.rs` runs the binary: each host's deny, the second try passing, the state
  file holding no URL, a catalog host with nothing allowed, no extension, a broken config, a
  tool that isn't the hook's, search off and on, fetch off, an intranet name, the extension
  connected in two browsers (a fake native host for each), arguments the binary can't read, and
  the state in `$COPILOT_PLUGIN_DATA`.
- `crates/ssoxy/src/plugin_tree.rs` writes the tree and parses its commands (above).
- `claude plugin validate` (2.1.341) passes on the generated marketplace and on `plugins/ssoxy`;
  `ajv` (draft 2020-12) accepts `plugin.json` and `mcp.json` against Agent Plugins 1.0's schemas;
  Copilot CLI 1.0.124 lists the plugin as installed from a local marketplace; `node --check` the
  opencode entry. The opencode script was run with node against the real binary, both entry points:
  it denies a `webfetch` of an allowed host once, then lets it through, ignores `bash`, and sets
  the MCP server and skills path up.
- PowerShell 7 passes stdin to a native command in `pwsh -Command 'ssoxy …; exit 0'`, and a missing
  `ssoxy` there ends in exit code 0 (the Copilot `powershell` field's shape).
- The hook's cost, a debug build on the author's machine, medians of 20 runs: 46 ms for another
  tool, 103 ms for a fetch of a host it doesn't take (it loads the catalog), 79 ms for a deny.
  `ssoxy --version` takes 16 ms. A release build is faster; not measured.

### Not verified

No host's hook ran end to end: Claude Code, Copilot and opencode were not started on a model. The
deny formats, the fail-open table and the tool names are the documentation's, cited above, and the
owner's live check (in the pull request) covers them. In particular: whether `web_fetch`'s
`toolArgs` carries `url` (the documentation names the tool, not its arguments), VS Code's tool name
(`fetch_webpage` is from its `#fetch` tool, with `urls`), and opencode's `webfetch` `args.url`.
A call whose arguments differ from those passes, which is the fail-open side.

## Consequences

- A release also publishes the plugin, once the owner sets `AGENT_PLUGINS` and the deploy key.
- A new rule for what the hook takes is an ssoxy release, not a plugin release. A plugin whose
  files need a newer ssoxy raises `MIN_VERSION`, and says so at session start.
- The config file gains `hook.fetch` and `hook.search`.
- The generator owns everything in `felipecrs/agent-plugins` but its history: the release job
  replaces the rest. A second plugin there means teaching the generator about it.
