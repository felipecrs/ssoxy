# ADR 0037: The command tree

Status: accepted (2026-12-09). Comes from the 0.11 audit (items 4, 16, 18, 19, 25, 27, 28 and 29)
and from #171, #159 and #174. ssoxy is before 1.0, so this renames and removes without aliases or
migrations (ADR 0029 asks for the better design). Every name below is one a host's config pins, a
script types or an agent reads, which is why it is settled once, here, in the release that breaks.

## Context

The commands grew one at a time. Three things made them hard to learn:

- **One word meant three things.** `site` named a proxy target in the config file, a web definition
  (`web site`, `search_site`, the `sites/` folder) and the browsing target of `run`. `check` was a
  catalog test in `web check` and a notification in `web actions check`. The three product
  searches were `shop`, `stay` and `flight` on the command line and `search_products`,
  `search_stays` and `search_flights` as tools, while `points_promos` and `cashback` broke the
  `search_` pattern.
- **Commands that overlap.** `ssoxy install` registered a host and #171 asked for a `setup` that
  checks it; `ssoxy serve <URL>` is `ssoxy mcp <URL>` over HTTP instead of stdio.
- **Test hooks in the shipped binary.** `--seed-cookie` (a cookie in place of a browser's), the
  hidden `probe` client, `--state-dir` and `SSOXY_STATE_DIR`, `SSOXY_ENDPOINT` were in every
  release, and `run --help` documented three flags (`--attach`, `--launch`, `--timeout`) that
  `serve` and `cookies` then refused.

## Decision

### Naming

- A **site** is a named proxy target in the config file, and only that. The definitions `ssoxy web`
  searches with are **catalog entries**, in the **catalog**. (The folder on disk and the definition
  file format keep their names until the config-format change decides theirs.)
- `ssoxy web <x>` and the MCP tool `search_<x>` are one name: `search`, `fetch` and
  `search_products`, `search_stays`, `search_flights`, `search_promos`, `search_website`,
  `search_cashback`. A command is plural when its tool is (`products`, `stays`, `flights`).
- `check` means one thing: `ssoxy web catalog check` tests entries against the real web.
  `ssoxy web actions notify` is what `actions check` was.
- A flag has one name wherever it appears: `--sort price` and `--detail full` replace `--by-price`
  and `--full`, and `--source` replaces `--store` and `--site` (the MCP tools' `sources`).
- The MCP server says `ssoxy` in `server_info`: it serves more than web tools now.

| Before | After |
|--------|-------|
| `ssoxy install --browser B` | `ssoxy setup --browser B` (and `ssoxy setup` alone checks) |
| `ssoxy serve URL --port N` | `ssoxy mcp URL --port N` |
| `ssoxy web shop`, `stay`, `flight` | `ssoxy web products`, `stays`, `flights` |
| `ssoxy web site`, tool `search_site` | `ssoxy web website`, tool `search_website` |
| tools `points_promos`, `cashback` | `search_promos`, `search_cashback` |
| `ssoxy web add FILE` | `ssoxy web catalog add FILE` |
| `ssoxy web check` | `ssoxy web catalog check` |
| `ssoxy web actions check` | `ssoxy web actions notify` |
| (none) | `ssoxy web catalog list`, `ssoxy request`, `ssoxy mcp config` |

`web site` stays a command, as `web website`, and is not folded into `search`. It answers with an
entry's own result shape (the products of a store, the places of a lodging site, or the start of a
page) where `search` answers with one shape for every engine, and `search` has one job (ADR 0029).
The longer name is the price of saying that the argument is a website and not an entry of the
catalog's `site` kind.

### `ssoxy mcp URL --port N` replaces `ssoxy serve`

`serve` was `mcp` over HTTP: the same argument, the same session, a port instead of stdio. Folding
it in leaves one command for a remote MCP server, and `serve` free for the relay of #179. A site
in the config file with a `port` key serves over HTTP, so `ssoxy mcp app` can be either, as the
site says.

The cost is two readings of `mcp`'s first argument, a site's name or the word `config`
(`ssoxy mcp config`, below). clap's `args_conflicts_with_subcommands` and `subcommand_negates_reqs`
make both parse, and `ssoxy mcp config` would shadow a site named `config`, so the config file
refuses that name, as it does a name that is no command's.

`mcp --port` takes the screen for nothing: the `capture` method, which takes the keyboard and the
mouse, is refused before anything starts. `cookies` and `request` list only the methods they can
use, as clap's own possible values, so `--help` doesn't offer one and then refuse it (`--method
capture` is a usage error naming the two). `mcp` is one command with two readings, so it lists
`capture` and refuses it for `--port`, before anything starts, saying why.

### `ssoxy setup` replaces `ssoxy install`

`setup` with no flags checks the whole chain and changes nothing: for each browser, whether the
native messaging host is registered and the extension added and connected, and for each site of the
config file that uses the extension (its `method`, else the top-level one, else the default),
whether the extension may read it: a site that reads the cookie store or captures on screen never
asks the extension, so the check has nothing to say about it. When no site uses the extension (or
the file has none and its top-level `method` isn't it), the missing host and extension are not
reported either: a Firefox user could otherwise never read "Everything works". It says in plain
words what is missing, in order,
and exits `0` or `1`. With `--browser` it first registers, as `install` did, then checks, and exits
`0`: what is left is the user's to do (allow a site, start the browser), not a failure of the
command. `uninstall` stays, with help text of its own (it said "Browser to register the host with",
because it shared `install`'s arguments), and `setup`, `uninstall` and `shim sync` take `--dry-run`,
which lists every file and registry value that would be written or removed. Everything those
commands change goes through one type, so a dry run can't miss one.

Whether a site is allowed is asked of the extension as `run` asks it for the site's cookies, with
no protocol change, so an old extension answers as it does for `run`. The check keeps only how many
cookies came back and prints that count, never a name or a value.

### One data folder

Everything ssoxy writes besides the config file is under one folder, `SSOXY_HOME` or `ssoxy` in
the OS's data folder: the unpacked extension (`extension/`), the Windows host manifests
(`hosts/`), the shims (`shims/`), the lock, the state (`state/`: the login dedupe, the capture's
screen lock, the tokens `mcp --port` gave hosts and the Wayland desktop's restore token) and what
`ssoxy web actions` remembers (`webtools/`). Before, `SSOXY_HOME` moved the config file, the shims
and the lock only, the host manifests and the extension were under the OS's data folder and the
state under its cache folder, so a test or a second install could not isolate itself without
`SSOXY_STATE_DIR`, and that variable is gone.

The screen lock is now per data folder too: two ssoxy processes with different `SSOXY_HOME` don't
share it, so they could both take the keyboard for the `capture` method at once. That is what an
isolated test wants, and nobody else sets `SSOXY_HOME` to two values on one screen.

It is a breaking change for two groups. On macOS the data folder is `~/.local/share/ssoxy` (not
`~/Library/Application Support`, as shims already were, for the space in it), so the unpacked
extension moves there and the browser, which remembers the path it loaded it from, needs the new
folder. And `mcp --port`'s tokens moved, so a host signs in once more. Both are one command,
`ssoxy setup --browser <browser> [--unpacked]`, which the release notes say.

A Windows process that runs with the package identity of a Store (MSIX) app, such as Claude
Desktop's own, may see a private copy of `%APPDATA%`, `%LOCALAPPDATA%` and `HKCU`
([#229](https://github.com/felipecrs/ssoxy/issues/229)). The config file is in the home folder,
which is not redirected. The data folder is, so such a run keeps its lock, state and log apart from
the terminal's, and what `setup` writes there is not seen by the browser: `setup` and `uninstall`
warn when `GetCurrentPackageFullName` says the process has a package identity. On the machine of
the review, the stdio MCP servers that the current Claude Desktop started (`mcpproxy.exe`,
`wsl.exe`) had no package identity, so they most likely see the real folders. The OS cache folder
is no longer used. Not verified: an extension (MCPB) server run through Desktop's own Node, and
the warning inside a real packaged ssoxy.

### Test hooks are a cargo feature

`--seed-cookie` and `SSOXY_SEED_COOKIE`, the `probe` client and `SSOXY_ENDPOINT` exist only in a
build with the `test-hooks` feature (`ssoxy`, `ssoxy-core` and `ssoxy-extension` each have it, and
`ssoxy` turns on the other two). `cargo test` enables it through the packages' own dev-dependencies,
so `mise run test` and the CI jobs that use the debug binary need nothing. A build that runs the
binary as a test client passes `--features test-hooks`: the capture e2e (`cargo xtask e2e`, the
macOS and Windows VM workflows) and the benchmarks, which say so. A release build has none of them,
and `--state-dir` is not a flag at all: core's own tests name the state folder in code, and
`SSOXY_HOME` moves it for everything else. The `probe` client is not a subcommand even with the
feature: `main` runs it before clap does, so no build lists it in `--help`.

### Positionals say what they take

`run`, `cookies`, `mcp` and `request` call their first argument `SITE`: "a name in the config
file, or its URL".

### `ssoxy request URL`

`ssoxy request` is `curl` for a site you are signed in to (#159): one request, with `-X`, `-H`,
`--data`, `--json` and `-i`, and the body on stdout. It is a `run` whose command is ssoxy itself
in request mode, as `mcp` is one with the bridge: the child sends the request to the loopback
proxy with the run's token, so the session rules are `run`'s and not a second implementation. The
cookies go to the URL's site only and are never printed, an expired session says where to sign in,
a redirect is not followed (the answer is the site's), and the child never holds a cookie.

- `-X` and `--request` set the HTTP method, as curl's do. `--method` already means how ssoxy reads
  the session, on every command that reads one, so reusing it for the HTTP verb would have the
  same flag mean two things on one line.
- It exits `22` for a status of 400 or more, curl's `--fail` code, after printing the body; `1`
  when the session expired, because ssoxy's own answer replaces the site's 401 and the user has to
  sign in (it prints nothing on stdout and says so on stderr); `70` for ssoxy's own failures and
  `2` for usage, as every command does. A script tells the site's refusal (`22`) from what the
  user must do (`1`) and from a failure (`70`). A body past 64 MiB is refused, not cut.
- `Authorization`, `Cookie`, `Host`, `Content-Length` and `Proxy-Authorization` can't be set: the
  session is the credential, and the proxy uses `Authorization` for its own token.
- The hidden `probe` was not folded in. It sends one request too, but it is a test client: its
  output is a line format the tests parse (`STATUS`, `LOCATION`, `SETCOOKIE`), it takes flags that
  exist to provoke the proxy (`--bad-host`, `--send-origin`, `--sleep-secs`), and it must stay a
  separate thing from a command users run.

### `ssoxy mcp config SITE --host H`

Each MCP host has its own file and format, and #174 asked for ssoxy to write the entry for a site,
the other way round from accepting a host's entry in ssoxy's config (which stays its own syntax,
JSONC with `sites`, with no paste-compatibility). `ssoxy mcp config` prints the entry on stdout and
where it goes on stderr: a stdio server that starts `ssoxy run SITE` for a site that is an MCP
server (`"mcp": true`), or `ssoxy mcp SITE` for a remote one, or an HTTP entry for a site with a
`port`. It writes no file and prints no URL, token or cookie: the host starts `ssoxy`, and ssoxy
reads the site from its config.

The formats, from each host's docs, read on 2026-12-09:

| `--host` | File | Servers under | `type` | Source |
|----------|------|---------------|--------|--------|
| `claude-code` | `.mcp.json`, or `~/.claude.json` | `mcpServers` | optional for stdio (no `type` is read as stdio); `http` for a URL | [Claude Code: MCP](https://code.claude.com/docs/en/mcp) |
| `vscode` | `.vscode/mcp.json`, or `MCP: Open User Configuration` | `servers` | `stdio` or `http`, required | [VS Code: MCP configuration reference](https://code.visualstudio.com/docs/agents/reference/mcp-configuration) |
| `cursor` | `.cursor/mcp.json`, or `~/.cursor/mcp.json` | `mcpServers` | `stdio` in the table of fields, required there, absent in the examples; none for a URL | [Cursor's MCP page](https://cursor.com/docs/context/mcp), which redirects (308) to [docs.grok.com](https://docs.grok.com/build/agents-window/mcp) |
| `claude-desktop` | `claude_desktop_config.json` (Settings, Developer, Edit Config) | `mcpServers` | none in the examples | [Connect to local MCP servers](https://modelcontextprotocol.io/docs/develop/connect-local-servers) |

Where the docs disagree or leave a choice, the entry is the one every host accepts: VS Code and
Cursor get `"type": "stdio"` (VS Code requires it, and Cursor's table lists it as required), Claude
Code and Claude Desktop get none. Claude Desktop doesn't connect to a URL from its file (a remote
server goes in under Settings, Connectors, as the same docs say), so a site with a `port` is
refused there with that advice.

Two things in the docs are moving, and the guide says so. VS Code now describes `.vscode/mcp.json`
as the file of its "Local harness", deprecated, to be removed in February 2027, and says to use
the `.mcp.json` of the Copilot harness for new configurations. That is Claude Code's format, so
`--host claude-code` prints it. `--host vscode` stays on the file the editor opens today
(`MCP: Open User Configuration`), and moves when it is removed. The Cursor docs moved to a Grok
Build page that still documents Cursor's paths; its field table and its examples disagree on
`type`, which is why `cursor` writes it. The details of the last two rows come from page text that
was cut off in the fetch; they were not checked against a running host.

## Consequences

- Every script, CI file and host config naming `install`, `serve`, `web shop|stay|flight|site|add|check`,
  `actions check`, `--by-price`, `--full`, `--store`, `--site`, `SSOXY_STATE_DIR` or the old tool
  names breaks. The release notes list them, and the docs are rewritten in this change.
- A site can't be named `config`, and a site with a `port` makes `ssoxy mcp <site>` serve over HTTP.
  Both are documented.
- `crates/ssoxy/tests`, the benchmarks and CI that run the binary as a client need
  `--features test-hooks`. A developer who builds `ssoxy` by hand and wants `--seed-cookie` passes
  it.
- The MCP tools' inputs say `sources` while their outputs still have `stores[]` and `sites[]` until
  the JSON contract change renames them, and `list_actions` and `run_action` still take `site`.
- `INSTALL_FROM_STORE` is still `false`, so `setup --browser` still writes the extension unpacked
  until it is listed (the TODO on `INSTALL_FROM_STORE`).

## Evidence

- `mcp config` makes the host-by-host table above a test: the four formats, a URL, a site, a site
  with a `port`, and each refusal (`crates/ssoxy/tests/mcp_config.rs`).
- `request` is tested through the real binary against the fake upstream: the session reaches the
  site and ssoxy's token doesn't, a body makes a POST, `@file`, `--json`, `-i`, exit `22` on a 404,
  exit `1` on an expired session, and the refused headers (`crates/ssoxy/tests/request.rs`).
- `clap` can't build a flattened required argument when the subcommand that negates it is used:
  `Option<flatten>` still tries to build the struct, because an argument with a default (`--ask`)
  puts the group in the matches. `ssoxy mcp config` failed with "required argument `url`" until
  the site became an `Option` that clap still requires (`McpArgs::url`).
- A build with no features (`cargo build -p ssoxy`, 2026-12-09) has no hook: `run --seed-cookie a=1`
  and `run --state-dir x` answer "unexpected argument", and `probe` answers "unrecognized
  subcommand". The same line with the feature gets past the parser.
- `mise run check`, the crates' tests and the site build pass; the capture e2e and the browser
  tests are CI's.
