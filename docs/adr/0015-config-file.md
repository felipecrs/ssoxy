# ADR 0015: One config file names the sites, and dotfiles can keep it

Status: accepted (2026-12-03). Amended by ADR 0025 (2026-12-05): `method` picks a method inside the one `ssoxy` binary, not the binary that runs the site.

## Context

Everything ssoxy knows about a site comes from the command line. An MCP host's config repeats the
whole line (`ssoxy-extension mcp https://mcp.example.org/mcp --login-url https://example.org`), a
`run` repeats `--browser brave --env 'TEAMCITY_TOKEN={token}' --env 'TEAMCITY_URL={url}'`, and the
shims of ADR 0012 keep their `run` arguments in `shims.json`, a file that `shim add` writes, in a
different directory on each OS, next to the path of the binary that made the shim. Nothing sets a
default browser.

People who keep their setup in a dotfiles repository link the same files into every machine. For
ssoxy that wants:

- one path on every OS, so the repository links one file to one place;
- a file a person writes and comments, which ssoxy may edit (`shim add`) without dropping the
  comments, reordering it, or replacing the link with a copy;
- nothing in it that belongs to one machine, such as where a binary is installed;
- mistakes caught where they are, with the line, and an editor that knows the keys.

[MCPProxy's #2122](https://github.com/smart-mcp-proxy/mcpproxy-go/pull/2122) solved the same problem
for its own `mcp_config.json`: JSONC accepted, saves that patch only the members that changed and
keep comments, order and line endings, no write when nothing changed, defaults never written,
writes through a link the user owns, and a generated JSON Schema named in `$schema`.

### Where other command-line tools keep their config

| Tool | File | Override | On Windows |
|------|------|----------|------------|
| [mise](https://mise.jdx.dev/configuration.html#global-config-config-mise-config-toml) | `~/.config/mise/config.toml` | `MISE_CONFIG_DIR`, `MISE_GLOBAL_CONFIG_FILE`, `XDG_CONFIG_HOME` | the same `~/.config/mise` (`%USERPROFILE%\.config\mise`); its data in `%LOCALAPPDATA%\mise` ([directories](https://mise.jdx.dev/directories.html)) |
| [starship](https://starship.rs/config/) | `~/.config/starship.toml` | `STARSHIP_CONFIG` | the same `~/.config/starship.toml`; the file may name a `"$schema"` |
| [GitHub CLI](https://cli.github.com/manual/gh_help_environment) | `~/.config/gh/config.yml` | `GH_CONFIG_DIR`, then `XDG_CONFIG_HOME` | `%AppData%\GitHub CLI` |
| MCPProxy | `~/.mcpproxy/mcp_config.json` | `--config` | the same |

mise and starship, both cross-platform tools whose users often keep dotfiles, use `~/.config` on
every OS. The [XDG Base Directory spec](https://specifications.freedesktop.org/basedir-spec/latest/)
says `XDG_CONFIG_HOME` must be absolute and a relative one is to be ignored.

### Format: JSONC or TOML

Both have a Rust crate that edits a file in place and keeps its comments: `jsonc-parser`'s
[CST](https://docs.rs/jsonc-parser/0.34.0/jsonc_parser/cst/index.html) and
[`toml_edit`](https://docs.rs/toml_edit/0.25.21/toml_edit/). What each adds to a binary that has
`serde` and `serde_json` already, as every ssoxy binary does, measured on a scratch crate that
parses a file into a struct and edits a member, built with the workspace's release profile
(`opt-level = "z"`, LTO, one codegen unit, `strip`, `panic = "abort"`), Windows x64, Rust 1.100:

| Build | Size | Added |
|-------|-----:|------:|
| `serde` + `serde_json` | 179,200 B | |
| + `jsonc-parser` 0.34 (`cst`, `serde`) | 301,568 B | +122 KB |
| + `toml_edit` 0.25 (`serde`) | 341,504 B | +162 KB |

JSONC is smaller, and it is what MCP hosts and editors use: an MCP host's config is JSON, so a user
copies between the two without translating, and VS Code checks a JSON file against the schema its
`$schema` names with nothing installed. TOML reads better in one place, literal strings: a
Windows path is `'C:\tools\tc.exe'` there and `"C:\\tools\\tc.exe"` in JSON. A site's `command`
is the only value that holds a path, and usually it holds none.

## Decision

### The file and where it is

`config.jsonc`, found in this order:

1. `SSOXY_CONFIG`, the file itself;
2. `$SSOXY_HOME/config.jsonc`, as the tests and a scratch setup use;
3. `$XDG_CONFIG_HOME/ssoxy/config.jsonc` when `XDG_CONFIG_HOME` is absolute;
4. `~/.config/ssoxy/config.jsonc`, on Linux, macOS and Windows alike.

`SSOXY_CONFIG` and `SSOXY_HOME` must be full paths: a relative one would name another file in each
directory a shim runs from, so ssoxy refuses it. ssoxy looks for the file only when a command reads
it, so `--help`, `--version` and a `run` with a URL work for a user with no home directory.

A dotfiles repository links one file to one path on every machine, as with mise and starship. On
Windows a symbolic link needs Developer Mode or an administrator. Even with Developer Mode on,
Windows PowerShell 5.1's `New-Item -ItemType SymbolicLink` still fails with "Administrator privilege
required for this operation", while PowerShell 7 and `mklink` make the link (tested on the machine
below). Without Developer Mode, a directory junction from `~/.config/ssoxy` into the repository
needs no rights at all, and works since the file inside it is an ordinary file. A hard link does
not: `git checkout` replaces the file, so after checking out a newer commit the repository had the
new text and the hard link the old one (tested with Git for Windows), and ssoxy's write-and-rename
would do the same.

What belongs to the machine goes elsewhere, never in the file:

| | Linux | macOS | Windows |
|-|-------|-------|---------|
| Shims, `binaries.json`, `config.lock` | `~/.local/share/ssoxy` | `~/.local/share/ssoxy` | `%LOCALAPPDATA%\ssoxy` |

`SSOXY_HOME` moves these too. `binaries.json` records where each method binary was when it last made
a shim here, so a shim of `ssoxy-extension` that `ssoxy-cookies shim sync` makes still runs
`ssoxy-extension`. ADR 0012's `shims.json` is gone.

### What it holds

```jsonc
{
  "$schema": "https://raw.githubusercontent.com/felipecrs/ssoxy/master/schema/config.schema.json",
  // Defaults for every site and every run.
  "method": "extension",
  "browser": "brave",
  "sites": {
    // In an MCP host: ssoxy-extension mcp atlassian
    "atlassian": {
      "url": "https://mcp.atlassian.com/v1/mcp",
      "login-url": "https://example.atlassian.net"
    },
    // `teamcity` runs the real teamcity through ssoxy.
    "teamcity": {
      "url": "https://teamcity.example.org",
      "env": {"TEAMCITY_URL": "{url}", "TEAMCITY_TOKEN": "{token}"},
      "shim": true
    },
    // ssoxy-cookies run grafana -- grafanactl resources list
    "grafana": {
      "url": "https://grafana.example.org",
      "method": "cookies",
      "browser": "chrome",
      "env": {"GRAFANA_SERVER": "{url}", "GRAFANA_TOKEN": "{token}"}
    }
  }
}
```

- Sites by name. Where `run`, `mcp` and `cookies` take the URL, they take a site's name, and the
  site's settings become flags. `serve` (ADR 0014) joins them when it lands. The map is `sites`,
  not `profiles`, because `ssoxy-cookies` already has `--profile` for the browser profile.
- A site's keys are the flags of the same name (`login-url` is `--login-url`, `env` is one `--env`
  per variable), so one site serves `run` and `mcp` alike: a binary uses the keys its subcommand has
  flags for and skips the rest. Which subcommand takes which key comes from each binary's own `clap`
  parser, so there is no table of them to keep; a new flag takes one field in the `Site` type,
  which puts it in the schema too.
- A flag given on the command line wins, then its environment variable (`SSOXY_ASK`, `SSOXY_NOTIFY`,
  `SSOXY_QUIET`), then the site, then the top-level default, then the built-in default. A typed
  flag also wins over the file's value of a flag it excludes: a typed `--launch` drops the site's
  `"attach": true`, and a typed `--attach` its `"launch": true`.
- The top level holds only what makes sense for every site: `method`, `browser`, `ask`, `notify`,
  `quiet`.
- `method` says which binary runs the site. Another binary refuses it, so `ssoxy-cookies run
  atlassian` says to use `ssoxy-extension` instead of reading the wrong store, and `ssoxy-cookies
  shim add atlassian` says to run `ssoxy-extension shim add atlassian`.
- `env` values take `--env`'s placeholders, `{token}`, `{url}` and `{proxy}` (ADR 0013), and hold
  no secret. The command's own token stays where ADR 0013's recipes put it, in the tool's config or
  the MCP host's `env` block, which the command inherits through ssoxy; the file is meant for a
  dotfiles repository, which may be public. A typed `--env` replaces the site's variable of the
  same name, ignoring case on Windows, where variable names are case-insensitive; otherwise `run`
  would still see the site's `{token}` or `{proxy}` beside the typed value.
- `command` is what `run <site>` runs when no `--` follows, and what the shim runs. It defaults to
  the site's name. Its program is a name that `PATH` finds, a full path, or a path under `~/` (also
  `~\` on Windows), which ssoxy expands to the home directory, so one file serves every machine.
  Another relative path, such as `bin/tool`, is refused: a shim runs in whatever directory the user
  is in, so it would start a different program in each, and a checkout's own `bin/tool` would get
  the token. `shim add` saves a program under the home directory as `~/...`.
- `"shim": true` declares the shim, named after the site (below). `run <site>` of such a site sets
  `SSOXY_SHIM=<site>` for its command, as the shim's own run does, so a `command` that finds the
  shim on `PATH` runs the real program instead of a second ssoxy.
- The hidden test hooks `--seed-cookie` and `--no-open` are no keys: tests give them on the command
  line, or for a shim's run as `SSOXY_SEED_COOKIE` and `SSOXY_NO_OPEN`.

### Shims are declared, and `shim sync` makes them

How a shim runs stays as ADR 0012 says. Where it is declared changes:

- A shim is a site with `"shim": true`. The shim file's name is the site's name, and its `run` is
  the site.
- `shim add <name>` sets `"shim": true` on an existing site and changes nothing else in it. It
  refuses a site that another binary runs, by its own `method` or the file's, and says to run that
  binary's `shim add`; it refuses a site with no `method` anywhere too.
- `shim add <name> <url> [run options] [-- <command>...]` writes a new site from the options typed,
  never a default: a `browser` at the top of the file stays there, and the binary's parser checks the
  site's whole `run` line with the defaults in it. It writes the method binary that ran it as the
  site's `method`, unless the file's top-level `method` already names that binary. It refuses a
  site the file has already, in any letter case: `shim add <name>` makes that one a shim, and an
  edit changes it.
- `shim remove <name>` removes `"shim"` and the shim file; the site stays.
- `shim sync` makes the shim of every site that asks for one, removes shim files that no site asks
  for, and records this binary in `binaries.json`. When it read no file, say because `SSOXY_CONFIG`
  has a typo, it removes nothing. On a new machine, after linking the dotfiles and
  installing the binaries, `<binary> shim sync` once per method binary in use makes every shim.
- `shim list` shows each declared shim and what stops it from working, including a missing shim
  file ("run `ssoxy-extension shim sync`") and a shim file no site asks for.
- A shim whose site is gone stops and says so, instead of running as ssoxy under the tool's name.

### Writing

ssoxy writes the file only when a command changes it (`shim add`, `shim remove`), never when it
reads it, and:

- edits it through `jsonc-parser`'s CST, setting only the members whose value differs, so every
  other member keeps its comments, order and layout. Inserted members follow the file's indentation
  and newline (CRLF stays CRLF), a new site's keys go `url` first and the rest by name, and a
  removed member takes the comment lines directly above it, never a comment that ends the line
  before it, such as `"browser": "chrome" // work laptop` or `{ // note`. A UTF-8 byte order mark
  stays, and an empty or comment-only file takes an edit like any other. New members go in one
  order in every binary, `url` first and then by name, whatever order serde_json keeps. One layout
  change remains: `jsonc-parser` puts each member of an object written on one line, such as
  `"env": {"A": "1"}`, on its own line when it adds a member to it;
- writes nothing when the edit changes nothing;
- never writes a default: a site holds only the keys `shim add` was given;
- checks the result before writing it: the edited text must parse as a config, and the shim's
  `run` must pass the binary's own parser, or nothing is written;
- writes a new temporary file next to the target (created only if no file of that name exists, so
  a file or link someone put there can't receive the text), with the target's permissions from the
  moment it is created, flushes it to disk and renames it into place, so a reader or a crash never
  leaves half a file. A crash between the two leaves the temporary file, `.config.jsonc.<pid>.<n>.tmp`,
  which a dotfiles repository then shows as untracked;
- follows every symbolic link along the path, the directories' as well as the file's (dotfiles link
  `~/.config/ssoxy` as often as the file), and writes the file the path ends at, so the link into
  the dotfiles repository stays a link. On Unix it follows only links that the user or root owns,
  as MCPProxy does for the file, since whoever owns a link chooses which file ssoxy writes; where
  MCPProxy replaces another user's link with a regular file, ssoxy refuses and says so. It also
  refuses to write a file another user owns, as under `sudo`, where the rename would hand the
  user's file to root. Windows has no owner check yet (`shortcut:` in the code);
- stops at a link to nothing, `<link> links to <target>, which doesn't exist`, when it reads the file
  as well as when it writes it: a dotfiles checkout that isn't there yet is not an empty config, and
  no directory is made through the link;
- holds `config.lock`, in the machine's directory rather than beside a file that may be in a
  repository, while it changes the file or the shims.

A new file names the schema and holds only what the command wrote.

### Validation

The file is checked when a command reads it, once per call.

A key ssoxy doesn't know is skipped, with a warning on stderr, unless the run is quiet as shims are
by default, that names the file and where the key is: ``ssoxy: /home/me/.config/ssoxy/config.jsonc: unknown key `sites.a.browsr` on line 3 column 36,
skipped: a typo, or a key from a newer ssoxy``. Dotfiles share one file between machines that
update ssoxy at different times, so a key that a newer version adds must not stop an older one.
[starship](https://github.com/starship/starship/blob/master/src/config.rs) logs "Unknown key" and
carries on, Cargo warns of an "unused manifest key", and MCPProxy skips them without a word
(`json.Unmarshal` in
[`internal/config/loader.go`](https://github.com/smart-mcp-proxy/mcpproxy-go/blob/40e7df7db8b52eb5c7fccb8b641f2deb2aef3938/internal/config/loader.go#L368)).
The schema still has `additionalProperties: false`, so an editor marks the typo as it is typed.
[serde_ignored](https://docs.rs/serde_ignored) names the skipped keys, as it does for Cargo, and
the position comes from the file's syntax tree.

Anything else wrong stops the command with exit code 70 and the file's path, and these errors also
give the line and column:

- values: a browser, method, `ask`, `notify` or `devtools` value is the flag's own value, and a wrong
  one lists them (``unknown value `brve`, expected one of chrome, edge, brave, chromium, vivaldi,
  firefox on line 4 column 14``); `url` must be an `http` or `https` URL and `login-url` and
  `capture-url` URLs; a `command`'s program follows the rules above; and an `env` name must be one
  `--env` can set, not empty and without `=` (jsonc-parser places that error at the `env` object,
  not the name). These are checked while the parser reads the string,
  which is what gives them their position. A value of the wrong type, such as a string for `port`,
  gets serde's message at its position too;
- a site's name must be a command's name, not starting with `.`, `-` or `ssoxy`; the error points
  at the name;
- a value the subcommand refuses: `"browser": "firefox"` at the top of the file suits
  `ssoxy-cookies`, but `ssoxy-devtools run <site>` stops and says the site gets it from the top of
  the file, where, and that the site should have a `browser` of its own;
- syntax: JSONC as VS Code takes it, comments and trailing commas and nothing looser.

Errors that come from the whole `run` line, not one value, name the file but no line: a site another
binary runs, and `shim add`'s check of the line with its binary's parser, such as a missing
`--browser`. `shim add` and `shim remove` read the file as it is before they change it, so an error
or warning there names the file and its own lines, never the edit.

Only `run`, `mcp` and `cookies`, the `shim` commands and the shims read the file, so a broken file
leaves the top-level `--help`, `--version` and the extension's native host working, but not
`run --help`.

The JSON Schema in `schema/config.schema.json` is generated from the same Rust types by
[schemars](https://graham.cool/schemars/) in a unit test, which fails when the committed file
differs; `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-core schema` writes it. `schemars` is an optional
feature that only the tests turn on, so the binaries don't carry it. The file's `$schema` and the
schema's `$id` point at the default branch's copy on raw.githubusercontent.com, as MCPProxy does:
`shim add` writes the URL once into a new file, and a release's URL would go stale at the next
upgrade.

### Per-machine differences

None in the file. A dotfiles manager already does this (chezmoi templates, yadm alternates), a
machine can point `SSOXY_CONFIG` at another file, and the environment variables above override the
file per machine. The difference most likely to come up is the browser: Brave on one machine,
Chromium on another. The extension method needs no browser setting, and a site can name its own.
If a per-machine browser turns out to be needed, an `SSOXY_BROWSER` variable beside `SSOXY_ASK` is
the smallest way.

## Cost

Release builds of master at 77ed920 and of this change:

| Binary | Windows | Linux |
|--------|--------:|------:|
| `ssoxy-cookies` | 5,447,168 → 5,642,240 B (+195 KB) | 6,163,952 → 6,383,600 B (+220 KB) |
| `ssoxy-extension` | 2,967,552 → 3,181,568 B (+214 KB) | 3,834,592 → 4,058,000 B (+223 KB) |

`jsonc-parser` alone took 122 KB of that on a scratch crate (the format table above).

Each `run`, `mcp` or `cookies` call and each shim call reads the file once; a shim read
`shims.json` before. Windows 11 and WSL2 (kernel 6.18) on a Ryzen 7 5800X, the same `run` line with a
seeded jar, no browser read, typed and through a shim, the four cases taken in turn so load hits
them alike (`measure-shim-ab.ps1` and `measure-linux-ab.sh` below). Windows n=61 at 56–60% CPU load
from other builds, Linux n=101:

| Case | Windows median (round 1, 2) | Linux median (round 1, 2) |
|------|----------------------------:|--------------------------:|
| `run`, master | 39.7, 40.3 ms | 26.06, 25.16 ms |
| `run`, config file | 40.0, 40.9 ms | 26.37, 25.27 ms |
| shim, master | 43.0, 44.8 ms | 26.07, 25.31 ms |
| shim, config file | 44.5, 45.4 ms | 26.30, 25.34 ms |

The file adds up to 1.5 ms to a call on Windows and 0.3 ms on Linux, about what one round differs
from the next. Three earlier Windows rounds at 100% load moved the medians by 20 ms, while their
minimums still put the config file 0.3 to 1.8 ms behind. The build measured parsed the file twice
per shim call; it now parses it once, so the shim rows are an upper bound.

<details>
<summary>measure-shim-ab.ps1</summary>

```powershell
param([Parameter(Mandatory)][string]$Before, [Parameter(Mandatory)][string]$After, [int]$N = 31)
# What a shim call costs before and after the config file: for each build, the `run` typed and the
# same run through a shim, all four taken in turn so load hits them alike. Seeded jar, no browser read.
$env:SSOXY_NOTIFY = 'never'; $env:SSOXY_ASK = 'never'
Remove-Item Env:SSOXY_CONFIG, Env:XDG_CONFIG_HOME -ErrorAction Ignore
$oldPath = $env:Path
$tmp = Join-Path $PSScriptRoot "measure-ab-$PID"
$env:SSOXY_STATE_DIR = Join-Path $tmp 'state'
New-Item -ItemType Directory -Force $env:SSOXY_STATE_DIR | Out-Null
$site = 'https://ssoxy-measure.invalid'
$opts = @($site, '--browser', 'brave', '--env', 'T={token}', '--env', 'U={url}')
# Test hooks: typed on a `run`; a site of the new build has no key for them, so its shim's run gets
# them from the environment.
$hooks = @('--seed-cookie', 'a=b', '--no-open')
$env:SSOXY_SEED_COOKIE = 'a=b'; $env:SSOXY_NO_OPEN = '1'
$cmd = (Get-Command cmd.exe).Source
$builds = [ordered]@{ before = $Before; after = $After }
$cases = [ordered]@{}
foreach ($b in $builds.Keys) {
  $home_ = Join-Path $tmp $b
  $bin = Join-Path $home_ 'bin'
  New-Item -ItemType Directory -Force $bin | Out-Null
  Copy-Item $builds[$b] (Join-Path $bin 'ssoxy-cookies.exe')
  $env:SSOXY_HOME = $home_
  $add = if ($b -eq 'before') { $opts + $hooks } else { $opts }
  & (Join-Path $bin 'ssoxy-cookies.exe') shim add "my$b" @add -- $cmd /d /c exit 0 2>&1 | Out-Null
  $exe = Join-Path $bin 'ssoxy-cookies.exe'
  $shim = Join-Path $home_ "shims\my$b.exe"
  $cases["$b run"] = @{ home = $home_; block = { param($e) & $e run @opts @hooks -- $cmd /d /c exit 0 2>$null }.GetNewClosure(); arg = $exe }
  $cases["$b shim"] = @{ home = $home_; block = { param($e) & $e 2>$null }; arg = $shim }
}
$ms = @{}
foreach ($k in $cases.Keys) {
  $c = $cases[$k]; $env:SSOXY_HOME = $c.home
  $ms[$k] = [Collections.Generic.List[double]]::new()
  & $c.block $c.arg | Out-Null
  if ($LASTEXITCODE -ne 0) { "warm-up of '$k' exited $LASTEXITCODE" }
}
for ($i = 0; $i -lt $N; $i++) {
  foreach ($k in $cases.Keys) {
    $c = $cases[$k]; $env:SSOXY_HOME = $c.home
    $ms[$k].Add((Measure-Command { & $c.block $c.arg | Out-Null }).TotalMilliseconds)
  }
}
foreach ($k in $cases.Keys) {
  $s = $ms[$k] | Sort-Object
  '{0,-14} median {1,6:N1} ms  min {2,6:N1} ms  (n={3})' -f $k, $s[[int]($N / 2)], $s[0], $N
}
"links: before $((Get-Item (Join-Path $tmp 'before\shims\mybefore.exe')).LinkType), after $((Get-Item (Join-Path $tmp 'after\shims\myafter.exe')).LinkType)"
$env:Path = $oldPath
Remove-Item -Recurse -Force $tmp
```

</details>

<details>
<summary>measure-linux-ab.sh</summary>

```bash
#!/bin/bash
# What a shim call costs before and after the config file, on Linux: for each build, the `run` typed
# and the same run through a shim, all four taken in turn so load hits them alike. Seeded jar, child
# `true`, no browser read. Usage: measure-linux-ab.sh <before ssoxy-cookies> <after ssoxy-cookies> [N]
BEFORE=$1 AFTER=$2 N=${3:-31}
export SSOXY_NOTIFY=never SSOXY_ASK=never
unset SSOXY_CONFIG XDG_CONFIG_HOME
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
export SSOXY_STATE_DIR=$tmp/state
site=https://ssoxy-measure.invalid
opts=("$site" --browser chromium --env 'T={token}' --env 'U={url}')
# Test hooks: typed on a `run`; a site of the new build has no key for them, so its shim's run gets
# them from the environment.
hooks=(--seed-cookie a=b --no-open)
export SSOXY_SEED_COOKIE=a=b SSOXY_NO_OPEN=1
SSOXY_HOME=$tmp/before "$BEFORE" shim add mybefore "${opts[@]}" "${hooks[@]}" -- true 2>/dev/null || { echo "shim add failed (before)"; exit 1; }
SSOXY_HOME=$tmp/after "$AFTER" shim add myafter "${opts[@]}" -- true 2>/dev/null || { echo "shim add failed (after)"; exit 1; }
declare -A ms
run_case() { # name
  case $1 in
    'before run') SSOXY_HOME=$tmp/before "$BEFORE" run "${opts[@]}" "${hooks[@]}" -- true ;;
    'before shim') SSOXY_HOME=$tmp/before "$tmp/before/shims/mybefore" ;;
    'after run') SSOXY_HOME=$tmp/after "$AFTER" run "${opts[@]}" "${hooks[@]}" -- true ;;
    'after shim') SSOXY_HOME=$tmp/after "$tmp/after/shims/myafter" ;;
  esac >/dev/null 2>&1
}
cases=('before run' 'before shim' 'after run' 'after shim')
for c in "${cases[@]}"; do run_case "$c" || echo "warm-up of '$c' failed"; done
for _ in $(seq "$N"); do
  for c in "${cases[@]}"; do
    t0=$(date +%s%N); run_case "$c"; t1=$(date +%s%N)
    ms[$c]+="$(( (t1 - t0) / 10000 )) "
  done
done
for c in "${cases[@]}"; do
  sorted=($(printf '%s\n' ${ms[$c]} | sort -n))
  med=${sorted[$((N / 2))]} min=${sorted[0]}
  printf '%-12s median %4d.%02d ms  min %4d.%02d ms  (n=%d)\n' "$c" $((med / 100)) $((med % 100)) $((min / 100)) $((min % 100)) "$N"
done
uname -r; nproc; grep -m1 'model name' /proc/cpuinfo
```

</details>

## Left out

- Reading `shims.json`. ssoxy is before 1.0; `shim list` and a shim whose site is gone say what to
  do.
- Writing MCP hosts' configs: a host's line names the site (`ssoxy-extension mcp atlassian`) and
  stays the user's.
- A `config get/set` command: the file and its schema are the interface.
- Registering the schema in [SchemaStore](https://www.schemastore.org/), so editors find it without
  `$schema`.
- Environment variables inside the file's values.

## Consequences

- One linked file sets up ssoxy on a new machine: install the binaries, run `shim sync`.
- MCP host configs and `run` lines shrink to the site's name.
- The binaries grow by about 200 KB, and a call by up to 1.5 ms on Windows and 0.3 ms on Linux
  (see Cost).
- Breaking: `shims.json` is no longer read, `shim add` writes the config file, and the shims'
  files and `binaries.json` live in the data directory on every OS. `shim add <name> <url>` no
  longer replaces a site; edit the file instead.
