---
title: For agents
description: The one JSON shape every ssoxy command prints with --json, its exit codes, and how an agent learns what a command takes and changes.
sidebar:
  order: 6
---

An agent that runs `ssoxy` from a shell reads one thing: the output of `--json`. It is the same
for every command that prints data, and it is the same data an MCP host gets from the
[web tools](/web/) as `structuredContent`.

```sh
ssoxy web search "rust html to markdown" --json
```

```json
{
  "ok": true,
  "data": { "engine": "bing", "results": [ … ], "results_total": 10, "via": { … } },
  "warnings": []
}
```

| Field | What it holds |
|-------|---------------|
| `ok` | `true` when the command did all of its job, which is exit code `0`. |
| `data` | What the command answered, exactly what its MCP tool answers as `structuredContent`. With `ok: false`, an answer that is only partial, such as stores that failed next to stores that didn't. |
| `error` | Instead of `data`, when there is no answer: `{"code", "message", …}`, the same object every failure is ([When a site says no](/web/errors/)). `code` is what to branch on; `agent` says what to do next, `user` what to ask the person. |
| `warnings` | Anything to know about the run, said once: a list of strings, always there. |

`ssoxy` with no command opens [a dashboard](/guides/dashboard/) at a terminal, and only there: an
agent that runs `ssoxy` through pipes has no terminal on stdin and stdout, so it gets the help, and
`ssoxy tui` is a usage error that says so. An agent in a pseudo-terminal it controls (tmux, `script`)
could still open it, which is no more than it can do with `ssoxy allow add` or the config file: the
permission its host asks for a shell command or a file write is what guards the allow list.

`--json` is the only thing that chooses. A pipe doesn't turn it on, and a terminal doesn't turn it
off. Without it, the data is plain text on stdout, and every message for a person goes to stderr.
With it, stdout has the one object and nothing else.

## Exit codes

`0` success, `1` the answer is partial or the user has to act or said no, `2` the arguments are
wrong, `70` ssoxy itself failed. The same for every command, with or without `--json`, and the same
as `ok`: [Exit codes](/reference/exit-codes/). The reason is in `error.code`, never in the exit
code. Partial means a store or site of `web products`, `stays`, `flights` or `promos` failed or was
left out, or an action of `web actions list` could not be read: `ok` is `false`, `data` holds the
answers of the others, and each failed one has its own `error`. (The MCP tools set `isError` only
for an answer that failed as a whole.) A usage error under `--json` is the same object,
`invalid_input`, on stdout; clap's text stays on stderr. The flag takes no value: `--json=true` is a
usage error too, with the envelope.

Two commands are the exception. [`web catalog check`](/reference/exit-codes/#web-catalog-check) says
which entries work, with codes of its own. [`request`](/guides/request/) is `curl` for a site: its
stdout is the site's answer, its `--json` is curl's (a JSON body to send), so it prints no envelope,
not even for a usage error, and its exit code is `22` for an HTTP status of 400 or more and `1` when
the user has to act: a sign-in, a site to allow, or a request their
[`limits`](/reference/configuration/#limits) refused.

## When the user has to act

A site that shows a captcha, a sign-in, a consent or a subscription page is the error code
`needs_user`, and `reason` says which of the four. ssoxy waits for the person when it can tell them
(its notice, or a form of your MCP host where that can be asked), goes on with the same call once
they have answered, and otherwise stops, naming the site. A tool call of `ssoxy mcp` that is no MCP task (`run_action` aside) waits until
45 seconds after it started, then answers `needs_user` or `site_not_allowed`: ask the person, then call again. A site the person hasn't allowed in the extension is read
[with no session](/web/browsers/#sites-you-havent-allowed-in-the-extension) when that answers, and
the answer's `warnings` say so: tell the person, if the page should show what they see signed in.
Otherwise ssoxy tells the person,
and the call goes on once they click Allow; with nobody to tell, `site_not_allowed` comes at once,
with the click in `user`. An agent connected to `ssoxy mcp` asks with the tool `request_access`,
every site in one call, which the person answers; `status` says beforehand what would fail, and
afterwards what was refused. `ssoxy request` and `ssoxy run` wait for it too, up to five minutes, when
somebody can be told (a terminal, a notification or a dialog). So does `ssoxy web` for a page that
needs the person's session: they allow the site in the extension, or with **Allow** on ssoxy's card
when ssoxy's own browser loads the page. An agent that runs these through pipes
passes `--ask never --notify never` and is answered at once, with `site_not_allowed` or
`needs_user`. It never looks for another way around a check by itself, and neither should the agent
before the person has answered: ask them, name the site, then call again.

## Finding where a site's data comes from

`ssoxy web probe <url>` (the MCP tool `probe`) answers how a page can be read, by its structure: the
requests it makes, the shape of its JSON, the names of its cookies, and what `--select` selectors
match. It never gives a value and runs no script of yours: [Find where a page's data comes
from](/web/probe/). Use it, not a debugger, before writing a catalog entry.

## A picture of a page

`ssoxy web screenshot <url> --output page.png` (the MCP tool `screenshot`, which sends the picture as
image content) takes a picture of a page, or of one element with `--selector`. It costs about 1,400
tokens, where `fetch` costs a few hundred: read a page with `fetch`, and take a picture only for what
text can't say (how something looks, a chart). With a `.svg` output (`format: svg`), an `<svg>`
element named by `--selector` comes back [as SVG](/web/screenshot/#a-chart-or-an-icon-as-svg), in the
answer's `svg` for the MCP tool. It takes none of a captcha, a sign-in or a consent
page, which are `needs_user` as for `fetch`. Under the `extension` method with no `render`, a picture
often has no session although `fetch` reads the page signed in, and `warnings` says so: take a price,
a tax or an account detail from `fetch`, not from that picture. See
[Take a screenshot](/web/screenshot/).

## A file

`ssoxy web download <url>` (the MCP tool `download`) saves a file, with the user's session where its
site is in `allow`, and answers with its `path`, `size` and `type`. No tab opens in their browser,
and nothing is written over, opened or run. Read a web page with `fetch`: [Download a
file](/web/download/).

## What a command takes and changes

```sh
ssoxy schema web search --json
```

Prints, for each command, its flags (name, whether required, its values and default), what it does
besides printing (`reads_session`, `loads_pages`, `writes_files`, `changes_accounts`, `serves`,
`runs_command`, `asks_user`), and the JSON Schema of its `data`. Without a command, all of them.
It comes from the same definitions `--help` does, so it can't be out of date.

## Names in the data

One scheme, in every answer:

| Name | Means |
|------|-------|
| `<list>_total` | How many items the source has, at least as many as the list shows: `results_total` next to `results`. |
| `<list>_first` | The 1-based position of the first item shown, in the source's own order. |
| `more` | The source has more than it showed. |
| `warnings` | Something to know about this answer, said once. |
| `via` | How the pages were loaded: `{"method", "started_by", "browser", "tiers"}`, the browser by its id (`chrome`). `method` is where the session comes from, and `started_by` whose browser loaded the pages: `user`, their own running browser, or `ssoxy`, one it started without a window (`cookies`, `capture`, `extension` with `render`, and `extension` when every page a browser loaded was of a site the user hasn't allowed, read with no session). `tiers` is what loaded them: `quiet` for an HTTP request that held the content, `browser` for a browser (both when a page came back short of its content and a browser loaded it again), and absent when every page came from the cache. Under `extension` it is `browser`, or `quiet` for a page of a site the user hasn't allowed in the extension, which ssoxy fetched itself with no session at all. |
| `host` | The host an error is about. |

## Versioning

The contract has a version, which `ssoxy schema` reports as `contract`. Within a version a field
may be added, and none is removed, renamed or given another meaning. A change that would do that
is a new version, and ssoxy says so in its release notes.

## Reading these docs

The whole site is one Markdown file at [llms-full.txt](https://ssoxy.felipecrs.com/llms-full.txt),
and [llms.txt](https://ssoxy.felipecrs.com/llms.txt) lists what else there is. Point an agent at
the first one before it sets ssoxy up.
