# ADR 0062: Hermes Agent: its hook dialect, calls with several pages, a filtered environment

Status: accepted (2026-12-14). Extends [ADR 0046](0046-agent-plugins.md) (the hook and the plugin)
and [ADR 0037](0037-the-command-tree.md) (`mcp config`), and leans on
[ADR 0043](0043-ask-through-the-host.md) and [ADR 0049](0049-wait-for-the-allow.md) (how long
`ssoxy web` waits). Comes from the owner's request for better Hermes Agent support. Everything about
Hermes below was measured on 2026-12-14 with Hermes 1.0.3 (a git tag; Python 3.14, Windows 11), in
an isolated `HERMES_HOME`, without a model.

## Context

[Hermes Agent](https://github.com/NousResearch/hermes-agent) is a Nous Research agent with MCP
servers, portable plugins (Agent Plugins 1.0, the format ADR 0046 already writes), skills, and
shell hooks. What a lab found, with the commands in the pull request:

- **Which Hermes.** PyPI's `hermes-agent` is 0.19.0 (2026-07-20): `plugins install` of ours printed
  "doesn't contain plugin.yaml or __init__.py" and `plugins enable ssoxy` "not installed or
  bundled". The portable plugin support is in the GitHub releases (1.0.x), which no wheel carries.
- **The hook.** A `hooks: pre_tool_call:` entry of `config.yaml` runs a command, without a shell, and
  writes the call on its stdin: `hook_event_name`, `tool_name`, `tool_input` (a dict), `session_id`,
  `cwd`, `profile`, `extra`. Its tools are `web_extract` (`tool_input.urls`, a list) and
  `web_search` (`tool_input.query`, `limit`). It reads the answer as `{"action": "block", "message": …}`
  or `{"decision": "block", "reason": …}`, or an exit code 2 with a message on stderr. Claude Code's
  `hookSpecificOutput.permissionDecision: "deny"` is parsed as "nothing": it blocks nothing (run
  through `hermes hooks test`: "hook contributed nothing to the dispatcher"). A blocked call's result
  to the model is `{"error": "<message>"}`. A hook that prints nothing and exits 0 passes the call.
  Spawn errors and timeouts pass it too, unless the entry says `fail_closed: true`.
- **Several pages.** `web_extract` takes a list, and a model passes two or three pages in one call.
  ADR 0046's rule (a call with several URLs is none of the hook's) made the hook useless there.
- **The environment.** An MCP server gets `PATH`, `HOME`, `USER`, `LANG`, `LC_ALL`, `TERM`, `SHELL`,
  `TMPDIR`, `XDG_*`, on Windows `APPDATA`, `LOCALAPPDATA`, `USERPROFILE`, `SYSTEMROOT`, `PATHEXT`,
  `TEMP`, `TMP` and a few more, plus `HERMES_HOME`, plus the entry's `env:` block, and nothing else:
  a server test that dumped `os.environ` saw none of `SSOXY_HOME`, `SSOXY_CONFIG`, `SSOXY_NO_OPEN`,
  `DISPLAY`, `WAYLAND_DISPLAY`, `DBUS_SESSION_BUS_ADDRESS`, `FOO_LAB` that were set in the parent. An
  `env:` entry `"FOO_LAB": "${FOO_LAB}"` took the parent's value, and `"NOT_SET_LAB": "${NOT_SET_LAB}"`
  was left out, not passed as the text. A hook command, by contrast, gets the whole environment.
- **The plugin.** Hermes validates the package with no warning about the files other hosts use,
  names its server `ssoxy` (no prefix) and its tools `mcp__ssoxy__<tool>`, and its skill
  `ssoxy:ssoxy-connect`. `hermes mcp list`, `get` and `test` read only `config.yaml`, so they can't
  see the plugin's server. A `config.yaml` server of the same name replaces the plugin's, whole. A
  portable plugin can't ship a shell hook, or forward an environment variable (`${VAR}` is not
  expanded in its `mcp.json`).
- **Time.** Hermes cuts an MCP tool call at 300 s (`_DEFAULT_TOOL_TIMEOUT`), unless the server's
  entry has `timeout`.
- **A bug of ours.** The hook's message, with two browsers connected, said "pick one of
  some(chrome), some(brave)": the list was the `Debug` text of an `Option<HostBrowser>`.

## Decision

### The hook speaks Hermes: `--host hermes`

`Host::Hermes` prints `{"action": "block", "message": reason}`, the first of the two dialects Hermes'
source checks (`action` before `decision`), and the shorter. `web_extract` joins the names of a
fetch, `web_search` is already a search. Hermes has no session-start hook and no plugin file of
ours to keep current, so `session-start --host hermes` prints nothing. The hook is a line the user
writes into `config.yaml` (a plugin can't), so the plugin repository's hook files are unchanged.

### A call with several pages is stopped when one of them is ssoxy's

For Hermes only, `tool_input.urls` may hold any number of pages (the first 20 are read). Every other
host keeps ADR 0046's rule: one page is the hook's, several are not, because their tools take one
page and VS Code's `fetch_webpage` list was a rare case that nobody measured.

The other choices were to leave such a call alone (the status quo: the hook is silent for most Hermes
calls), to stop it only when all its pages are known (a model that mixes a wiki page and a public
page, the common case, gets the wiki's login page from Hermes and no redirect), or to stop it when
any is. The last wins because the cost of a stop is one more round, the second try goes through, and
the message tells the model what to do with the other pages: ask `web_extract` for those alone.

- The reason names the first known page (`ssoxy web fetch '<url>'`), and, for several pages, says
  the others are not ssoxy's to read.
- The never-loop guard keys a call by its **whole set** of pages (sorted, without repeats), the
  session, and the kind. The same call again passes, in any order. A call with the other pages only
  is a new call, and passes by itself, since no page of it is known; a call with another known page
  is stopped again, naming that page.
- The key hashes the pages, as before: the state file still holds no URL.

### The browser list

The names are those `--browser` takes (`chrome`, `brave`), taken from the value enum, and a
connected extension that didn't say which browser it is has no name to give. A test builds the list
from `Connected` values.

### `ssoxy mcp config --host hermes`

It prints YAML for `config.yaml`, with JSON's scalars (`"x"`), which are YAML too, so no YAML library and no escaping of our own: `command`, `args` as a flow list, and the two
parts that are Hermes' alone.

- **`env:`** forwards `SSOXY_HOME`, `SSOXY_CONFIG`, `DISPLAY`, `WAYLAND_DISPLAY`, `XAUTHORITY` and
  `DBUS_SESSION_BUS_ADDRESS`, each as `"NAME": "${NAME}"`. These are the variables ssoxy reads that
  the allowlist above drops (the paths ssoxy keeps its state and config in, and what lets it open a
  page on a Linux desktop). An unset one is left out by Hermes, which the lab showed, so the block
  does no harm on Windows and macOS. Not forwarded: `SSOXY_NO_OPEN`, `SSOXY_ASK`, `SSOXY_NOTIFY`
  and the other switches, which a user sets in the entry on purpose.
- **`timeout: 900`**, for every entry, a URL entry too. ADR 0043 and 0049 make a call wait, and go
  on: up to five minutes for the user to allow a site in the extension (`ANSWER_WITHIN`, the
  question included), and again at a check in a page, and then the load. Hermes' 300 s would end
  the call at the same moment the wait does, with Hermes' own text instead of ssoxy's and the
  user's click lost; ten minutes of waits and the loads fit in fifteen. A stuck call holds the agent
  longer, which is the price. This is derived from the code and Hermes' source, not measured in a
  model session: nobody ran a call that waits.
- A site with a `port` is a `url:` entry with no `env:`, as for the other hosts it names no type.
- `--json` keeps `data.config` as JSON, `{"mcp_servers": {name: {…}}}`, so ADR 0038's contract
  holds with the text on stdout in YAML. `entry()` now returns the text, the data and the note.
- `--absolute` already prints the full path. Behind a mise shim the bare `ssoxy` hung under Hermes'
  environment on the machine tried: `hermes mcp test` timed out after 30 s, with the shim at
  `…\mise\shims\ssoxy.exe` and no `MISE_DATA_DIR` in the filtered environment (it answered in 0.4 s
  with the variable, and the real binary in 0.04 s). The docs say to use `--absolute` then.

The entry's text was checked by giving it to Hermes (below), not only by tests.

### Plugin or a native entry

Both stay, and the guide says when. The plugin is one command, brings the skill, and works where
`ssoxy` needs no environment from the user. A native entry (from `ssoxy mcp config --host hermes` or
`hermes mcp add`) is the way to forward the variables, set a `timeout`, and name any site of the
config file; it also replaces a plugin entry of the same name, as Hermes defines. The plugin can't
carry the `env:` block: a portable package's `mcp.json` expands no `${VAR}`. The plugin may set a
`timeout` through its `extensions` block; it doesn't yet, because the generator writes the
manifests all hosts read and there is nothing to measure it against.

Hermes' security scan blocks the install of the published plugin on two lines of the skill's
reference pages (a `curl` with `$…_TOKEN`, a verdict "dangerous" that `--force` does not override,
and an `env | grep`, "caution"). Another change owns the text; the guide tells the user what to
pass until then.

## Evidence

| | |
|---|---|
| Tool names, one and two pages | stdin captured from `hermes hooks test` and from `tools.calls.handle_function_call("web_extract", …)`: `tool_input.urls` is a list of the pages |
| `{"action":"block"}`, `{"decision":"block"}`, exit 2 | each returned `{"error": "<message>"}` from `handle_function_call` |
| Claude's deny shape | parsed as nothing by `hermes hooks test` |
| End to end, no model | the built `ssoxy` as a `hooks:` entry (`hooks_auto_accept: true`) of a copy of the lab's `config.yaml`, with `"allow": ["wiki.example.org"]`: with the `extension` method and no extension connected, a two-page call passed; with `"method": "cookies"`, it was blocked with the message naming `https://wiki.example.org/page`, and the same call again passed |
| `mcp config --host hermes` | the printed YAML (its command swapped for a script that dumps the environment, nothing else touched) was read by `hermes mcp get` and `hermes mcp test`; the server saw `SSOXY_HOME`, `SSOXY_CONFIG`, `DISPLAY`, `WAYLAND_DISPLAY`, `DBUS_SESSION_BUS_ADDRESS`, and not the unset `XAUTHORITY` |
| Tools of the plugin | `mcp__ssoxy__fetch`, `list_actions`, `probe`, `run_action`, `search`, `search_cashback`, `search_flights`, `search_products`, `search_promos`, `search_stays`, `search_website`, and Hermes' four utility tools |

Table-driven tests keep the captured stdin in `crates/webtools/src/hook.rs` and
`crates/ssoxy/tests/hook.rs`, the YAML in `crates/core/src/mcp_config.rs` and
`crates/ssoxy/tests/mcp_config.rs`.

### Not verified

No model ran: whether a Hermes model reads the message and calls `ssoxy web fetch` or the MCP
`fetch`, whether `timeout: 900` is what a waiting call needs, how the hook behaves in a gateway
session, and anything on Linux or macOS (the allowlist for them is Hermes' source). Whether Hermes
passes a hook's block message to the model unchanged was seen through `handle_function_call`'s
result, not through a chat turn.

## Consequences

- `--host` of `hook` and `mcp config` gains `hermes`; the generated plugin tree gains the Hermes row
  of its README only; `plugins/ssoxy/hooks` and the other hosts' files don't change.
- A host-specific rule (several pages) is in `Call::parse`; if another host's tool takes several
  pages, it joins the same arm.
- The `Debug`-text bug is gone from the message every host shares.
- The guide `guides/hermes.md` carries the user steps; when the scan problem is fixed, its one
  sentence about `--force` and `plugins.scan_on_install` goes.
