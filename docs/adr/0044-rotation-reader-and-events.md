# ADR 0044: The log rotates, `ssoxy log` reads it, every command writes to it

Status: accepted (2026-12-10). Finishes what ADR 0042 left to [#182](https://github.com/felipecrs/ssoxy/issues/182):
the file it made grows forever, has no reader, and only `action` writes to it. Part of the pre-1.0
batch (ADR 0038): the one field it renames, an action's `host` to `client`, owes nobody a migration.

## Context

After ADR 0042 the user who wants to check what ssoxy did opens `log.jsonl` in a pager. Three
things were missing:

- Nothing bounded the file, and the one thing in it, the daily limit of an action, counts its
  lines, so a bound that drops lines must not lift the limit.
- A line of `action` kept the address of the page, query string included, and a sentence
  about what the page said. A query is where a page puts the tokens and one-time codes it mails.
- `run`, `mcp`, `request`, the `web` commands, the tools an agent calls through `web mcp`, `allow`
  and `setup` wrote nothing, which is most of what a person would want to check: "which of my
  sites did an agent use today?"

## Decision

### Rotation: one old file, set aside before the write

When `log.jsonl` is at least 4 MiB (`MAX_BYTES`, about 15,000 lines), the next write renames it to
`log.jsonl.1`, replacing the one before, and starts a new `log.jsonl`. The log therefore holds
between 4 and 8 MiB, always the newest lines.

- The rotation runs **before** the line is written, and the line goes to the new file, so the line
  being written is never the one that is lost. A process that opened the old file first writes
  into `.1`, which is kept.
- Two processes can both find the file full. The rotation takes `log.jsonl.lock` and looks again
  once it holds it, so the second finds a small file and leaves it. Without that, the second
  rename would replace `.1`, with 4 MiB of lines, by a file with a few.
- A rotation that fails (the lock can't be opened, the rename is refused) is ignored and the line
  is appended to the file that is there: the log grows past its cap rather than lose a line.
- The daily limit of an action reads `.1` too. A rotation at 11:00 would otherwise give a site
  its day back.

### The reader: `ssoxy log`

`ssoxy log [--since WHEN] [--event EVENT]… [--host HOST] [--client NAME] [--limit N] [--json]`.
It needs no browser, no extension and no config file, only the data folder (`SSOXY_HOME`). The
names follow ADR 0037: `--limit` (the latest 20 that match; `0` for all), `--since` takes `30m`,
`2h`, `7d`, `2w`, a date or a timestamp (UTC).

- It reads `log.jsonl.1`, then `log.jsonl`, and shows the entries oldest first, sorted by `at`: a
  long-running command writes its line when it ends, with the time it began.
- Text is a table (`AT (UTC)`, `EVENT`, `WHAT`, `HOST`, `OUTCOME`, `TOOK`); each cell is escaped for
  the terminal and cut at 48 characters, since a line can hold something a page said.
- `--json` is the envelope of ADR 0038. `data` is `{file, entries, entries_total, entries_first,
  more, unreadable}`, and each entry is the object as it was written, so an agent that reads the
  file and one that runs the command see the same thing. It is in `CONTRACTS` of `schema.rs`, and
  has a golden file.
- A line it can't read (the last, while another ssoxy is writing it, or one damaged) is counted in
  `unreadable` and a warning, not an error. An event it doesn't know, from a newer ssoxy, is shown
  as it is: the table has the columns it can fill. An entry with no `at` sorts first and is left
  out by `--since`.
- Reading is not an event: `log`, `schema`, `allow list`, `shim list`, `mcp config` and
  `web catalog list` write nothing, or reading the log would fill it.

### What is written

The rule of ADR 0042 stands: an event is added with a name and fields; none is removed. Two
families are new, and one field is renamed.

| Event | Written by | When |
|---|---|---|
| `action` | `ssoxy web actions run`, the `run_action` tool | before each page load and click, and after each item (ADR 0042) |
| `tool` | each call of an MCP tool of `web mcp` | when the call ends |
| `run`, `mcp`, `request`, `cookies`, `web`, `allow`, `setup`, `uninstall`, `shim` | the command, named after its first word | when it ends |

- A command line has `command` (its words: `web search`, `allow add`), `host` (the site's host it
  used your session for, from its URL; for `web fetch` and `web website` the page's), `hosts` (what
  `allow add|remove` changed, also the "Allow always" answer of a dialog), `outcome`, `error`,
  `exit` and `duration_ms`. A `tool` line has `tool`, `client` (the MCP host's name), `host` (of
  the call's `url`), `site` (its catalog id), `outcome`, `error` and `duration_ms`.
- `outcome` is one of `done`, `needs_user` (also `site_not_allowed`: the user's to fix, ADR 0038),
  `declined`, `failed`, and `exited` (a code other than 0 that is no error of ssoxy's: a child's
  own, or a partial answer's 1). `error` is the `code` of ADR 0038, never its message, which can
  quote a page.
- `host` means the site's host in every event. An action's `host` held the MCP host's name, so it
  is `client` now; a line written before reads as it did (`alias = "host"`).
- A command's line is written **when it ends**, with the time it began and how long it took, and
  not as two lines. A `kill -9`, a power cut or a host that kills a stdio server leaves none; for
  `mcp` and `web mcp`, which an MCP host may stop that way, the `tool` lines and the
  `action` lines are the record, and they are written as each call ends or before each click.
  [ADR 0051](0051-terminal-dashboard.md) amends this for `run`, `mcp` and `web mcp`: a command that
  has lived for a second also writes a `running` line.

### A root run writes no log

On Unix a process whose effective user is root writes nothing to the log, and creates no folder or
lock for it. `sudo ssoxy setup --browser chrome --system` is the documented way to set up a
machine, and it runs with the user's `HOME`: its log line made `~/.local/share/ssoxy` belong to
root, and the user's next `ssoxy setup` could not create the folders it keeps there (found by CI's
policy step on macOS). A root run is the machine's, not the user's, so it has no line in the user's
log; the exception is a data folder that already belongs to root. Windows has no such user, and its
elevated runs write the data folder's own access.

### What is not written

- Cookies, tokens, passwords, what was typed into a field, a page's content, a search's text,
  the arguments of a child command. A search is a `web search` or `search_*` line with no query, and
  no engine: what a person asks an agent to search for is theirs, and
  the text is the likeliest place for one to paste a secret. A setting to keep it would be the
  setting of [#182](https://github.com/felipecrs/ssoxy/issues/182) item 6, and is not built here.
- An address keeps its scheme, host and path: `redact_url` cuts the query (`?…` says there was
  one), the fragment, and the user name and password, **when the line is written**, not when it is
  read: a file that already holds a secret is a file that leaks. It is applied to an action's `url`
  and to every address inside its `detail` and `cause`, which are also cut at 300 characters. A path
  can hold a token (`/reset/<token>`): no code can tell which, and the path says which page it was.
- The `params` of an action are the values the user confirmed in the form of the host or of
  ssoxy's own dialog (a store's name, never a field of a page); they stay, since the confirmation is
  what the log is for.

## Considered

- **A size cap that drops the oldest lines in place.** It rewrites the file under every writer,
  and a crash in the middle loses the log. A rename loses nothing.
- **Several old files** (`.1` to `.5`). Another number to document for a log that, at a few
  hundred bytes a line, holds weeks in 4 MiB. `--since` shows if that stops being true.
- **A line at the start and one at the end of a command.** The first would say a command that
  never ended, and doubles the log. The sibling `tool` and `action` lines already cover what a
  host kills.
- **`ssoxy log clear`.** The file is the user's: deleting it is `rm`. The one thing it would
  give, the daily limit of an action, is a reason to keep it from agents, not to offer it.
- **A `--site` filter.** A site has two names (its catalog id, its host); `--host` is the one a
  person sees in a browser, and an action's line has the host of its `url`.

## Consequences

- Breaking for a reader of `log.jsonl` that read an action's `host`: it is `client`. The
  release notes say so.
- Every command that does not only read now writes a line, so a read-only data folder (a
  container) prints `ssoxy: could not write the log` on stderr, once per command, and works.
- `ssoxy` has one more word, `log`; `SSOXY_HOME` isolates it as it does the rest.
- Not done, and left to #182 (the issue stays open): the settings (an off switch, a retention
  in days, leaving search text out), the extension's group page reading the log (#180) and
  the relay's use of it (#179).

## Evidence

- `past_the_cap_the_log_is_set_aside_and_no_line_is_lost` (`ssoxy_core::log`): the line just
  written is in the log, no gap between the oldest line kept and the newest, the oldest gone, and a
  rotation that can't happen still takes the line. `the_daily_limit_counts_what_a_rotation_set_aside`.
- `an_address_loses_its_query_fragment_and_password`,
  `the_log_keeps_an_address_without_its_query_and_a_page_note_short`: a secret in a query, in a
  `cause` that quotes an address, and 1,000 characters of `detail`.
- `root_writes_no_log_in_a_folder_that_is_not_its_own` tests the rule; the CI steps that run `sudo
  ssoxy setup --system` (macOS and Linux "Test reading enterprise policies") exercise it, which a
  developer's machine can't (not root).
- `commands_write_one_line_each_and_the_reader_shows_them` runs the real binary: `allow add`, a
  `run` stopped at the gate with `site_not_allowed`, the reader's filters and table, and the
  secret that was in two of the arguments is not in the file. The read-only commands wrote none.
- `the_reader_tolerates_a_half_written_line_and_an_unknown_event`, and the golden `log.json`.
- `runs_only_after_the_user_says_yes_in_the_hosts_form` (`mcp/actions.rs`) goes through the MCP
  server and checks the one `tool` line, with its client, site and outcome.
