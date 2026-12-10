# ADR 0042: One local log

Status: accepted (2026-12-09); rotation, the reader and what each command writes are ADR 0044. Comes from [#182](https://github.com/felipecrs/ssoxy/issues/182),
which wants something to look at when an agent says "ssoxy did it". Builds on the audit log of
ADR 0019. Part of the pre-1.0 batch (ADR 0038).

## Context

At `c4139b58` ssoxy wrote its record of what an action did to `webtools/actions.jsonl` in its data
folder, and the open items `ssoxy web actions notify` had told the user about to
`webtools/actions-seen.json`. Each was a file with a name and a format of its own, found by reading
the code, in a `webtools` subfolder that only the web tools knew. The second thing to record (a
viewer for #182, or the next audit) would have been a third file.

## Decision

- One file, `log.jsonl` in ssoxy's data folder: `SSOXY_HOME`, or `ssoxy` in the OS's local data
  folder, as for the shims and the config. One JSON object per line, written whole in one append
  before the work it records goes on.
- Every line has an `event` first, which says what kind it is, and an `at` timestamp. The other
  fields belong to the event. An event is added with its own name and fields; none is removed or
  repurposed (the same rule as the output contract). A reader skips an `event` it doesn't know.
- Today there is one event, `action`: the audit log of actions, with the fields it had
  (`site`, `action`, `item`, `url`, `params`, `confirmed`, `host`, `outcome`, `detail`, `cause`,
  `again`). The daily limit counts its lines; a line another event wrote is not an action's, and a
  line that can't be read at all still counts, so a damaged file doesn't lift the limit.
- `webtools/actions.jsonl` is gone, with nothing to migrate (ssoxy is before 1.0).
- State is not log. `actions-seen.json` stays a small file next to the log (it was in `webtools/`), because a notifier
  reads and rewrites it as a whole; the lock files (`actions-<site>.lock`) stay beside them too.
- The log holds no cookies, and none of the keys or codes a store hands out. It is created
  readable by the user alone (`0600` on Unix; Windows keeps the data folder's own access).
- It is never trimmed: a line is a few hundred bytes and an action adds a handful a day. Rotating
  or pruning it is #182's job, with the viewer.
- No viewer: #182 asks for one, and this ADR leaves it. The file is the interface, a line per
  event, for `jq` or an agent.

## Considered

- **A file per event kind.** What there was: every new kind is a new name to document, to find and
  to rotate.
- **SQLite.** A real query language, and a dependency, a schema to migrate and a file nobody can
  read with a pager. Rejected for a log that only grows by a line per item an action ran on.
- **Putting the seen-set in the log.** It is rewritten whole each check; an append-only file would
  need compaction for it.

## Consequences

- Breaking for a reader of `webtools/actions.jsonl` (now `log.jsonl`, with `"event": "action"` on
  each line), and for tests that set the old path: `SSOXY_HOME` moves the whole data folder.
- The next thing ssoxy records is one more `event`, and the viewer, if it comes, has one file to
  read.

## Evidence

`a_line_names_its_event_first` (`ssoxy_core::log`) shows the line's shape, and
`counts_a_sites_items_per_utc_day` (`crates/webtools/src/actions/log.rs`) the daily limit counting
an action's lines and not another event's, and counting a line it can't read.
