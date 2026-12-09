# ADR 0035: `run` starts `.cmd` and `.bat` files by their bare name on Windows

Status: accepted (2026-12-09). Comes from [#184](https://github.com/felipecrs/ssoxy/issues/184),
which asks for examples that call a tool by name. Brings `run` in line with what a shim already
does (ADR 0012).

## Context

`ssoxy run … -- npx some-server` failed on Windows, because ssoxy starts the command directly and
Windows looks a bare name up as `<name>.exe` only. The docs worked around it by starting every Node
and Python tool through `mise x`, in about 30 commands. #184 wants examples that assume the tool is
installed, so the question is which installs a bare name must reach on Windows.

Measured on Windows 11 with mise 2026.12.5 (2026-12-09), reading only:

| What | Result |
|---|---|
| mise's shim folder, default `exe` mode | 104 shims, all `.exe`, none `.cmd`: the npm, GitHub-release and Cargo tools installed here (`mcp-server-everything`, `mcp-grafana`, `teamcity`, `tokensave`) alike |
| mise's `windows_shim_mode` setting | `exe` is the default. `file` writes a `.cmd` per tool, `hardlink` and `symlink` link `mise.exe` ([settings](https://mise.jdx.dev/configuration/settings.html#windows_shim_mode)) |
| Node 26.15.0 as mise installs it | `npm.cmd`, `npx.cmd` and `.ps1` copies, no `.exe` for either; `npm prefix -g` is that folder, so `npm install -g` adds `.cmd` files there |
| ssoxy 0.10.0, `npx --version`, Node's folder alone on `PATH` | exit 70, `could not find npx` |
| a shim (ADR 0012) for the same name | already found `.cmd` and `.bat` through `PATHEXT` |

So a bare name already works with mise's default shims, and fails for `npm install -g`, for the
official Node installer, and for mise itself in `file` mode.

## Decision

On Windows, `run` looks the command's first word up on the `PATH` the command will get (`--env PATH=…`
first, then ssoxy's own) with the extensions of `PATHEXT` that a process can start: `.com`, `.exe`,
`.bat` and `.cmd`. It is the lookup a shim already uses (`shim::find_program`), so a name with a
folder in it, an empty or relative `PATH` entry, and the order of the extensions behave the same in
both. A name found nowhere goes on as typed, for the system's own lookup (the system folders, the
folder ssoxy runs from).

ssoxy does not write `cmd /c` itself. Rust's `Command` runs a `.bat` or `.cmd` through `cmd.exe`
and quotes each argument for it, or refuses what it cannot quote. Checked with a `.cmd` that echoes
`%*`. A test also has one start a program with `%*`, and that program got `a b`, `c&d`,
`say "hi"`, `100%`, `x%PATH%y`, `e^f`, `x|y`, `<a>` and a trailing backslash byte for byte. What
the echoing script saw:

| Argument | What the script got |
|---|---|
| `a b`, `c&d`, `e^f`, `x|y`, `100%`, `x%USERNAME%y` | each in double quotes, nothing run or expanded |
| `say "hi"` | `"say ""hi"""` |
| `trail\` | `"trail\\"` |
| a newline | `ssoxy: could not start show: batch file arguments are invalid`, exit 70 |

Standard input and output pass through `cmd.exe`: a `.cmd` that runs `findstr "^"` echoed a line
from stdin, with and without `--mcp`. Exit codes pass through too.

The docs say the same thing in one place, [Install the tools ssoxy runs](https://ssoxy.felipecrs.com/guides/install-tools/):
a bare name works however the tool was installed, as long as its folder is on the `PATH` the
command, or the MCP host that starts ssoxy, sees.

## Considered

- **Keep `.exe` only and document `mise x`.** Every example would keep the long form, and a tool
  installed with `npm install -g` would still need it. Rejected: #184 asks for the opposite.
- **Start the command as `cmd /c <name> …` ourselves.** It finds `.cmd` files, but ssoxy would then
  own the quoting, which `cmd.exe` makes easy to get wrong (the arguments of an MCP server's
  configuration are the user's own, but `{url}` and `--env` values land in them too). Rust's
  quoting is tested and refuses what it cannot make safe.
- **Also start `.ps1`, `.js` and the other `PATHEXT` entries.** They need an interpreter and a
  policy decision (PowerShell's execution policy) that no tool in the catalog needs.

## Consequences

- A tool that ships as a `.cmd` works by name from `run`, `shim add` and every example.
- `cmd.exe` stays in the process tree, so killing ssoxy ends it through the job object as it ends
  any other child; a Ctrl+C in a terminal reaches `cmd.exe` as well as the tool, and a
  batch file asks "Terminate batch job (Y/N)?" then. That prompt is `cmd.exe`'s own, and wasn't
  tried here: running a console event test needs a window. An MCP server has no terminal, so the
  prompt doesn't come up there.
- An argument `cmd.exe` cannot take safely, such as one with a newline, fails the start with
  Rust's message instead of running.
- A `.cmd` found first on `PATH` wins over a `.exe` in the folder ssoxy runs from, which the system
  lookup would have tried before `PATH`. No tool in the catalog depends on that.
