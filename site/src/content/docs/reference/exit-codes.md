---
title: Exit codes and signals
description: What ssoxy's exit code means, and how it passes SIGTERM and Ctrl-C on to the command.
sidebar:
  order: 5
---

Four exit codes are ssoxy's own, and they mean the same for every command, with `--json` or
without (`web catalog check` adds two, [below](#web-catalog-check)). They are classes, not reasons: the
reason is the error's `code` (see [When a site says no](/web/errors/) and
[For agents](/reference/for-agents/)).

| Code | Meaning |
|------|---------|
| `0` | The command did all of its job. With `--json`, `ok` is `true`. |
| `1` | It answered only in part, or it needs you, or you said no: some stores failed or none answered, a site showed a check or a sign-in page (`needs_user`), you haven't allowed the site yet, in `allow` or in the extension (`site_not_allowed`), you declined the confirmation (`declined`). A question that your MCP host asks (a check to answer, a site to allow) ends with the same code when you say no, or don't answer in time (five minutes; 45 seconds for a tool call of `ssoxy web mcp` that is no task). With `--json`, `ok` is `false`, with `data` for a partial answer and `error` for none. |
| `2` | The arguments to ssoxy are wrong (`invalid_input`; usage on stderr). |
| `70` | ssoxy itself failed, before or while running (details on stderr; with `--json`, the `error`). |

Without the extension (the `cookies` or `capture` method), `web products`, `stays`, `flights` and `promos`
leave out by default the sites that load only in your own browser, and say so in `skipped`. That is
a partial answer, so such a run exits `1` with `ok: false` until you name the sites to search
(`--source`).

`ssoxy run` and a shim also pass on the command's own code, which is not ssoxy's to say anything about:

| Code | Meaning |
|------|---------|
| the command's own code | the command exited on its own (on Windows, all 32 bits of it) |
| `128` + signal number | the command was killed by a signal (Linux and macOS); after a Ctrl-C that kills it, ssoxy dies of `SIGINT` instead (see below), which shells show as `130` |

## `ssoxy web`

A `web` command that is stopped before it is done, by Ctrl-C or a signal, exits with the shell's
code for it: `130` for Ctrl-C, `143` for SIGTERM and `129` for SIGHUP. With `--json` stdout still
gets its one object, `{"ok": false, "error": {"code": "other", …}}`, before it exits.

## `web catalog check`

[`ssoxy web catalog check`](/web/check/) says which entries work, so it has two codes more,
which a script can tell apart from `1`:

| Code | Meaning |
|------|---------|
| `0` | Every entry works. |
| `1` | An entry is broken. |
| `3` | No entry is broken, but some need you: a sign-in, allowing the site in the extension, a captcha. |
| `2` | A name is not an entry with a test case, or a flag is wrong. |
| `70` | ssoxy itself failed, such as when it can't reach the browser. |

With `--report`, which prints the body of an issue for one broken entry: `0` it printed a report,
`3` the entry needs you, `4` it works, so a script files an issue only after a `0`. With `--json`,
`ok` is `true` exactly when the code is `0`.

## `request` and `setup`

`ssoxy request` has its own, since its "command" is one HTTP request: `0` for a status below 400,
`1` when you have to act (the session expired, the site isn't allowed in `allow` or in the extension, or `limits` refused the request), `22` for 400 or more (curl's `--fail` code),
`2` for wrong arguments and `70` when ssoxy fails. See
[Make one request](/guides/request/#exit-codes). Its stdout is the site's answer as it sent it, and
its `--json` is curl's (a JSON body to send), so it prints no envelope: ssoxy's own failures are
text on stderr.

`ssoxy setup` exits `0` when it found nothing missing, or after it registered a browser, and `1`
when something is missing: with `--json`, `ok` is then `false`, and `data.missing` says what.

## `hook`

`ssoxy hook` is run by an agent host, not by a person, and speaks the host's own protocol: it
prints the host's JSON on stdout (no `--json` envelope) and exits `0` whatever happens, even for arguments it can't read, because Claude Code
reads `2` and Copilot any non-zero code as "block this tool call". See
[Install ssoxy as an agent plugin](/guides/agent-plugin/).

## Stopping

To stop, ssoxy passes `SIGTERM` on to the command, as MCP hosts send it, and kills the command if it
is still running 0.9 seconds later, before the host's own kill 1 or 2 seconds after its `SIGTERM`.

Ctrl-C in a terminal reaches the command too, and ssoxy waits for it to finish, however long its
cleanup takes. If the command dies of the Ctrl-C, ssoxy then dies of `SIGINT` too on Linux and
macOS, so the shell stops a script or loop that runs it, as it would without ssoxy; a command that
catches the Ctrl-C and exits keeps its exit code.

A `SIGINT` from elsewhere it passes on as it does `SIGTERM` when it is not in a terminal's
foreground, as under an MCP host; in the foreground ssoxy can't tell one from a Ctrl-C, so it waits.

If ssoxy itself is killed, the command ends with it on Windows (with anything it started) and on
Linux; on macOS it keeps running. What the command leaves running when it ends on its own, such as
a browser it opened to log in, keeps running, as it would without ssoxy.

## Terminals

On Linux and macOS, a command you run from your terminal gets a terminal of its own, as under
`ssh -t`. A Windows console gets the command's output as it is.
