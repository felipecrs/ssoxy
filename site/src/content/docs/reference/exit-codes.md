---
title: Exit codes and signals
description: What ssoxy's exit code means, and how it passes SIGTERM and Ctrl-C on to the command.
sidebar:
  order: 5
---

Four exit codes are ssoxy's own, and they mean the same for every command, with `--json` or
without. They are classes, not reasons: the reason is the error's `code` (see
[When a site says no](/web-tools/errors/) and [For agents](/reference/for-agents/)).

| Code | Meaning |
|------|---------|
| `0` | The command did all of its job. With `--json`, `ok` is `true`. |
| `1` | It answered only in part, or it needs you, or you said no: some stores failed or none answered, a site showed a check or a sign-in page (`needs_user`), you declined the confirmation (`declined`). With `--json`, `ok` is `false`, with `data` for a partial answer and `error` for none. |
| `2` | The arguments to ssoxy are wrong (`invalid_input`; usage on stderr). |
| `70` | ssoxy itself failed, before or while running (details on stderr; with `--json`, the `error`). |

`ssoxy run` and a shim also pass on the command's own code, which is not ssoxy's to say anything about:

| Code | Meaning |
|------|---------|
| the command's own code | the command exited on its own (on Windows, all 32 bits of it) |
| `128` + signal number | the command was killed by a signal (Linux and macOS); after a Ctrl-C that kills it, ssoxy dies of `SIGINT` instead (see below), which shells show as `130` |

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
