# ADR 0051: A terminal dashboard on `ssoxy` with no command

Status: accepted (2026-12-10); amended by [ADR 0059](0059-dashboard-is-cheap-live-clickable-and-narrow-safe.md)
(the dashboard now captures the mouse, which "no mouse capture" and the rejected alternative below
left out); [ADR 0052](0052-dashboard-configures-everything.md) adds the
Settings, Extension, Catalog and Actions tabs and makes the crate depend on `ssoxy-webtools`. Follows the dashboard of `mmate`
([ADR 0019 there](https://github.com/felipecrs/mmate/blob/master/docs/adr/0019-terminal-dashboard.md)).
Builds on [ADR 0038](0038-one-output-contract.md) (the output contract),
[ADR 0042](0042-local-log.md) and [ADR 0044](0044-rotation-reader-and-events.md) (the log; this ADR
amends 0044 where it says a command writes one line, when it ends: see "What is in use now"),
[ADR 0040](0040-one-allow-list.md) (the allow list) and
[ADR 0029](0029-cheap-to-maintain.md) (what is cheap to keep).

## Context

Everything ssoxy knows about itself is in files and in a few commands: the config file, the allow
list in it, `log.jsonl`, the browsers' native messaging registrations and the answer of
`ssoxy setup`. To see what ssoxy did you run `ssoxy log`, to see whether the extension is connected
you run `ssoxy setup`, to allow a host you run `ssoxy allow add`, and to change how one site reads
your session you edit a JSONC file. Nothing shows what is in use right now: a command that keeps
running (`run`, `mcp`, `web mcp`) writes its one log line when it ends, and a killed one writes none.

The owner asked for one place where a person sees what ssoxy is doing, checks that it is set up,
audits what it did, and changes the settings, without leaving the terminal.

## Decision

`ssoxy` with no command, when stdin **and** stdout are terminals, opens a dashboard. In a pipe or a
script it prints the help and exits 2 as before, so nothing that calls it breaks. The same happens
when the terminal passes `is_terminal` but cannot be put in raw mode (below): the help, a line on
stderr saying why, and exit 2. `ssoxy tui` is the
same command by name (for `--help`, the docs and the reference); without a terminal it is a usage
error: exit 2, and the envelope of ADR 0038 for an argument error.

**It is for people.** The dashboard changes the allow list from a keyboard, which makes it a human
tool: a person looks at the screen, sees which host, and presses a key. It refuses to start without
a terminal on stdin and stdout, so a script, an MCP host or an agent that runs `ssoxy` through
pipes (what they do by default) gets the help and learns from the error where the commands are, and
never a screen to drive. This is a guard against the dashboard being driven by accident or through
a pipe, not a new security boundary; see Consequences.

### The tabs

The tab set comes from what ssoxy records and configures (see Evidence), not from what other
dashboards have. Phase 1 has four tabs:

| Tab | Shows | Reads | Changes |
|-----|-------|-------|---------|
| **Services** | what is running through ssoxy now; the extension in each browser; how each site's session and `ssoxy web` read it; the sites and MCP clients that used ssoxy in the last 5 minutes, hour or 24 hours, with how it ended | the log, the config file, the extension host's `status` answer | nothing |
| **Sites** | each site of the config file with its method, browser and whether `allow` lets it use your session; the allow list; the hosts turned away lately | the config file and the log | `allow` (add, remove) and a site's `method` and `browser`, with a prompt or a yes first |
| **Log** | every line of `log.jsonl`, newest first, with filters by word, kind and result, follow mode and the line itself | the log | nothing |
| **Health** | the files' checks (config parses, `allow` is not empty, sites that would fail, log size, browser profile folders) and the check of `ssoxy setup` | the config file, the log, `ssoxy setup --json` in a hidden child | nothing |

Adding a tab is one module in `crates/tui/src/tabs/` and four lines in `tabs/mod.rs`; the file says
which. Later phases bring Settings (every key of the config file), Catalog (the site files of
`ssoxy web`), Actions (what `ssoxy web actions` lists and ran) and Extension (permissions per
browser).

### Where it lives

A crate of its own, `ssoxy-tui`, called from `crates/ssoxy` (one binary). It depends on `ssoxy-core`
and `ssoxy-extension` ([ADR 0052](0052-dashboard-configures-everything.md) adds `ssoxy-webtools`).
The crate boundary keeps it to the public API of the other crates, so a write can only go through
the functions the commands use, and `main.rs` (about 1,000 lines) does not grow by 3,000.

### Split

As in the dashboard of mmate and the application pattern of ratatui: `data.rs` builds a `Snapshot`
from files once a second on a worker thread, `state.rs` turns keys into changes, `view.rs` draws and
changes nothing, and `tabs/` has one module per tab with those three parts. `edit.rs` is the only
place that writes the config file and the allow list (ADR 0052 adds the two hidden children that
write a browser's registration).

### What it writes, and how

- `allow` goes through `ssoxy_core::allow::add` and `remove`, the functions `ssoxy allow add` and
  `remove` now call. Hosts are normalised and refused as the command does (a URL gives its host, a
  site's name its URL's host, `*` and a public suffix wildcard are refused), under the same lock.
- A site's `method` and `browser` go through `settings::update`, the config writer of `allow` and
  `shim`: it edits the syntax tree, so comments, order and line endings stay; it parses what the
  file would hold before it writes, and a value the config refuses leaves the file as it was. A
  check on the result refuses what the commands refuse when they run (a `profile` on a site that no
  longer reads cookies, `capture` options on another method, Firefox with a method that cannot read
  it).
- Each change that was made is written to the log as the `tui` event (`tui allow add`,
  `tui allow remove`, `tui site set method`, `tui site set browser`, with the hosts, never a typed argument), so the audit tells a
  change in the dashboard from one made by a command. A refused change writes nothing.
- A warning the config reader says on stderr would tear the screen, so `ssoxy_core::hold_stderr`
  keeps stderr lines while the dashboard runs and shows them in the footer.

### What it never shows

A cookie never reaches ssoxy's files, so none can reach the screen. The rest of the rules of ADR
0044 hold for what is on screen too: no query, no search text, no page content. A site's `url` is
drawn through `redact_url`; a site's `env` and the arguments of its `command` are never drawn (a
token may be in them), only how many variables there are and the program's name. The detail of a log
line is the line with every field named like a secret (`cookie`, `token`, `password`,
`authorization`, `session`, ...) replaced by `…`, its strings run through `redact_urls`, cut at 300
characters and with control characters escaped, since the log is a file anyone can write to and an
escape sequence in it must not drive the terminal.

### What is in use now

Nothing recorded a running command. The smallest record that tells is one more line in the log, the
`running` line: a command that keeps running (`run`, `mcp`, `web mcp`) writes
`{"event":"mcp","at":…,"command":"mcp","host":…,"outcome":"running","pid":…}` and, when it ends, its
ordinary line with the same `at`. **This amends ADR 0044**, which wrote one line per command, when
it ends, "not as two lines": the ending line is still that line, and the `running` line is an extra
one for a command that lives long enough to be worth listing. It is written only after the command
has lived for a second (a thread sleeps, then writes), so a short `run`, which a shim may call often,
writes one line as before. A command that outlives a rotation of the log writes the line again, so
the file in use holds it (a check every 10 minutes: the file is smaller than it was).

The dashboard lists a `running` line that has no ending and whose pid is that of the command: the
process is alive as this user (`browser::running_as_us`, which `ssoxy` already used for its sign-in
lock), its id is more than 1 (a hand-edited `"pid":0` makes `kill(0, 0)` succeed), and it **started
when the line says**: `browser::process_started` reads the start time (`GetProcessTimes` on
Windows, `ps -o etime=` on Unix) and `same_process` accepts a start from 120 s before the line's
`at` to 2 s after it, so a pid reused by another program after a kill is not listed. When the start
time cannot be read the process is accepted. A command that was killed wrote no ending; its process
is gone, so it is not listed.

### The slow check

`ssoxy setup --json` (the check, without `--browser`) asks each browser's host and the extension, so
the dashboard runs it in a hidden child, once when the Health tab first opens and again on `r`,
reading its envelope (`data.missing`, `data.report`), as `mmate`'s dashboard does with its own
commands. It registers no browser by itself (0052 adds `i` and `u` for that, through `ssoxy setup --browser`
and `ssoxy uninstall --browser`, after a question). The child writes the
`setup` line of the log like any other run.

### The terminal

`std::io::IsTerminal` is true for the pseudo-terminals of MSYS and Cygwin on Windows (Git Bash's
mintty): its documentation says that on Windows it checks for a console *or* for an MSYS/Cygwin
`-pty` named pipe (<https://doc.rust-lang.org/std/io/trait.IsTerminal.html>, std 1.100.1), and
it says the result may change. Raw mode is a console call that does not work on those pipes.
`ratatui::run` calls `init`, which panics when raw mode fails, so a bare `ssoxy` in Git Bash would
have died with exit 101 where it printed the help before. The dashboard calls `ratatui::try_init`
and, when that fails, restores the terminal and falls back to the help, with a hint on stderr (run it
through `winpty`, or use Windows Terminal or PowerShell). `refusal` decides the no-terminal case as
a pure function and has a test. I could not run it in mintty, so the fallback is checked by that
test and by reading the code, not in Git Bash.

A paste arrives as key presses in a terminal that does not send bracketed paste (the Windows
console), and a newline in it would act as `Enter` in a prompt and the rest as commands (`m` and `b`
rewrite the config). The dashboard turns bracketed paste on (and off when it closes), handles
`Event::Paste` by putting the first line into the prompt that is open and ignoring it elsewhere,
and, for a terminal without it, takes eight or more typed characters read in one go as a paste. A
person does not type eight keys inside one 200 ms read, and a key held down does not make one
(releases and repeats are ignored: `handle`).

On Unix, SIGTERM and SIGHUP (a closed terminal, `kill`) make the loop end, which restores the
terminal and shows the stderr lines held meanwhile. This is `libc::signal` with a handler that
stores to an atomic, since `libc` is already in the tree; a crate for signals is not needed for two.

### The library

ratatui 0.30 with its crossterm backend and nothing else:
`default-features = false, features = ["crossterm", "underline-color"]`. Only key presses are handled
(crossterm reports releases and repeats on Windows); a resize redraws; there is no mouse capture, so
the terminal's own selection still copies a host. `NO_COLOR` turns every color off, and weight,
underline and dimming say what color would; without 24-bit color the palette falls back to the
256-color cube.

## Evidence

- **What ssoxy records and configures**, from the code at this commit. The log has the events `run`,
  `mcp`, `request`, `cookies`, `web`, `allow`, `setup`, `uninstall`, `shim`, `tool` and `action`
  (`crates/core/src/log.rs`, `reference/log.md`); every command line was written when the command
  *ended*, so no file said what was running. The config file has `method`, `browser`, `web`, `ask`,
  `notify`, `quiet`, `allow`, `hook`, `lang`, `points-value` and `sites` (`crates/core/src/settings.rs`).
  The extension host answers `status` for each connected browser (`ssoxy_extension::connected`), and
  `ssoxy setup --json` reports what is missing. These are the four tabs' sources; the catalog and the
  actions are for later phases.
- **ratatui 0.30 is the current line** (docs.rs shows 0.30.2 on 2026-12-10), with `ratatui::run`,
  which calls `init`, runs the closure and calls `restore`
  (<https://ratatui.rs/highlights/v030/>); every `init` function installs a panic hook that restores
  the terminal first (the module docs of `ratatui::init` in 0.30.2). The application patterns page
  splits an app into a model, messages, an update and a side-effect-free view
  (<https://ratatui.rs/concepts/application-patterns/the-elm-architecture/>).
- **The cost of the dependency.** `Cargo.lock` gains 84 packages (537 to 621 against `master`), and
  that number is misleading: ratatui lists its optional backends (termwiz, termina) and what they
  need (pest, palette, phf and more) in the lock whether or not they are built, and the features
  chosen here build none of them (`cargo tree -p ssoxy -i termwiz` finds nothing). What compiles on
  Windows is 31 packages new to the tree, besides `ssoxy-tui` (`cargo tree -p ssoxy --prefix none`
  against `master`'s lock): ratatui, ratatui-core, ratatui-widgets, ratatui-crossterm, crossterm,
  crossterm_winapi, winapi, compact_str, castaway, lru, kasuari, itertools, instability,
  line-clipping, strum, strum_macros, convert_case, unicode-truncate, unicode-width, allocator-api2,
  static_assertions, phf and its three helpers, bit-set, bit-vec, bitflags, getrandom, thiserror and
  thiserror-impl. On Unix, `signal-hook`, `signal-hook-mio` and `nix` are built too. (The first
  version of this ADR said 21: it counted only the crates that are not in the tree under another
  name or version.) `cargo deny check` passes (advisories, bans, licenses, sources). The release binary (Windows x86_64, the profile of `Cargo.toml`) goes from 13,195,776 to 13,430,272
  bytes, 229 KiB or 1.8%, against `master` at 5753b037.
- **Reading a full log is cheap enough.** The log holds at most about 8 MiB, and parsing 58,000 lines of it
  (`big_log_timing`, run with `--release --ignored`) took 0.7 s once and 21 ms when the file had not
  changed, on a machine that was also building. The
  loader reads it again only when a file's size or time changed, and aggregates the rest from memory
  once a second.
- **The UI-thread read.** A change made in the dashboard reads the log again on the UI thread: 0.7 s
  for a full 8 MiB log, measured above, during which the screen does not redraw or take keys.
  Keys pressed meanwhile queue and are handled after. It happens only after a write the dashboard
  made itself, once per key, and is the cost taken to keep the code simple (ADR 0029).
- **The tests.** `TestBackend` draws every tab into a buffer at 40x10, 60x12, 80x24, 120x40 and
  200x60, and the tests read the screen text; keys go in and state comes out; the config writes are
  tried against a file with comments, a bad value and a file that does not parse; a log with a
  cookie-looking field, a token in an address, a password in a config address, an `env` and a
  `command` argument is drawn on every tab and none of those reaches the screen; a site name, a
  profile, a client name, an error and a toast that hold an escape sequence, a bell, a carriage
  return and a bidirectional override are drawn on every tab and no control character or override is
  in the buffer; `NO_COLOR` is checked by reading the colors of the buffer. The binary is run with piped
  stdio: the help is the one in `tests/golden/no_command_help.txt` and `ssoxy tui` refuses.
  Nothing in them starts a terminal, a browser or a window.

## Alternatives

- **A module of the `ssoxy` crate**, as in mmate: fewer files, but `cargo test -p ssoxy` would build
  every method and the dashboard could reach the binary's private types, which is how a second
  implementation of a command starts.
- **Not guarding with a terminal check, with a flag such as `--yes` instead.** An agent would read
  the flag from `--help` and use it. The guard has to be something an agent cannot supply from a
  command line.
- **A new file for what is running** (a pid file per command). It would be one more state file
  beside `log.jsonl`, with its own cleanup; ADR 0042 chose one log for what ssoxy records, and a
  line in it is audited, rotated and read by `ssoxy log` for free.
- **Listing processes by name.** It needs a process-listing dependency or a command per platform
  and finds a shim's child as ssoxy only by guessing; the line says exactly which command and host.
- **Reading `ssoxy setup`'s result in process.** Its pieces are private to the extension crate and
  another session was changing them; the hidden child is the contract the output rules offer, and
  it keeps the dashboard from knowing how the check works.
- **Mouse support.** Capturing the mouse stops the terminal's selection, which is what you want for
  copying a host.
- **A text input crate.** The prompts are a host and a filter: a few lines each.

## Consequences

- `ssoxy log` shows a `running` line for every `run`, `mcp` and `web mcp` that lives for more than a
  second, and its ending line, as always. A `running` line without an ending is a command that is
  still running or that was killed; `ssoxy log --json` shows it as `outcome: "running"` (ADR 0044
  said otherwise: see above).
- `ssoxy tui` is in `ssoxy schema` and the CLI reference, with the effect "writes files".
- The `tui` event is in the log: `command` (`tui allow add`, `tui allow remove`, `tui site set method`, `tui site set browser`),
  `host` for a site, `hosts` for the allow list.
- One more dependency tree in the binary.
- A `run` that lasts more than a second writes two lines instead of one, so a shim that is called
  often for long commands fills the 4 MiB of the log sooner. The ending line is the one that counts
  for `ssoxy log` users; the `running` line is only for the dashboard.
- Keys with `Ctrl` or `Alt` are ignored (`Ctrl-C` quits). In a prompt and in a paste, `Ctrl` with
  `Alt` is text: it is how the Windows console reports `AltGr`, which German and other layouts need
  for `\ @ { |` (amended 2026-12-27: those were dropped, and a paste that held one acted as keys).
- An agent that runs `ssoxy` inside a pseudo-terminal it controls (a tmux session, `script`) has a
  terminal and gets the dashboard. That is not a new power: such an agent can already run
  `ssoxy allow add` or edit the config file, and what stops it is the permission its host asks of
  the user for a shell command or a file write, which the dashboard does not touch.
- The log is read whole when it changes: 58,000 lines (8 MiB, its largest size) took 0.7 s to
  parse. A busy MCP server writes a line per call, so the worker thread reads about once a second
  at most. Reading only what was appended since the last read is the next step if that shows.
- The dashboard is tested through buffers only. It has not been tried by a person in Windows Terminal,
  macOS Terminal, tmux or an SSH session; the first thing to look at there is the redraw on resize
  and the colors under `NO_COLOR` and without 24-bit support.
