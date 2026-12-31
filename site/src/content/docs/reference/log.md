---
title: The local log
description: What ssoxy writes down about what it did for you, how to read it, and what each line holds.
sidebar:
  order: 7
---

ssoxy keeps one log, `log.jsonl`, in its data folder (`SSOXY_HOME`, or `ssoxy` in the OS's local
data folder, as for [the shims](/guides/cli-shims/)). It is for you: nothing reads it unless you
do, and nothing leaves your machine. On Linux and macOS only you can read it.

```powershell
ssoxy log                      # the latest 20 entries, newest last
ssoxy log --since 2h           # the last two hours (also 30m, 7d, 2w, a date, a timestamp)
ssoxy log --event tool --client claude-code --limit 0
ssoxy log --host www.example.com --json
```

`ssoxy log` needs no browser and no extension. It prints a table, with a `TASK` column when an entry
is about an MCP task, to find the one your host's error names; `--json` prints the
[envelope](/reference/for-agents/) with each entry as it was written, so a script and an agent read
the same thing as the file does. See [its flags](/reference/cli/).

## What it holds, and what it never does

- **What:** which command ran, for which site's host, which tools an agent called and for which MCP
  client, which actions ran on which page, and how each ended and how long it took.
- **Never:** a cookie, a token, a password, what was typed into a field, a search's text, or a
  page's content. An address loses its query string (`?…` says there was one), its fragment and any
  user name or password *as it is written*. Its path stays, because it says which page it was; a
  site that puts a secret in a path puts it in the log.
- **How long:** past 4 MiB the file is set aside as `log.jsonl.1`, which replaces the one before.
  The log holds at most about 8 MiB, always the newest lines, and no line is lost to a rotation.
  Set [`log.keep-days`](#settings) to also age lines out. Delete the files whenever you like. An
  action's daily limit counts only today's lines of both files: deleting them gives it back.
- **Not as root:** on Linux and macOS a command run as root (`sudo ssoxy setup --system`) writes no line: it is the machine's, not yours, and a file it made in your data folder would belong to root.
- **When:** a command writes its one line when it ends, with the time it began. A command that is
  killed (`kill -9`, a host that stops a stdio server) writes none; its `tool` and `action` lines
  were written as each call ended or before each click.

## Settings

In [the config file](/reference/configuration/):

```jsonc
{ "log": { "enabled": true, "keep-days": 30 } }
```

| Key | Default | What it does |
|-----|---------|--------------|
| `log.enabled` | `true` | `false` stops ssoxy writing to the log: no `run`, `mcp`, `tool`, `running`, `waiting` or other line. Lines already there stay (`ssoxy log` still shows them) until you delete them or `keep-days` ages them out. [The dashboard's](/reference/cli/) "In use now" says the log is off, because it can only tell what is running from the log. **Not turned off:** the `action` lines. An action's daily limit counts them, and without them a loop could claim past it. |
| `log.keep-days` | not set | How many days a line is kept, from 1 to 3650. A line is kept **at least** that long and goes within **three times** that: once the first line of `log.jsonl` is older than the retention the file is set aside whole, but only when no file is already set aside, and the file set aside is deleted once its last line is older. Nothing is rewritten, so a line written meanwhile is never lost. A line that can't be read as the first one means nothing is set aside. It is checked once, as a command starts. Without it, only the size limit applies. |

A value out of range is refused, naming the key. The log is read as `log.enabled` was when the
command started: a long-running `mcp` or the dashboard keeps what it read.

## Lines

Each line is one JSON object, written whole. Every line has an `event`, first, and an `at`
timestamp (UTC); the other fields belong to the event. An event is added with its own name; a field
is never removed or given another meaning. `ssoxy log` shows an event it doesn't know as it is.

| Event | Written by | Fields besides `event` and `at` |
|-------|------------|---------------------------------|
| `run` | `ssoxy run` and the [shims](/guides/cli-shims/) | `command`, `host`, `outcome`, `error`, `exit`, `duration_ms` |
| `mcp` | `ssoxy mcp`, with a site or without | the same; no `host` without a site |
| `request` | [`ssoxy request`](/guides/request/) | the same |
| `cookies` | `ssoxy cookies` | the same |
| `web` | every `ssoxy web …` command that does something (not `web catalog list`) | the same; `host` for `web fetch` and `web website`, else none |
| `allow` | `ssoxy allow add` and `remove`, "Allow always" in a dialog, and your yes to `request_access` | `command`, `hosts`, `outcome`, `error`, `exit`, `duration_ms` |
| `tui` | each change made in [the dashboard](/guides/dashboard/): `tui allow add`, `tui allow remove`, `tui set <key>` for a key at the top of the config file (`tui set web.method`) and `tui site set <key>` for a site's (`tui site set browser`): the key, never the value | `command`, `host` (a site's), `hosts` (the allow list's), `outcome`, `exit`, `duration_ms` |
| `setup`, `uninstall`, `shim` | the command (`shim add`, `sync`, `remove`) | `command`, `outcome`, `error`, `exit`, `duration_ms` |
| `reload` | a running `ssoxy mcp`, with or without a site, that [swapped itself](/concepts/how-it-works/#replacing-ssoxy-or-its-config-while-a-server-runs) for a new one, or could not (`failed`, with `error` `other`): `command` is `reload config`, `reload ssoxy` or `reload config and ssoxy`, and `duration_ms` is how long the new one took to be ready | `command`, `outcome`, `error`, `exit`, `duration_ms` |
| `tool` | each call of an MCP tool of `ssoxy mcp` with no site | `tool`, `task`, `client`, `host`, `site`, `outcome`, `error`, `tiers`, `duration_ms` |
| `dropped` | `ssoxy mcp` with no site, when a [task](#dropped) is stopped or given up before your host read its result | `tool`, `task`, `client`, `host`, `site`, `why` |
| `unread` | `ssoxy web` and `ssoxy mcp`, when a page of a site you haven't allowed couldn't be read with [no session](/web/browsers/#sites-you-havent-allowed-in-the-extension) either, so the call ended as `site_not_allowed` | `command`, `host`, `why` (such as `a captcha or bot check`; left out when it was never tried) |
| `check` | `ssoxy web` and `ssoxy mcp`, when a page they read showed a [captcha or bot check](/web/errors/#when-a-check-shows-up) for you to answer in your browser (an action's is on its `action` line) | `command`, `host` |
| `download` | each file [`download`](/web/download/) saved, from the command line or the MCP tool | `url` (without its query), `host`, `size`, `session` |
| `action` | [an action](/web/actions/) | see below |

`ssoxy log`, `schema`, `tui`, `allow list`, `shim list`, `mcp config` and `web catalog list` only
read ssoxy's own state and write nothing (what the dashboard changes it writes as `tui` lines), and
neither does `hook`, which only answers the agent's host.

A command that keeps running (`run` and `mcp`, with `--port` too) also writes a
line with `outcome: "running"` and its `pid`, with the same `command`, `host` and `at` as the line
it writes when it ends. It writes it only after it has lived for a second, so a short `run` writes
one line, as before. A long-lived command writes it again if the log was rotated since, so the file
it is in always has it. `ssoxy log --json` lists these lines like any other, with `outcome:
"running"`: one without an ending line is a command that is still running or that was killed.
[The dashboard](/guides/dashboard/) tells them apart by the process: the process id must be alive as
you, and must have started when the line says.

An `mcp` that [swaps itself](/concepts/how-it-works/#replacing-ssoxy-or-its-config-while-a-server-runs)
for a new one is two processes: the one your host started, and the server it runs, which changes
with each swap. The one that is started by your host writes the `running` line and the line of the
end. The server writes only its `waiting` lines, and the `running` line that ends each one, with
the `pid` and the `at` of the process your host started, so that they are one entry in the
dashboard, and the line of that process's end closes them all.

A command, long-lived or not, that waits for you writes a line with `outcome: "waiting"`, a `waiting`
field that says for what, its `pid` and the `command` and `at` of the line it writes when it ends.
`since` is when the wait began: `at` is when the command did, which for an `mcp` that serves for
a day can be hours before. Its `host` is the site it waits on. `waiting: "allow"` is a wait for you to allow the site, with
**Allow** on ssoxy's card or in the extension, and `waiting: "sign_in"` a wait for you to sign in. The wait
ends with the next line of the same process: a `running` line when the command goes on (an `mcp`
call that was allowed), or the line of its end. [The dashboard's](/guides/dashboard/) "Waiting now"
reads them, whether the overlay card showed or not. Only a host is written: never a page, a query
or a cookie.

| Field | What it holds |
|-------|---------------|
| `command` | The command's words: `web search`, `allow add`. |
| `host` | The site's host the command used your session for (`run`, `mcp`, `request`, `cookies`), the page's (`web fetch`, `web probe`, `web screenshot`, `web catalog new`, `tool` and `dropped` with a `url`), always a host and never an address. |
| `hosts` | The hosts `allow` added or removed, as `allow` has them: `www.example.com`, `*.example.com`. |
| `client` | Your MCP host's name, when it gave one. |
| `task` | The MCP task's id, on the `tool` line of a call that went on as a task and on its `dropped` line: the id your host's errors name (`unknown task: <id>`). |
| `tool`, `site` | The MCP tool, and the catalog id of the site the call named (`run_action` and `list_actions`). A tool or site that doesn't exist is logged as `unknown`, whatever the agent sent. |
| `tiers` | On a `tool` line: what loaded the call's pages, as the answer's `via.tiers` says: `quiet` (an HTTP request: under `cookies` and `capture`, or under `extension` for a site not allowed there, with no session), `browser` (under `extension`, your browser, or for such a site ssoxy's own, with no session), or both. Left out when no page loaded (they came from the cache). A `web` line of the command line doesn't have it: its `--json` answer does. |
| `outcome` | `running` or `waiting` (see above); `done`; `needs_user` (a site wants you first: a check, a sign-in, or a host you haven't [allowed](/reference/configuration/)); `declined`; `failed`; `exited` (an exit code other than 0 that isn't ssoxy's error: a command's own, or a partial answer's 1). |
| `error` | The [error code](/web/errors/) of a failure, such as `site_not_allowed`: never its message. |
| `exit` | The exit code, as [exit codes](/reference/exit-codes/) lists them. |
| `duration_ms` | How long it took. |
| `pid` | The process id, on a `running` or `waiting` line only. |
| `waiting` | What a `waiting` line waits for you to do: `allow` or `sign_in`. |
| `since` | When the wait of a `waiting` line began. A line without it (an older ssoxy's) is aged from `at`. |

### `dropped`

A call that waits (on you, mostly) goes on as an MCP task, and your host asks for its result later. The server keeps that result for the task's time limit after the call ends, which the task announces as `ttlMs` (25 minutes with the three default search engines). A `dropped` line says why a result may be lost, in `why`. A task gets one at most:

| `why` | What happened |
|-------|---------------|
| `the host did not read its result in time` | The call ended, and the time limit passed again without your host reading the result. The call's `tool` line, with the same `task`, says how it ended. |
| `it ran past its time limit and was stopped` | The call was still running at the time limit. It has no `tool` line. Your host can still read that the task failed. |
| `the host cancelled it` | Your host sent `tasks/cancel`, as one does when it can't show you the task's question. A call that had not ended has no `tool` line. |
| `the server ended before the host read its result` | Your host stopped the server, or closed its session, while the task ran or its result waited. |

A server that is killed writes none of these.

### `action`

What [an action](/web/actions/) did on a site for you: a line before each page load or click
(`outcome: "acting"`), and one for each item it ran on, whatever came of it (`done`, `needs_user`,
`failed` or `unknown`). The daily limit of an action counts these lines.

| Field | What it holds |
|-------|---------------|
| `site`, `action`, `item` | What it acted on: the catalog id, the action's id, the item's title. |
| `url` | The page, without its query string. |
| `params` | The values you confirmed. |
| `confirmed` | How you said yes: `form` (your MCP host's), `dialog` or `terminal`. |
| `client` | Your MCP host's name, when it gave one (it was `host` before, which now means a site's host in every event). |
| `outcome`, `detail` | How it ended, and what ssoxy or the page said, cut at 300 characters, addresses without their query strings. |
| `cause` | What stopped it for you: a captcha's frame, a path or a title, cut and cleaned the same way. |
| `again` | The item ran once more, after you answered the page that stopped it. |

Another file sits next to the log, `actions-seen.json`: the open items `ssoxy web actions notify`
already told you about. It is state, not log.
