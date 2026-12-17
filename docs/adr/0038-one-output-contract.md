# ADR 0038: One output contract and one error vocabulary

Status: accepted (2026-12-09). Comes from [#172](https://github.com/felipecrs/ssoxy/issues/172)
(an agent can't tell what a command prints, or why it failed) and
[#180](https://github.com/felipecrs/ssoxy/issues/180) (a check must never send ssoxy looking for
another way). Part of the pre-1.0 batch that breaks names and shapes while nobody depends on them.
Supersedes the output shapes, the error codes and `--show-challenges` of ADR 0017 and ADR 0019.

## Context

At `c4139b58` (v0.10.x) an agent that ran ssoxy from a shell met:

- Five shapes for output. `ssoxy web … --json` printed the bare data; `cookies` printed names;
  `install` and `uninstall` printed prose on stdout; `shim list` and `shim sync` printed tables;
  the exit codes page listed `70` and `2` and said nothing of `1`, which `web` already used.
- Four codes for one situation. A site that wants the user was `captcha`, `sign_in`,
  `subscription` or `consent` (29 uses), an action's item was `needs_you` (30 uses), and
  declining a confirmation was `other`, `unsupported` or an exit code 1 with a message.
- Several names for "how many". `found` and `truncated` on a store, `first` and `cut` on a site
  search, `total_length` and `products_total` on a fetch, `results_total` on a search; `site` was a
  host in a failure and an id in a result; a note to the agent was `notice` (92 uses) on some
  answers and `Note: …` appended to the Markdown of others; `via.own` repeated `via.method`.
- A search that, on a captcha, tried the next engine by itself, and `--show-challenges` that
  decided whether a check was waited for. A command that reads in your own browser should do the
  same thing in a terminal and in an MCP host, and should never go looking for another way around
  a site that turned it away.

## Decision

### One envelope, chosen by `--json` only

Every command that prints data takes `--json` and then prints one object on stdout, and nothing
else there:

```json
{ "ok": true,  "data": { },  "warnings": [] }
{ "ok": false, "data": { },  "warnings": [] }
{ "ok": false, "error": { "code": "needs_user", "message": "…" }, "warnings": [] }
```

- `ok` is `true` exactly when the exit code is `0`. `ok: false` with `data` is an answer that is
  only partial (some stores failed, an item needed the user); with `error`, there is none.
- `data` is exactly what the MCP tool answers as `structuredContent`: the same types, the same
  JSON, so one set of schemas describes both.
- `warnings` is always there, at the envelope's top level: what to know about the run, said once.
  A tool's own `warnings` (omitted from `data` when empty) is repeated there.
- Without `--json` the data is plain text on stdout and every message for a person goes to
  stderr. Nothing turns JSON on by itself: a pipe is not a request.
- It covers `web search|fetch|products|stays|flights|promos|website|cashback`, `web catalog
  list|add|check`, `web actions list|notify|run`, `cookies`, `setup`, `uninstall`, `mcp config`,
  `shim list|sync`, `allow list` and `schema`. `run`, `mcp` and `web mcp` print their own output or the
  child's, and `shim add|remove` print a line.
- `request` is `curl` for a site: its stdout is the site's answer as it sent it, and its `--json`
  is curl's (a JSON body to send), so it has no envelope and the flag doesn't choose one. Its own
  failures follow the exit codes below (`1` when the session expired and the user must sign in,
  `22` for a status of 400 or more, `2`, `70`) with the message on stderr.

The envelope is version `1` (`CONTRACT` in `ssoxy-core`). A field may be added in any release;
none is removed, renamed or given another meaning within a version. `ssoxy schema` reports it.

### Exit codes

| Code | Meaning |
|---|---|
| `0` | The command did all of its job. |
| `1` | It answered in part, or the user must act (`needs_user`), or the user said no (`declined`). |
| `2` | Usage: the arguments are wrong (`invalid_input`; clap's own errors too). |
| `70` | ssoxy itself failed. |

`run` and the shims pass the child's own code through. `web catalog check` (ADR 0034) keeps the
codes it had, which say which sites work, and adds nothing else: `0` every site works, `1` one is broken, `3`
none is but some need the user, `4` with `--report` the site works; `ok` is still `true` only for
`0`. A `web` command stopped by Ctrl-C or a signal exits with the shell's code (130, 143, 129) and
prints its envelope first under `--json`. A partial answer (a store or site failed or was left out)
is `ok: false` with `data` and exit code 1 on the command line: `web products`, `web stays`,
`web flights`, `web promos`, and `web actions list` and `notify` when an action's own list failed.
`web search` is whole when one engine answered. The MCP tools have no such rule: their `isError` is
`true` only for an answer that failed as a whole, and each store's `error` is in `structuredContent`
for the agent to read. The classes are few on purpose: an agent reads `error.code` for the reason,
and a script can still tell "ask the person" (1) from "fix the call" (2) and "ssoxy broke" (70)
without parsing anything. A code per error would be 14 numbers to keep and to document, and would
collide with the child's codes under `run`.

### One error vocabulary

`error` is the `Failure` of ADR 0017, with these changes:

- `code` is one of 14: `needs_user`, `rate_limited`, `http_status`, `unfinished`, `empty_page`,
  `site_not_allowed`, `extension_not_connected`, `extension_required`, `wrong_tool`,
  `invalid_input`, `not_found`, `unsupported`, `declined`, `other`.
- `needs_user` replaces `captcha`, `sign_in`, `consent` and `subscription`, and an action item's
  `needs_you`. A `reason` (`captcha`, `sign_in`, `consent`, `subscription`) says what the person
  does. Branch on `code`; read `reason` to say it.
- `declined` is the one code for "you said no", or "nothing could ask you": a declined
  confirmation, a confirmation form with every item left out, no terminal and no dialog.
- `site` is `host` in a failure: it is a host (`www.google.com`), and `site` stays the catalog id
  in results.
- `agent` and `user` stay (what the agent does, what to ask the person). A `fix` field was
  considered and not added: `agent` already is that.
- Every ssoxy error, usage errors included, ends as this object; the exit code follows from its
  `code` (`needs_user`, `declined` and `site_not_allowed` 1, `invalid_input` 2, the rest 70).

### A check is the user's, and ssoxy looks for no other way (#180)

When a site shows a captcha, a sign-in, a consent or a subscription page:

1. ssoxy keeps the tab and brings it to the front, says which site it is and what to do, and waits
   up to five minutes, then goes on from the same step.
2. It never looks for another way on its own: no other engine, store, address or browser. `search`
   no longer falls through to the next engine; the failure's `agent` names the others, and the
   agent may choose one after the person has had their say.
3. When nobody can be asked (a host that can't ask, no terminal, `--ask never` and `--notify
   never`), or the person says no, or the time runs out, it stops with `needs_user` naming the
   site.

`--show-challenges` and `SSOXY_SHOW_CHALLENGES` are gone: "somebody can be asked" is whether the
host can elicit, or what ssoxy says reaches the person: stderr is a terminal, dialogs are on, or
desktop notifications are. With none of them, the tab is not brought to the front and nothing
waits five minutes in silence. The cashback lookup, which tries other
spellings of a store's name, stops at a `needs_user` as it does at any refusal.

### One naming scheme

| Name | Means |
|---|---|
| `<list>_total` | How many items the source has, at least as many as the list shows (`results_total`, `products_total`, `flights_total`, `stays_total`, `promos_total`). Always a number, but `fetch`'s `products_total`, absent without products. |
| `<list>_first` | The 1-based position of the first item shown (`results_first`, `products_first`). |
| `more` | The source has more than it showed. Replaces `truncated`. |
| `dropped` | Items a page listed past the 100 per kind that ssoxy keeps. Replaces `cut`. |
| `warnings` | `Vec<String>` on every answer. Replaces `notice` and the `Note:` text. |
| `skipped` | `[{ "site": id, "error": {…} }]`: sites a call left out, and why, as any failure is told. Was strings. |
| `via` | `{ "tiers", "method", "started_by", "browser" }`: what loaded the pages (`quiet`, `browser`), the config's `method`, whose browser loaded them (`user` or `ssoxy`: `method` does not say when `render` is set, ADR 0068), and that browser by its id (`chrome`), as `--browser` takes it. `own` is gone. |
| `host` | The host an error is about. |

All names are snake_case. A new field follows the table; a test (`ssoxy schema`'s golden) shows
every name an answer has.

### `ssoxy schema`

`ssoxy schema [COMMAND…] [--json]` prints, for each command, its flags (name, required, values,
default, environment variable, help), its effects (`reads_session`, `loads_pages`, `writes_files`,
`changes_accounts`, `serves`, `runs_command`, `asks_user`) and the JSON Schema of its `data`. The
flags come from the clap definitions, so they can't drift. The effects and data types are a table
in `crates/ssoxy/src/schema.rs`, and a test fails for a command with no entry, and for an entry
whose command is gone. The data schema describes what the type serializes to, so a field that may
be left out is not required.

## Evidence

- `crates/ssoxy/tests/golden/` has one file per command that prints an envelope (20 files, the
  failure shapes included). A test per crate that prints one writes it
  (`SSOXY_WRITE_GOLDEN=1`), and `every_envelope_has_a_golden_that_fits_its_schema` checks that each
  file has exactly `ok`, `data` or `error`, and `warnings`, that its `data` has every field its
  command's schema requires, and none the schema doesn't describe. A change to the contract is a
  diff in those files.
- `the_docs_list_every_code_and_reason_once` fails when a code or a reason is not once in the
  table of [When a site says no](https://ssoxy.felipecrs.com/web/errors/), and
  `the_exit_codes_page_names_every_exit_code` when a class is missing from the exit codes page.
- The search that no longer falls through is `a_refused_engine_is_the_answer_and_no_other_is_tried`:
  Google shows a captcha, Bing would answer, and only Google is loaded.

## Considered

- **JSON when stdout is not a terminal.** Rejected: it makes the same command print two things
  depending on what is on the other end, and `ssoxy web search … | less` should read as text.
- **An exit code per error.** Rejected above.
- **`fix` next to `agent` and `user`.** Rejected: a third place to say what to do.
- **A cursor or a watch mode for a check that is still open.** Not built: a call that waits, or
  stops with `needs_user`, is enough, and the extension's `act.js` needed no change.
- **`ok` as the exit code's mirror only for failures.** Rejected: an agent that reads `ok` alone
  must be right for a partial answer too.

## Consequences

- Breaking for anyone who parsed `--json` (now inside `data`), the codes `captcha`, `sign_in`,
  `consent`, `subscription` (now `needs_user` and a `reason`), `site` in a failure (`host`), the
  names in the table above, `needs_you` in a recipe's `stop_if.outcome` (`needs_user`),
  `--show-challenges` and `SSOXY_SHOW_CHALLENGES`, and the stdout of `install`, `uninstall` and
  `cookies` (now stderr, or `--json`).
- The MCP tools answer the new names, and their instructions say how to read `needs_user`.
- The commands' words are ADR 0037's; `crates/ssoxy/src/schema.rs`'s table follows them, and a test
  fails for a command that has no entry.
