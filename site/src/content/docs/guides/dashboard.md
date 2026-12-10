---
title: The dashboard
description: ssoxy with no command opens a terminal dashboard of what is in use, the sites and the allow list, the log and the health checks.
sidebar:
  order: 5.7
---

Run `ssoxy` with no command in a terminal and it opens a dashboard: what ssoxy is doing for you
now, which sites may use your session, what it did, and whether it is set up. It is for you at a
keyboard. In a pipe or a script `ssoxy` with no command prints its help, as it always did, and
`ssoxy tui` without a terminal on stdin and stdout is a usage error (exit code 2). An
[agent](/reference/for-agents/) that runs commands through pipes never gets the dashboard.

```powershell
ssoxy          # in a terminal: the dashboard
ssoxy tui      # the same, by name
```

It reads the files ssoxy already writes (the [config file](/reference/configuration/) and the
[local log](/reference/log/)) and asks the extension's host who is connected. It starts no browser,
opens no page and needs no running ssoxy. It changes only the allow list and a site's `method` and
`browser`, the way [`ssoxy allow`](/reference/cli/) and the config file do, and writes a `tui` line
to the log for each change. A cookie is never in these files, so it is never on the screen; a
site's `env` values and the arguments of its `command` are not shown either, since a token may be
in them.

## Keys

| Key | What it does |
|-----|--------------|
| `1`-`4`, `Tab`, `Shift-Tab` | Switch tab. |
| `↑` `↓`, `j` `k`, `PgUp` `PgDn`, `g` `G` | Move the cursor. |
| `/` | Filter the list of the tab by words; `Enter` keeps the filter, `Esc` drops it. |
| `r` | Read the files again. |
| `?` | Help. |
| `q`, `Ctrl-C` | Quit. |

`NO_COLOR` turns every color off; weight and underline then say what color would.

A key with `Ctrl` or `Alt` does nothing, except `Ctrl-C`, so a terminal's own shortcuts never change a
setting. The cost is that characters typed with `AltGr` (on some keyboard layouts) cannot be typed
into a prompt; hosts are ASCII, so this only matters for a filter. A paste goes into the prompt that
is open (its first line only) and is ignored anywhere else.

## Services

What is in use now and lately. The frames in this page are drawn by the dashboard's own tests, from
a sample config file and log.

```text
◆ ssoxy 0.0.0-development  ~/.config/ssoxy/config.jsonc                      2026-12-10 12:00:00 UTC
 1 Services   2 Sites   3 Log   4 Health
╭ In use now ──────────────────────────────────────────────────────────────────────────────────────╮
│● mcp         mcp.example.com             for 30m    pid 4242                                     │
╰──────────────────────────────────────────────────────────────────────────────────────────────────╯
╭ Extension ────────────────────────────────╮╭ How each session is read ───────────────────────────╮
│Connected in no browser.                   ││default: extension in the browser that answers       │
│Health explains what is missing.           ││auto       extension  ssoxy web, wiki                │
│                                           ││brave      cookies    grafana                        │
│                                           ││                                                     │
│                                           ││                                                     │
╰───────────────────────────────────────────╯╰─────────────────────────────────────────────────────╯
╭ Used in the last hour ───────────────────────────────────────────────────────────────────────────╮
│  SITE                            USES PROBLEMS  LAST     HOW IT ENDED                            │
│  www.gog.com                        1        0  1m ago   gog claim done                          │
│  www.example.com                    2        1  1m ago   web fetch failed                        │
│  nope.example                       1        1  5m ago   run needs_user                          │
│  grafana.example.com                1        0  10m ago  run done                                │
│  old.example.com                    1        1  20m ago  run exited                              │
│                                                                                                  │
╰──────────────────────────────────────────────────────────────────────────────────────────────────╯
 w window 5m/1h/24h  Enter see it in the Log  / filter  Tab next  ? help  q quit
```

- **In use now** lists the commands that keep running (`run`, `mcp`, `web mcp`), with their host and
  process id. They write a `running` line to the log once they have run for a second; a command that
  was killed wrote no ending, and one whose process is gone (or was started at another time than the
  line says, as when the system reuses its process id) is not listed.
- **Extension** lists the browsers where the ssoxy extension is connected, with its version.
- **How each session is read** groups the sites of the config file, and `ssoxy web`, by browser and
  method.
- **Used in the last…** counts, per site, the commands, tool calls and actions in the last 5
  minutes, hour or 24 hours, with how many ended in something that wants a look and how the last one
  ended. The MCP clients that made calls are listed beside it on a wide terminal.

| Key | What it does |
|-----|--------------|
| `w` | Window: 5 minutes, hour, 24 hours. |
| `Enter` | Open the site's lines in the Log tab. |

## Sites

Every site of the config file, the `allow` list, and the hosts turned away in the last 24 hours.

```text
◆ ssoxy 0.0.0-development  ~/.config/ssoxy/config.jsonc                      2026-12-10 12:00:00 UTC
 1 Services   2 Sites   3 Log   4 Health
╭ Sites ───────────────────────────────────────────────────────────────────────────────────────────╮
│Sites in the config file                                                                          │
│✓ grafana        cookies    brave    grafana.example.com                                          │
│✗ wiki           extension  auto     wiki.example.com                                             │
│Allowed hosts (`allow`)                                                                           │
│  grafana.example.com                                                                             │
│  *.example.org                                                                                   │
│Turned away in the last 24 hours (`a` allows one)                                                 │
│  nope.example                             1×                                                     │
│                                                                                                  │
╰──────────────────────────────────────────────────────────────────────────────────────────────────╯
 a allow  x remove  m method  b browser  / filter  r reload  Tab next  ? help  q quit
```

A site with `✓` has a host that `allow` lets use your session; `✗` says every command for it fails
with `site_not_allowed`.

| Key | What it does |
|-----|--------------|
| `a` | Allow a host. A prompt takes a host, a `*.domain`, a URL or a site's name, as `ssoxy allow add` does; `Enter` allows it. On a host turned away, the prompt has it typed in. `*` is never added: write it in the file yourself. |
| `x` | Take the host under the cursor out of `allow`, after a `y` (`Enter` also confirms; any other key cancels). |
| `m` | Set the site's `method`: `cookies`, `extension`, `capture`, and then not set (the site follows the defaults). |
| `b` | Set the site's `browser` the same way. |

The config file keeps its comments and layout. A value it would refuse, such as a `profile` on a site
that no longer reads cookies, is refused with the reason and the file is not touched.

## Log

Every line of `log.jsonl`, newest first, as [the local log](/reference/log/) describes them. The
detail pane shows the line with anything that looks like a secret taken out again, since the log is
a file anyone can write to.

| Key | What it does |
|-----|--------------|
| `Enter` | Show or hide the line. |
| `e` | Only lines that ended in something that wants a look: `failed`, `needs_user`, `declined`, `exited`. |
| `t` | Only one kind of line (`run`, `mcp`, `web`, `tool`, `action`, `allow`, `tui`, …); press again for the next. |
| `/` | Words that must all be in the line's kind, name, host, client, result or error. |
| `f` | Follow the newest line. Moving the cursor stops it. |

## Health

Whether ssoxy is set up. The first part reads files: the config file parses, `allow` is not empty,
no site would fail, the log's size, and which Chromium browsers have a profile folder for the
`cookies` method. The second part is `ssoxy setup --json` run in a hidden child, which asks each
browser's host whether the extension is connected and may read your sites; it runs when you first
open the tab and again on `r`. It only checks: to register a browser, run
`ssoxy setup --browser <name>`.

## What it does not do yet

Editing every key of the config file, browsing the [catalog](/web/catalog/) and the
[actions](/web/actions/) of `ssoxy web`, and the extension's permissions per browser are for later.
Until then the config file and `ssoxy web` do them.
