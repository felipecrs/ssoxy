---
title: The dashboard
description: ssoxy with no command opens a terminal dashboard of what is in use, the sites, settings and allow list, the extension, the catalog and actions, the log and the health checks.
sidebar:
  order: 5.7
---

Run `ssoxy` with no command in a terminal and it opens a dashboard: what ssoxy is doing for you
now, which sites may use your session, what it did, whether it is set up, and every setting of the
config file. It is for you at a keyboard. In a pipe or a script `ssoxy` with no command prints its help, as it always did, and
`ssoxy tui` without a terminal on stdin and stdout is a usage error (exit code 2). An
[agent](/reference/for-agents/) that runs commands through pipes never gets the dashboard.

```powershell
ssoxy          # in a terminal: the dashboard
ssoxy tui      # the same, by name
```

It reads the files ssoxy already writes (the [config file](/reference/configuration/) and the
[local log](/reference/log/)) and asks the extension's host who is connected. It starts no browser,
opens no page and needs no running ssoxy. It changes the allow list and the keys of the config file,
the way [`ssoxy allow`](/reference/cli/) and editing the file do, and the extension's registration
through `ssoxy setup` and `ssoxy uninstall`, and writes a `tui` line to the log for each change. A cookie is never in these files, so it is never on the screen; a
site's `env` values and the arguments of its `command` are not shown either, since a token may be
in them. For a config file it can't read, it says why, with the line and column for a mistake in the text, and never quotes the refused value.

## Keys

<!-- keys: Every tab -->
| Key | What it does |
|-----|--------------|
| `1`-`8`, `Tab`, `Shift-Tab` | Switch tab. |
| `↑` `↓`, `j` `k`, `PgUp` `PgDn`, `g` `G` | Move the cursor. |
| `/` | Filter the list of the tab by words, which all must be in the line (the footer says how many lines match); `Enter` keeps the filter, `Esc` drops it, and `Esc` again outside the prompt does too. |
| `r` | Read the files again. |
| `?` | Help for the tab that is open: `↑` `↓`, `j` `k`, `PgUp` `PgDn`, `Space` scroll it, any other key closes it. |
| `M` | Give the mouse to the terminal to select text, and take it back. Shift with a drag selects in most terminals without that. |
| `y`, `Y` | Answer yes to a question in the footer (`Enter` too); any other key answers no. |
| `q`, `Ctrl-C` | Quit. |
<!-- /keys -->

## The mouse

The mouse does what the keys do, on what you see. A click on a tab opens it. A click on a row moves
the cursor there, and a click on the row the cursor is on is `Enter`. A click on a key in the footer
presses it. The wheel moves three rows, or scrolls the help or a list of values. A click never
answers a question with yes and never leaves a prompt: `y` and `Enter` do.

<!-- keys: The mouse -->
| Key | What it does |
|-----|--------------|
| click a tab | Open it. |
| click a row | Move the cursor to it; a click on the row the cursor is on is `Enter`. |
| click a key in the footer | Press it. |
| wheel | Move the cursor three rows, or scroll the help or a list of values. |
| click in a list of values | Choose the line; click the chosen line again to write it. A click outside the list, or in the help or a question, closes it. |
<!-- /keys -->

While the dashboard is open it takes the mouse from the terminal, so a drag does not select text.
`M` gives the mouse back and takes it again; in most terminals Shift with a drag selects without it.

The dashboard puts the terminal back when it quits, panics, or gets `SIGINT`, `SIGTERM` or `SIGHUP`
(on Windows, Ctrl-Break or the closing of the console). A kill that cannot be caught (`kill -9`, the
task manager) leaves the terminal reporting mouse movements, which shows as text such as `^[[<35;80;20M`
on the next prompt. In a shell, `reset` fixes it, or `printf '\e[?1003l\e[?1006l\e[?1000l\e[?2004l'`
turns the reporting off and leaves the rest as it is. On Windows, close the tab or run `cls`.

## Small terminals and plain ones

The dashboard draws from 30 columns by 8 lines. A table that does not fit leaves out its least
important columns first (in the Log, `TOOK`, then `KIND`, then `TIME`, then the host), and the footer keeps `?`
and as many keys as fit. Under 20 lines the Services tab drops its extension, overlay and method boxes. At
40 by 12 every tab still shows its cursor row, what matters of it, and how to get help.

Colors follow what the terminal says it has: 24 bits (always on Windows, or `COLORTERM=truecolor`),
the 256-color cube when `TERM` names 256 colors, and the 16 colors of your own palette otherwise.
`NO_COLOR` turns every color off. Where color cannot say which row the cursor is on, the open tab
is in brackets and a `>` stands in the border of the cursor row. With `TERM=linux` or `dumb`, a
locale that is not UTF-8, or `SSOXY_TUI_ASCII` set, only ASCII is drawn: `+`, `-` and `|` for the
borders and `_.:-=+*#` for the bars of the chart.

A key with `Ctrl` or `Alt` does nothing, except `Ctrl-C`, so a terminal's own shortcuts never change a
setting. In a prompt and in a paste, `Ctrl` with `Alt` is `AltGr`, which types `\ @ { |` and more on
German and other keyboard layouts, so those characters go in. A paste goes into the prompt that is
open (its first line only) and is ignored anywhere else.

## Services

What is in use now and lately. The frames in this page are drawn by the dashboard's own tests, from
a sample config file and log.

```text
◆ ssoxy 0.0.0-development  ~/.config/ssoxy/config.jsonc                                2026-12-10 12:00:00 UTC
[1 Services]  2 Sites   3 Log   4 Health   5 Settings   6 Extension   7 Catalog   8 Actions
╭ In use now ────────────────────────────────────────────────────────────────────────────────────────────────╮
│● mcp         mcp.example.com             for 30m    pid 4242                                               │
╰────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭ Extension and overlay ─────────────────────────╮╭ How each session is read ────────────────────────────────╮
│Connected in no browser.                        ││default: extension in the browser that answers            │
│Health explains what is missing.                ││auto       extension  ssoxy web, wiki                     │
│· overlay idle: the next card starts it         ││brave      cookies    grafana                             │
│                                                ││                                                          │
│                                                ││                                                          │
╰────────────────────────────────────────────────╯╰──────────────────────────────────────────────────────────╯
╭ Used in the last hour ─────────────────────────────────────────────────────────────────────────────────────╮
│  60m ▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▁▅▁▁▁▁▁▁▁▁▁▅▁▁▁▁▅▁▁▅█▁ most 2/min                               │
│SITE                            USES PROBLEMS LAST     WHAT               RESULT                            │
>www.meliuz.com.br                  1        0 1m ago   meliuz activate_ca… done                             │
│www.example.com                    2        1 1m ago   web fetch          failed                            │
│nope.example                       1        1 5m ago   run                needs_user                        │
│grafana.example.com                1        0 10m ago  run                done                              │
│old.example.com                    1        1 20m ago  run                exited                            │
│                                                                                                            │
│                                                                                                            │
╰─────────────────────────────────────────────────────────────────────────────────────────────────────── 1/5 ╯
 w window 5m/1h/24h  Enter see it in the Log  / filter  Tab next  ? help  q quit
```

- **In use now** lists the commands that keep running (`run`, `mcp`, `web mcp`), with their host and
  process id. They write a `running` line to the log once they have run for a second; a command that
  was killed wrote no ending, and one whose process is gone (or was started at another time than the
  line says, as when the system reuses its process id) is not listed.
- **Waiting now** shows what waits for you right now: a command that needs you to allow a site in
  the extension, or to sign in. Each wait is a `waiting` line in the [log](/reference/log/) with the
  site's host and a `waiting` field of `allow` or `sign_in` (any other word is ignored), and the
  strip names the site, what it waits for and for how long the wait has lasted, not the command
  (a `web mcp` that serves for hours can have waited a minute). It goes away when the same process
  writes another line (the wait is over and the command goes on), when the command ends or when its
  process is gone. It is there with or without the overlay card. The log must be on: with
  `log.enabled` false nothing says what waits.
- **Extension and overlay** lists the browsers where the ssoxy extension is connected, with its
  version, and says whether the overlay is running. The overlay is the process that draws the cards
  of what ssoxy waits for ([ADR 0057](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0057-overlay.md)):
  ssoxy starts it when a card is due and it leaves after ten seconds with nothing to show, so
  *idle* is the usual answer. *off* says why no card would be shown: `notify` is `never` (in the
  file or in `SSOXY_NOTIFY`; a site's own `notify` can differ), `SSOXY_NO_OPEN` is set, `CI` is set
  with `notify` on `auto`, or there is no display. The dashboard finds out without connecting to
  the overlay, so that it does not keep it from leaving. On a narrow screen the browsers wrap and
  the ones that do not fit are counted ("… and 1 more"); the overlay's line stays.
- **How each session is read** groups the sites of the config file, and `ssoxy web`, by browser and
  method.
- **Used in the last…** counts, per site, the commands, tool calls and actions in the last 5
  minutes, hour or 24 hours, with how many ended in something that wants a look and how the last one
  ended. The MCP clients that made calls are listed beside it on a wide terminal.

<!-- keys: Services -->
| Key | What it does |
|-----|--------------|
| `w` | Window: 5 minutes, hour, 24 hours. |
| `Enter` | Open the site's lines in the Log tab. |
<!-- /keys -->

## Sites

Every site of the config file, the `allow` list, and the hosts turned away in the last 24 hours.

```text
◆ ssoxy 0.0.0-development  ~/.config/ssoxy/config.jsonc                      2026-12-10 12:00:00 UTC
 1 Services   2 Sites   3 Log   4 Health   5 Settings   6 Extension   7 Catalog   8 Actions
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
│                                                                                                  │
╰──────────────────────────────────────────────────────────────────────────────────────────────────╯
 a allow  x remove  m method  b browser  / filter  r reload  Tab next  ? help  q quit
```

A site with `✓` has a host that `allow` lets use your session; `✗` says every command for it fails
with `site_not_allowed`.

<!-- keys: Sites -->
| Key | What it does |
|-----|--------------|
| `a` | Allow a host. A prompt takes a host, a `*.domain`, a URL or a site's name, as `ssoxy allow add` does; `Enter` allows it. On a host turned away, the prompt has it typed in. `*` is never added: write it in the file yourself. |
| `x` | Take the host under the cursor out of `allow`, after a `y` (`Enter` also confirms; any other key cancels). |
| `m` | List the values of the site's `method` (`cookies`, `extension`, `capture`, and not set, where the site follows the defaults): `↑` `↓` choose, `Enter` writes the one under the cursor, `Esc` cancels. A value the config refuses says why and writes nothing. |
| `b` | List the values of the site's `browser` the same way. |
<!-- /keys -->

The config file keeps its comments and layout. A value it would refuse, such as a `profile` on a site
that no longer reads cookies, is refused with the reason and the file is not touched.

## Log

Every line of `log.jsonl`, newest first, as [the local log](/reference/log/) describes them. The
detail pane shows the line with anything that looks like a secret taken out again, since the log is
a file anyone can write to.

New lines show up as they are written, about once a second. While you follow, the cursor stays on
the newest line. `f` (or `Space`) pauses where you are: the lines that arrive collect above the
cursor, which stays on its line, and the title counts them (`paused, 3 new`). The same key follows
again, as does moving back to the newest line.

The dashboard reads the log once, up to 4 MiB of each of `log.jsonl` and `log.jsonl.1` (the size at
which ssoxy sets the log aside, so a log ssoxy wrote is read whole), and after that only what was
appended; a log that was rotated or replaced is read again. A file bigger than that was joined or
moved by hand: its oldest part is left out, and the title says how much.

<!-- keys: Log -->
| Key | What it does |
|-----|--------------|
| `Enter` | Show or hide the line. |
| `e` | Only lines that ended in something that wants a look: `failed`, `needs_user`, `unknown`, `declined`, `exited`. |
| `t` | Only one kind of line (`run`, `mcp`, `web`, `tool`, `action`, `allow`, `tui`, …); press again for the next. |
| `/` | Words that must all be in the line's kind, name, host, client, result or error. |
| `f`, `Space` | Follow the newest line, or pause where the cursor is: the lines that arrive collect above it and the title counts them. Moving the cursor off the newest line pauses; going back to it, or pressing `f` again, follows. |
<!-- /keys -->

## Health

Whether ssoxy is set up. The first part reads files: the config file parses, `allow` is not empty,
no site would fail, the log's size, and which Chromium browsers have a profile folder for the
`cookies` method. The second part is `ssoxy setup --json` run in a hidden child, which asks each
browser's host whether the extension is connected and may read your sites; it runs when you first
open the tab and again on `r`. It only checks: to register a browser, run
`ssoxy setup --browser <name>`.

<!-- keys: Health -->
| Key | What it does |
|-----|--------------|
| `r` | Read the files again and run the check of `ssoxy setup` again. |
| `↑` `↓` | Scroll the report. |
<!-- /keys -->

## Settings

Every key of the [config file](/reference/configuration/), at the top and for each site, read from
the file's own JSON Schema, so a key added in a later version shows here without a change to the
dashboard. For each key the tab says what the file holds, what is in effect and where it comes
from: the file, the site, the top-level key it follows, an environment variable such as
`SSOXY_ASK` (which beats the file) or the default. `s` goes from the top of the file to each site
in turn.

```text
◆ ssoxy 0.0.0-development  ~/.config/ssoxy/config.jsonc                                2026-12-10 12:00:00 UTC
 1 Services   2 Sites   3 Log   4 Health  [5 Settings]  6 Extension   7 Catalog   8 Actions
╭ Settings: the top of the file (`s` for a site) ──────────────────╮╭ Detail ────────────────────────────────╮
>allow                2 entries              file                  ││allow                                   │
│ask                  auto                   default               ││The hosts whose pages may use your      │
│browser              not set                default               ││session: the one answer to "may this    │
│hook.fetch           true                   default               ││site use my session", read by `run`,    │
│hook.search          false                  default               ││`mcp`, `request`, `cookies` and `web`   │
│lang                 not set                default               ││for every method. A host is written as a│
│log.enabled          true                   default               ││URL writes it, `www.example.com` or     │
│log.keep-days        not set                default               ││`*.example.com` for a domain and its    │
│method               extension              file                  ││subdomains; `*` allows every host, and  │
│notify               auto                   default               ││no command adds it: write it yourself.  │
│points-value         not set                default               ││`ssoxy allow add` and **Always allow**  │
│quiet                false                  default               ││in `ssoxy web` write the list. A catalog│
│web.browser          not set                default               ││entry's `session` hosts never give it   │
│web.extensions       not set                default               ││your session. A host that isn't allowed │
│web.method           extension              top-level `method`    ││fails with `site_not_allowed`, except in│
│web.quiet            true                   default               ││`ssoxy web`, where its page loads in a  │
│web.render           not set                default               ││private browser context with no cookies,│
│web.settings         (never shown)          file                  ││or, with the `extension` method, in your│
│                                                                  ││running browser if you allowed its site │
╰──────────────────────────────────────────────────────────── 1/18 ╯╰────────────────────────────────────────╯
 Enter change  d unset  s scope  / filter  Tab next  ? help  q quit
```

A value is written when you press `Enter` on it in the list of values or in the prompt, and not
before: a command that starts while you choose never sees a value you walked past. The write keeps
the file's comments and layout, and is checked first on a copy with the code the commands run when
they read the file (`ssoxy run`, `mcp`, `request`, `cookies` for each site, and `ssoxy web`): what
they would refuse, such as a `profile` on a site that no longer reads cookies, Firefox with the
extension or Vivaldi with it, or a port out of range, is refused with the reason and the file is
not touched. A key set to `false` in the file shows as `false`, not as unset. Each change
is a `tui set <key>` or `tui site set <key>` line in the log, with the key and never the value. A
list or a map is read only here, and `Enter` on it says where to change it: `allow` is edited in
the Sites tab, and `web.extensions`, a site's `login-cookie` and `points-value` in the config file.
`web.extensions` shows only how many folders it lists, never which, since each folder runs in
ssoxy's own browser; a site's `env` and `command` are never shown; and a key this version skips
reading the file is listed at the bottom with where it is. Every key of the config file's schema
is a row, the quiet fetch (`web.quiet`) and the overlay's `notify` included: a test fails on a key
that has neither a row nor a place in that list. A row that does nothing says so, as a site's
`profile` does under a method that doesn't take it.

<!-- keys: Settings -->
| Key | What it does |
|-----|--------------|
| `Enter`, `→`, `Space` | Change the key under the cursor: a list of its values (a choice, or true, false and not set; `↑` `↓` choose, `Enter` writes the one under the cursor, `Esc` cancels), or a prompt for text and numbers, which says why a value is refused. Nothing typed changes nothing. |
| `d`, `Delete`, `Backspace` | Take the key out of the file, so the default or the top-level value applies again. |
| `s`, `S` | Switch between the top of the file and each site. |
<!-- /keys -->

## Extension

For each browser the ssoxy extension runs in: whether it is installed here, whether ssoxy's native
messaging host is registered for it (for you, or for every user), where its manifest is and which
other browser reads the same file, whether the extension is connected and which version, and how it
has the extension, from a store or unpacked. Brave and Brave Origin read Chrome's folder for the host on macOS,
and the tab says so.

On Windows a browser also reads some registry keys that another browser's `setup` wrote (see
[which](/getting-started/extension/)). Such a row says by whose, for example
`registered by Brave's setup`: `i` gives the browser its own, and `u` points you to the row that
has it.

```text
◆ ssoxy 0.0.0-development  ~/.config/ssoxy/config.jsonc                                2026-12-10 12:00:00 UTC
 1 Services   2 Sites   3 Log   4 Health   5 Settings   6 Extension   7 Catalog   8 Actions
╭ Extension ─────────────────────────────────────────────────────────────────────────────────────────────────╮
│chrome    installed     host registered (your user)       extension not connected                           │
│edge      not installed host not registered               extension not connected                           │
│brave     installed     host not registered               extension not connected                           │
│chromium  installed     host not registered               extension not connected                           │
╰────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
╭ Detail ────────────────────────────────────────────────────────────────────────────────────────────────────╮
│Chrome                                                                                                      │
│host registered; the extension is not connected (browser closed, or no extension)                           │
│Extension copy: none seen (add it from the store, or `ssoxy setup --unpacked`)                              │
│                                                                                                            │
│Host registered for your user                                                                               │
│/home/me/.config/google-chrome/NativeMessagingHosts/ssoxy.json                                              │
│starts /home/me/ssoxy                                                                                       │
│also read by Brave                                                                                          │
│                                                                                                            │
│What ssoxy may use a session for                                                                            │
│2 hosts in `allow` (the Sites tab edits it)                                                                 │
│turned away 1x: nope.example                                                                                │
│Which sites the extension itself allows is kept in the extension.                                           │
│                                                                                                            │
│                                                                                                            │
╰────────────────────────────────────────────────────────────────────────────────────────────────────────────╯
 i set up  u uninstall  / filter  r reload  Tab next  ? help  q quit
```

`i` and `u` register and remove the host after a `y`. The question says what the command writes (a
manifest outside ssoxy's folders, and a registry key on Windows) and which other browsers read the
same file (for `u`, also those that would lose the host), then the Health report runs again. They
run `ssoxy setup --browser` and `ssoxy uninstall --browser` in a hidden child: the same code as the
commands, with a 30 second limit.
What the command has to say (what an organization policy blocks, what is still missing, the next
steps and any warning) opens in a box that stays until a key closes it (`↑` `↓` scroll it).
Which sites the extension itself allows is kept inside the extension and nothing hands it to ssoxy,
so the tab shows what ssoxy can see: the `allow` list and the hosts turned away lately.

<!-- keys: Extension -->
| Key | What it does |
|-----|--------------|
| `i` | Register ssoxy's native messaging host for the browser under the cursor, after a `y`: it runs `ssoxy setup --browser`, which writes a manifest outside ssoxy's folders (the question names the browsers that read the same file), and the Health report runs again. |
| `u` | Remove that registration, after a `y`: it runs `ssoxy uninstall --browser`, and the Health report runs again. |
<!-- /keys -->

## Catalog

The sites `ssoxy web` knows how to read, built in and the ones in your catalog folder (the
`catalog` folder next to the config file, where `ssoxy web catalog add` puts them): what each is,
the host it loads, whether that host is in `allow`, and what the log last says about it. The detail
pane holds the file an entry came from, whether it replaces a built-in one, its session hosts and
whether it needs you signed in.

```text
◆ ssoxy 0.0.0-development  ~/.config/ssoxy/config.jsonc                                2026-12-10 12:00:00 UTC
 1 Services   2 Sites   3 Log   4 Health   5 Settings   6 Extension  [7 Catalog]  8 Actions
╭ Catalog: 20 entries ─────────────────────────────────────────────╮╭ Detail ────────────────────────────────╮
>google          www.google.com not allowed  never used            ││Google (google)                         │
│bing            www.bing.com   not allowed  never used            ││A search engine                         │
│duckduckgo      html.duckduckg… not allowed  never used           ││Built in                                │
│mercadolivre    lista.mercadol… not allowed  never used           ││www.google.com: not in `allow`, so its  │
│amazon          www.amazon.com… not allowed  never used           ││pages load without your session (`a`    │
│aliexpress      www.aliexpress… not allowed  never used           ││allows it)                              │
│kabum           www.kabum.com.… not allowed  never used           ││                                        │
│magalu          www.magazinelu… not allowed  never used           ││Not used yet, as far as the log says.   │
│casasbahia      www.casasbahia… not allowed  never used           ││                                        │
│shopee          shopee.com.br  not allowed  never used            ││                                        │
│olx             www.olx.com.br not allowed  never used            ││                                        │
│facebook_market… www.facebook.c… not allowed  never used          ││                                        │
│google_shopping www.google.com not allowed  never used            ││                                        │
│comparemania    www.compareman… not allowed  never used           ││                                        │
│comparemania_pr… www.compareman… not allowed  never used          ││                                        │
│booking         www.booking.co… not allowed  never used           ││                                        │
│google_flights  www.google.com not allowed  never used            ││                                        │
│google_hotels   www.google.com not allowed  never used            ││                                        │
│meliuz          www.meliuz.com… not allowed  done 1m              ││                                        │
│google-home     googlehomefoye… not allowed  never used           ││                                        │
│                                                                  ││                                        │
│                                                                  ││                                        │
│                                                                  ││                                        │
╰──────────────────────────────────────────────────────────── 1/20 ╯╰────────────────────────────────────────╯
 a allow host  / filter  r reload  Tab next  ? help  q quit
```

It changes one thing: `a` allows the host of the entry after a `y`, as `ssoxy allow add` does, since
a catalog file may be one you did not write. A catalog file
is never edited here.

<!-- keys: Catalog -->
| Key | What it does |
|-----|--------------|
| `a` | Allow the host of the entry under the cursor, after a `y` (a catalog file may be one you did not write), as `ssoxy allow add` does. |
<!-- /keys -->

## Actions

What ssoxy can do for you on a site, from the catalog: each action's title, what it changes on your
account, its params, the origins it may act on, its daily limit, and its last runs in the log.

```text
◆ ssoxy 0.0.0-development  ~/.config/ssoxy/config.jsonc                                2026-12-10 12:00:00 UTC
 1 Services   2 Sites   3 Log   4 Health   5 Settings   6 Extension   7 Catalog  [8 Actions]
╭ Actions: 2 ──────────────────────────────────────────────────────╮╭ Detail ────────────────────────────────╮
>mercadolivre activate_coupons         never run                   ││Activate the coupons on Mercado Livre   │
│meliuz       activate_cashback        done 1m ago                 ││On Mercado Livre (mercadolivre)         │
│                                                                  ││                                        │
│                                                                  ││What it changes                         │
│                                                                  ││Activates each coupon on your Mercado   │
│                                                                  ││Livre account. Mercado Livre then       │
│                                                                  ││applies an active coupon by itself at   │
│                                                                  ││checkout, to the products it covers,    │
│                                                                  ││until it expires.                       │
│                                                                  ││                                        │
│                                                                  ││Acts only on                            │
│                                                                  ││https://www.mercadolivre.com.br/        │
│                                                                  ││                                        │
│                                                                  ││To run it, in a shell (ssoxy asks you   │
│                                                                  ││there)                                  │
│                                                                  ││ssoxy web actions run mercadolivre      │
│                                                                  ││activate_coupons                        │
│                                                                  ││To see what it would act on (loads the  │
│                                                                  ││page):                                  │
│                                                                  ││ssoxy web actions list mercadolivre     │
│                                                                  ││activate_coupons                        │
│                                                                  ││                                        │
│                                                                  ││Never run, as far as the log says.      │
╰───────────────────────────────────────────────────────────── 1/2 ╯╰────────────────────────────────────────╯
 / filter  r reload  Tab next  ? help  q quit
```

Nothing runs from here. An action clicks on a real site and asks you to confirm in a dialog or in
the terminal ([ADR 0019](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0019-agent-actions.md)),
so the detail pane shows the command to copy and run in a shell, with a placeholder for each param.

## What it does not do

It does not write a catalog entry, run an action or open a page.
