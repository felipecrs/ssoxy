# ADR 0054: The log has an off switch and a retention

Status: accepted (2026-12-10). Finishes [#182](https://github.com/felipecrs/ssoxy/issues/182)
(items 6 and 7) on [ADR 0042](0042-one-local-log.md) and [ADR 0044](0044-rotation-reader-and-events.md).

## Decision

`log` in the config file, an object like `hook`: `enabled` (default `true`) and `keep-days` (1 to
3650, unset by default). ssoxy reads them once, as a process starts (`ssoxy_core::log::start`, from
`main`), so nothing is read per write.

- **Off** drops every event at `log::append`, the one place all of them go through, except
  `action`. Those lines are state: an action's daily limit counts them (ADR 0042), so a loop that
  claims things could pass its limit with the log off. The switch says so in its schema text and on
  the log page. Lines already written stay.
- **Retention** is applied by file, never by rewriting. If the first line of `log.jsonl` is older
  than `keep-days` and there is no `log.jsonl.1`, the log is set aside as `log.jsonl.1`; if
  `log.jsonl.1` was last written longer ago than `keep-days`, it is deleted. A line therefore lives
  at least `keep-days` and at most about three times that (the log waits for a young `.1` to age
  out, then lives one more retention as `.1`). It never sets the log aside over a young `.1`: a
  line's `at` is when its command began, so a command that ran longer than `keep-days` leaves an
  old line first in a fresh log, and replacing a `.1` with recent lines would destroy them (and an
  action's, which the daily limit counts). A first line that can't be read, or has no `at`, means
  nothing is set aside. Rewriting the file to cut exact lines would race the appenders that write without a
  lock: a line lost there would lift an action's daily limit. `ssoxy log` and the dashboard's Log tab say the log is off. The cost is a `stat` and a read of
  one line per process, under the lock rotation already uses.
- A value out of 1 to 3650 is refused when the config is read, naming `log.keep-days`; the schema
  has the same range. A typo in the key is skipped with a warning, as everywhere in the file.
- The dashboard shows "The log is off" in place of the list of what is in use, and drops the
  `running` lines it would have shown as current, because they stopped being updated.

## Considered

- **A switch that also stops `action`.** Cleaner to explain, and it removes a safety limit.
- **Exact retention by rewriting.** See above.
- **Retention at every write.** A `stat` and a read per line, for a limit measured in days.

## Evidence

Reading the config file as every command starts (`log::start`, so `ssoxy hook` too) costs about 0.2 ms for a 1.4 KB file with 20 sites (`config_read_timing`, release build, Windows, 200 runs), so it reads the whole file and not two keys.

`retention_sets_aside_a_log_whose_first_line_is_old_and_drops_an_old_set_aside_file` (injected
`now`, file times set with `set_modified`), `retention_never_sets_the_log_aside_over_a_file_that_is_still_young`, `off_drops_every_event_but_the_one_a_limit_counts` (it passes the switch in, not the process-wide one),
`the_log_is_on_by_default_and_keeps_days_from_1_to_3650` (refused 0, 3651, -1, 1.5 and a string),
`with_the_log_off_nothing_is_said_to_be_running` and `in_use_now_says_when_the_log_is_off` (the
dashboard's loader and screen).
