---
title: The local log
description: The one file where ssoxy writes down what it did for you, and what each line holds.
sidebar:
  order: 7
---

ssoxy keeps one log, `log.jsonl`, in its data folder (`SSOXY_HOME`, or `ssoxy` in the OS's local
data folder, as for [the shims](/guides/cli-shims/)). It is for you: nothing reads it unless you
do, and nothing leaves your machine.

Each line is one JSON object, written whole before the work it records goes on. Every line has an
`event`, first, that says what kind it is, and an `at` timestamp; the other fields belong to the
event. Today there is one event.

## `action`

What [an action](/web-tools/actions/) did on a site for you: a line before each page load or click
(`outcome: "acting"`), and one for each item it ran on, whatever came of it (`done`, `needs_user`
or `failed`). The daily limit of an action counts these lines, so deleting them gives it back.

| Field | What it holds |
|-------|---------------|
| `at` | When. |
| `site`, `action`, `item`, `url` | What it acted on. |
| `params` | The agent's values, as you confirmed them. |
| `confirmed` | How you said yes: `form` (your MCP host's), `dialog` or `terminal`. |
| `host` | Your MCP host's name, when it gave one. |
| `outcome`, `detail` | How it ended, and what the page said. |
| `cause` | What stopped it for you: a captcha's frame, a path or a title. |

The log holds no cookies, and none of the keys or codes a store hands out: those go only to you, in
the answer. On Linux and macOS only you can read it. It is never trimmed: delete it, or its old
lines, when you like (an action's daily limit counts only today's). Another state file sits next to it, `actions-seen.json`: the open items `ssoxy web
actions notify` already told you about.
