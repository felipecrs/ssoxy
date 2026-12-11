# ADR 0059: The dashboard costs little per tick, follows the log, takes the mouse and fits small terminals

Status: accepted (2026-12-11). Builds on [ADR 0051](0051-terminal-dashboard.md) and
[ADR 0052](0052-dashboard-configures-everything.md). It amends both: the dashboard now captures the
mouse (see "The mouse"), where 0051 and 0052 left it out. The guarantees of 0051 stand: it refuses without a terminal
on stdin and stdout, shows no cookie, query or page text, writes the config only through `edit.rs`,
and gives an agent no screen to drive.

## Context

The owner wanted the dashboard first class. Three things were wrong with it on a big log and a small
or plain terminal:

- Every tick (once a second) read and parsed the whole log and rebuilt every tab's data. With a 50 MB
  log and 500 sites the dashboard stalled for seconds.
- The Log tab could not follow new lines or stop on one. Only some tabs filtered.
- It could not be clicked, drew badly under 60 columns, and relied on color and Unicode.

## Decision

### Per-tick cost: read what was appended, rebuild what changed

Measured in release, with 500 sites and a log of 50 MB (33,646 lines kept), by the ignored test
`data::cost::tick_cost` (`SSOXY_COST_MB=50 cargo test -p ssoxy-tui --release tick_cost -- --ignored
--nocapture`). The "after" column is three runs of that command. The "before" column was measured once,
on the loader of master at `ced421fb`, timing the same calls (load, unchanged load, load after an
append, draw) against the same generated log; that loader no longer exists, so the column cannot be
reproduced from this branch, only from that commit with the timing calls added by hand:

| Step | Before | After |
|------|-------:|------:|
| first load (startup) | 11.4 s | 0.30 to 0.32 s |
| tick with nothing new | 6.3 s | 16 to 21 ms |
| tick after one appended line | 10.8 s | 30 to 36 ms |
| draw of the Log tab | 6 ms | 1.4 to 2.2 ms |
| draw of the Actions tab | 15 ms | 2.2 to 2.5 ms |
| draw of the Sites tab | | 3.0 to 3.4 ms |

With a 1 MB log the same run takes 157 ms to start and 8 ms for an unchanged tick, so the floor is
the 500 sites, not the log. Where the time went before: `settings::load` took 4.3 s of the unchanged
tick (it parsed the config and read the environment again for every row of every site) and
`services::load` 0.8 s.

What changed:

- `logcache.rs` reads each log file once, from the end: at most `READ_CAP` (the log's own size limit
  of 4 MiB plus 64 KiB) of each of `log.jsonl` and `log.jsonl.1`. ssoxy sets the log aside at that
  size, so a log it wrote is read whole; a file somebody joined or grew by hand has its oldest part
  left out, and the Log tab's title says how many bytes. Later ticks read only the bytes appended.
  Rotation, truncation and replacement are found by the older file's stamp, the length, and 32 bytes
  at two places, and then the files are read again. The 32 bytes are checked every tick, not only when
  the stamp moved: a file replaced by one of the same length within the clock's step (coarse on
  Windows) has the same stamp, and a test forces exactly that. A line still being written is left until its
  newline arrives. A line with an older time than the last (a late writer) is merged in by
  `(time, sequence)`, which is the order the `log` command uses.
- Only the newest 5,000 lines keep their text for the detail pane; the others keep what the lists use.
  Events are shared (`Arc`), so a snapshot copies pointers.
- The parsed config and the settings built from it are cached on the config file's stamp, and dropped
  when the dashboard itself writes (`Loader::forget`). The list of commands still running is
  recomputed only when the log changed. The worker that reads every second and the dashboard's own
  reads after a change share one loader, so the log is in memory once.
- The lines kept are capped at 100,000 (`MAX_EVENTS`) after every read, oldest first, so a log that
  grows while the dashboard is open does not grow its memory.
- `tests` in `logcache.rs` bound the cost: a 50 MB log is read from its end, `bytes_read` stays under
  `READ_CAP`, and a tick with nothing new reads 0 bytes.

### The log follows, and every tab filters

The Log tab keeps its cursor as a key made of the line's time and what it says (kind, name, host,
client, result, error, time taken), plus which of the identical lines of that moment it is. Where the
line sits in the files is not part of it, since a rotation or a prune reads the files again and numbers
the lines anew. A line that moves down as others arrive, or after a read from the start, is still found.
The count of lines that arrived while paused is worked out when the lines or filters change, not at
every frame. It follows the newest line, or pauses
where the cursor is; the title says `following`, `paused` or `paused, N new`. `f` and `Space` toggle,
moving off the newest line pauses, and going back to it follows.

`/` filters every tab (Health too) by words that must all be in a row. The prompt shows how many rows
match, `Esc` drops the filter in the prompt and again after it. What is typed or pasted goes through
`fmt::plain`, which drops control and bidirectional characters, and what is shown goes through
`fmt::clean` as before.

### The help is the key table, and a test holds them together

`keys.rs` is the one table the help overlay (`?`) and the docs page's tables are drawn from. The keys
themselves are still dispatched by hand-written `match`es in `state.rs` and the tabs, and each tab's
footer list (`KEYS`) is a third list: they are held together by tests, not generated from one table.
A test reads the source of `state.rs` and of every tab for `KeyCode::Char('x')` (including
`Char(c @ ('i' | 'u'))`) and fails when a bound key is not named in the table, and another fails when
a footer key is not described. Generating all three from one table would put a macro or a
function-pointer table between each key and what it does, for a list that changes a few times a year;
the tests were the smaller change. The footer shows the open tab's keys, drops `q`, then `Tab`, then the tab's last keys as the width shrinks, and always keeps `?`.

### The mouse

Mouse capture is on, which stops the terminal's own selection. 0051 and 0052 left it out for that
reason; the owner asked for it, and `M` gives the mouse back (and Shift with a drag selects in most
terminals regardless), so copying a host stays possible. The mouse calls the functions the keys call:

- a click on a tab opens it; on a row moves the cursor, and on the row the cursor is on presses `Enter`;
- a click on a key in the footer presses it, except `d`, which writes at once;
- the wheel moves three rows, or scrolls the help or a list of values;
- in a list of values a click chooses a line and a second click on the line it chose writes it (the
  line the list starts on is not chosen until it is clicked, so a double click never writes a value
  nobody pointed at); a click outside cancels; a click never answers a question yes and never leaves a
  prompt.

Capture reports every movement of the pointer. Movements are dropped as they are read, they do not
redraw the screen, and they never count in deciding whether a burst of keys is a paste (a terminal
without bracketed paste, such as the Windows console, delivers a paste as keys, and the dashboard
turns a long enough run of them into one paste so that `m`, `b` and `y` in it are not commands). The
screen is drawn again only when an event was handled or a snapshot came in, and before a click that
follows another event of the same batch, so a click is aimed at the screen the person saw.

The terminal is put back on a panic, on exit, and on `SIGINT`, `SIGTERM` and `SIGHUP` (Unix) or
Ctrl-Break and the closing of the console (Windows, `SetConsoleCtrlHandler`, declared in the crate so
that no dependency is added). `SIGKILL` cannot be caught: the docs page gives the command that turns
the mouse reporting off. A failure to turn the capture off or on with `M` is ignored, as at the start.

Where things are comes from the frame just drawn (`Hits`), so a click on a row that has scrolled away
or on a part that is not drawn does nothing. A test clicks every footer key of every tab on four rows
each and compares the files in the dashboard's folder before and after: no click writes. The panic hook
and the exit path turn the capture off with the other terminal modes.

### Narrow, short, plain terminals

The minimum is 30 by 8. Tables are columns with a `keep` rank: when the width is short the columns of
the lowest rank go first, then the widest shrink. Under 20 lines the Services tab drops its extension
and method boxes; the header drops its path and clock when they do not fit. Tests draw every tab at
40 by 12 and 60 by 16 and check that what matters of it is still there.

Color: `NO_COLOR` turns it off. Otherwise 24 bits on Windows, `COLORTERM=truecolor` or `WT_SESSION`, the
256-color cube when `TERM` has `256`, and the 16 colors of the user's palette for anything else. ASCII
only when `SSOXY_TUI_ASCII` is set, `TERM` is `linux` or `dumb`, or the locale is not UTF-8 (not on
Windows). Where color or reverse video may not tell the cursor row, the open tab is in brackets and a
`>` stands in the border of the cursor row. The ASCII stand-ins are one table (`STAND_INS`) applied to
the drawn buffer (`Theme::finish`). A test draws every tab, each box and the help, collects the marks
that came out, and fails on one without a stand-in. Letters are the text of a file, not marks, and
show as `?` in ASCII mode.

A question that does not fit the screen (the confirm box at 30 by 8) loses its middle lines, marked
with `…`, and keeps its last two, which say what else the command does, such as which browsers read
the same manifest. Boxes and the wrapping of the help and questions are measured in cells
(`unicode-width`, which ratatui uses), not characters; the table columns still count characters, so
a wide character in a host from the log can push a column by a cell.

### The waiting strip

The Services tab has a strip, "Waiting now: ssoxy needs you", for commands that wait for the person.
A log line with outcome `running` or `waiting` and a `waiting` field of `allow` or `sign_in` is a wait;
an outcome of `waiting` without the field is not one, and any other word in the field is ignored,
since the log is a file anyone can write and what it says is not drawn unless the dashboard knows it.
A wait counts while it has no ending line, its process (the `pid` of the line, with the start time) is
alive, and the process has written no later line: a command that keeps running (`mcp`, `web mcp`)
writes a plain `running` line when the wait is over. A wait is not a use and not a problem. The reader
is generic, and one test reads lines that the writers' own types made (`ssoxy_core::log::Running`),
so that the two cannot drift.

The writers are where the wait is, not where its card is shown, so a wait is in the log under
`--notify never`, `CI` or `SSOXY_NO_OPEN` too. `ssoxy_core::log::wait(for_, host)` returns a guard.
It writes the `waiting` line, with the `command` and `at` that the binary recorded as the process
began (`log::began`, set by `record::begin`), so that the line of the command's end closes it as it
closes a `running` line, and the host it waits on. `since` is when this wait began: the strip draws
its age, since `at` is the command's, which for a `web mcp` that serves for a day says "3h" of a
wait that began a minute ago. The end line still matches on (kind, what, `at`). Dropping the guard writes the process's own line
again, `running`, or the wait that is still open when a `web mcp` has several. The sign-in wait holds
it in `expiry::login::guide` from when the user is first needed, card or dialog, until the sign-in
is over. The allow wait holds it in `Waiting`, from `start_waiting` to the allow, the refusal or the
timeout, but not when the answer was known already (nothing waits then). A process that began no
command (a test, a library) writes nothing, and a test of a writer gives its thread somewhere to
write (`log::record_waits_to`): one test per writer reads the log while the wait is open and after,
so that deleting the guard fails it. The `running` line that a long-lived command writes
again after a rotation of the log goes through the same state (`log::say_now`), so it never ends a
wait by writing `running` over it.

### The overlay on the Services tab

The Extension box says whether the overlay process is running, idle (the usual state: ssoxy starts
it for a card and it leaves after ten idle seconds) or off, with the reason: `notify` is `never`,
`SSOXY_NO_OPEN` is set, `CI` is set under `auto`, or no display. The reason is what a run's
`overlay::available()` would answer, which the dashboard cannot ask itself, since nothing turned
notifications on for it (`overlay::off_because`; the environment is read once). A process that is
there says "running" whatever the reasons say: a site's own `notify` can differ from the default.
A set but empty `SSOXY_NOTIFY` is a value, as clap (4.6) passes it on: a run stops on it as a usage
error, so the dashboard has nothing true to say and takes it as `auto`. It is told without
connecting: `ssoxy_overlay::ipc::listening` asks Windows whether the pipe has an instance
(`WaitNamedPipeW`; the SID in the pipe's name is asked of Windows once) and, on Unix, tries the lock
that the overlay holds on its endpoint for as long as it runs, shared and without waiting. A
connection is a client, and the overlay exits only when it has had neither a card nor a connection
for ten seconds (`serve::IDLE_EXIT`), so a dashboard that connected once a second would keep it
alive, and always read "running". The kernel lets go of the lock when the process ends, so an
overlay that was killed and left its socket file is told as gone, which the socket file's existence
would not. The probe holds the lock for an instant; `bind` looks three times, 5 ms apart, before it
says another overlay has it. A test binds, kills nothing (it drops the listener and leaves the
file) and asks again.

On a narrow screen the browsers of the box wrap, and the box counts the rows (the paragraph does
not wrap for itself): the browsers go in order into the rows that are left after the overlay's line and, when
any does not fit, the row that counts them ("… and N more"): the first that does not fit and every
one after it are counted, and none is cut in the middle. The overlay's line is always there.

### Settings has every key

The Settings tab is built from the config schema, so a key added to the config shows as a row.
What a press cannot change (a list, a map, a site's `env` and `command`) is in one table,
`fields::READ_ONLY`, with where the person changes it, which `Enter` says. A test walks the schema
by its own recursion and fails on a key that has no row and no entry in the table, on an entry that
names no key, and on a field that is read only without being in the table. Another presses `Enter` on every row of
every scope. `web.quiet` says it does nothing under the `extension` method, as the schema does.

## Alternatives not taken

- **A watcher thread with file events.** The log is polled once a second already, and reading the tail
  costs 16 ms; events add a dependency and a thread per platform for no change a person sees.
- **Reading the whole log lazily, in the background.** The first screen would show a partial log with
  counts that then jump. The newest 4 MiB covers what ssoxy writes before it rotates the file.
- **Mouse hit-testing from the layout code.** Hits are recorded where each part is drawn, so the click
  and the drawing cannot disagree after a layout change.
- **A text-input crate**, as in 0051: a filter and a host are a few lines each.

## Consequences

- The dashboard reads at most 8 MiB of log at start and a few hundred bytes a tick, on any log size.
- A terminal that does not report mouse events works as before; one that reports them but should keep
  its selection has `M`.
- A new key must be in `keys.rs`, or the test of the help fails; a new symbol must have an ASCII
  stand-in; a new tab must filter, since `Tab::filters` has no exception left.
- Not verified by a person: a real terminal run (the dashboard is never started by an agent), the mouse
  and ASCII modes on real terminals, and any non-Windows terminal. The tests draw into a buffer.
