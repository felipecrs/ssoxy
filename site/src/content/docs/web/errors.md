---
title: When a site says no
description: "Captchas, sign-in walls and rate limits: the error object every tool returns, and how the agent waits for you."
sidebar:
  order: 3
---

ssoxy never solves or works around a captcha, and never answers a sign-in or consent page for
you. When a site shows one, or asks it to slow down, the tool's answer is an error (`isError`)
that says which, and what to do: ask you, wait, or choose another source.

Every failure is the same object, in `structuredContent` (each tool's output schema describes
it) and as the same JSON in the text: a failed call answers `{"error": {...}}`, and each store
of `search_products` and each action of `list_actions` has its own `error`. `ssoxy web ... --json`
prints it inside the [envelope](/reference/for-agents/) every command shares:
`{"ok": false, "error": {...}, "warnings": []}`.

| Field | What it holds |
|-------|---------------|
| `code` | What kind, to branch on: one of the codes below. |
| `reason` | With `needs_user`, what the user has to do: one of the reasons below. |
| `host` | The host that failed. |
| `hop` | With `site_not_allowed`, `true` when `host` sent the browser on to a site you haven't allowed and the browser doesn't name it: allow that site, not `host`. `message` and `user` name it when [the quiet fetch could tell](/web/browsers/#sites-you-havent-allowed-in-the-extension). Left out otherwise. |
| `message` | What happened. |
| `status` | The HTTP status, with `http_status`. |
| `retry_after_s` | How long to leave the site alone: 300 after a captcha, 60 after a rate limit or a site-side 5xx, 10 after a page that didn't finish or came back empty, or a read your browser didn't answer in time (none when nobody seems to be at the computer). |
| `agent` | What the agent can do now: usually to ask you, then call again, or another source to choose; for `wrong_tool` the exact call to make. |
| `user` | What to ask you, when only you can change the answer. |
| `via` | How the page was loaded, on a failure of a load: the same object a result carries (see [How a page was loaded](#how-a-page-was-loaded)). A store's or site's failure inside a result has none: the result's `via` covers it. |

A site a call left out is `{"site": "magalu", "error": {...}}` in the result's `skipped`: it
needs your own browser and ssoxy can't reach it, say. Anything else to know about a run, said
once, is a string in `warnings`.

## Error codes

The list is stable: a code keeps its meaning, and a new kind of failure gets a new code. Branch on
`code`, never on the text of `message`.

| Code | When | What to do |
|------|------|------------|
| `needs_user` | Only you can go on: a site showed a captcha, a sign-in page, a consent page or a subscription wall, and `reason` says which. ssoxy never answers one, and looks for no other way around it. | Ask the user, naming the site (`host`) and what to do (`user`), then call again. Leave the site alone for `retry_after_s`. |
| `rate_limited` | The site asked ssoxy to slow down (HTTP 429, or its own page), or, in `skipped`, an engine is left alone [after a bot check](#when-a-check-shows-up), for what's left of 30 minutes. | Wait `retry_after_s`. |
| `http_status` | The site refused or failed to serve the page; `status` is the HTTP status. | Use another source, or retry after `retry_after_s` for a 5xx. |
| `unfinished` | The page didn't finish loading what ssoxy waits for, or a chain of redirects through other sites ran for five minutes. | Try again in a moment. |
| `timed_out` | A page didn't load in time: your browser's background tab was frozen or stayed busy, no answer came back before ssoxy stopped waiting, or an MCP tool call that is no task (`run_action` and [API tools](/web/api-tools/) aside) was 100 seconds old, so ssoxy stopped waiting before your MCP host gave the call up. ssoxy doesn't read it again by itself. When your browser itself didn't answer (no answer, or a stalled tab) and its computer shows why it might not have, the `message` says so: `What ssoxy sees:` a locked session, the display off, no keyboard or mouse input for 5 minutes or more, processors 90% busy or more, or other page loads under way. | Call again after `retry_after_s` for the stores or sources that failed only (`sources`), so fewer tabs load at once. When that `message` says the session is locked or the display off (Windows), there is no `retry_after_s`: ask the user and wait for them. |
| `empty_page` | A web page loaded and showed no text. It may not have finished loading, or be a bot check ssoxy doesn't know. | Try again after `retry_after_s`, or ask the user to open it in their browser. |
| `site_not_allowed` | The user hasn't allowed the site: in the ssoxy extension, so the browser won't let ssoxy read it, and the page needed more than a [read with no session](/web/browsers/#sites-you-havent-allowed-in-the-extension), which ssoxy tries first, could give (`message` names the host and says why, and `user` the click), or in `allow` in ssoxy's config file, which `run`, `mcp`, `request` and `cookies` check for every method, and which `ssoxy web`'s own browser checks for an address of this machine or your network (`message` says which, `host` the host, and `user` the command to fix it). A command exits `1` for it, as for `needs_user`: it is the user's to fix. `ssoxy web` waits for the extension's permission when somebody can be told (see below), so there this is what is left when they said no, or didn't allow it in time (five minutes; 45 seconds for a tool call of `ssoxy mcp` that is no task); `run` and `request` wait the same way, and stop at once only when nobody can be told. | Ask the user to click the extension's icon on that site and "Allow", or to run `ssoxy allow add <host>`, then call again. When ssoxy's own browser met a sign-in page or a 401, [ssoxy's card](/reference/dialogs-and-notifications/#notifications) can add the host too; an address of this machine or your network, `run`, `request`, `mcp` and `cookies` have no such button. |
| `not_permitted` | [`limits`](/reference/configuration/#limits) in ssoxy's config file narrows what your session does on this host: the method or the path isn't one it takes, or it is an [action](/web/actions/), which ssoxy runs on no narrowed host (`message` says which, `host` the host). A command exits `1` for it. | Tell the user. Don't look for another way. |
| `extension_not_connected` | ssoxy can't reach the extension in the user's browser (while the browser isn't running, a `fetch` or search of a public page [loads anyway](/web/browsers/#with-your-browser-closed)), or an action's step got no answer from it (then `message` says so). `user` says why and lists what ssoxy sees: the browsers it is connected in with their extension versions, and where its native messaging host is registered, so the user can tell the browser being closed from an old extension or the wrong browser. | Ask the user to start the browser, or to name the right one with `--browser` or, for an MCP server, the `browser` key in ssoxy's config file. |
| `extension_required` | The site loads only in the user's own browser (its catalog entry says `"browser": "user"`), whether its host is in `allow` or not, the command (`web probe`) reads only there, or what was asked for needs your session on a page that shows no sign-in wall (`web cashback --history`), and the config has ssoxy's own browser load pages (`method` is `cookies` or `capture`, or `render` is set). | Use another source, or ask the user to use the `extension` method with no `render`: `--method extension` or `web.method` (or `method`) set to `extension`, and neither `--render` nor `web.render`. |
| `wrong_tool` | Another tool reads this site; `agent` names the call. | Make that call. |
| `invalid_input` | An argument is wrong, or the URL isn't http or https; `message` says which. | Fix it and call again. |
| `not_found` | There is nothing at that address, or the site lists nothing for it. | Check the address or the name. |
| `unsupported` | ssoxy can't read this page or this kind of site: a PDF it [can't give the text of](/web/browsers/#pdfs), an image or other file with no text, an address a browser tab shows no page of (a download or an empty answer), a redirect through more than five other sites, or redirects in a loop. It can't run an action in your own browser through the extension yet either, and the extension in your browser may be too old for a step (`web probe`): `user` says to update it. `web screenshot` fails with it when no Chromium-based browser is installed to take the picture, and for an SVG of an element that isn't an `<svg>` or of one over its limit. `download` fails with it for a file over 1 GiB and for a site only your browser may open. | Save a file with [`download`](/web/download/), or use another source. |
| `declined` | You said no to a confirmation, or nothing could ask you, so nothing was done. | Don't call again unasked: ask the user first. |
| `other` | Any other failure; `message` has its text. The quiet fetch (`cookies` and `capture`) is one: when it can't reach a site (a timeout, a TLS inspection whose root the system doesn't trust or a proxy that only a browser gets through), `message` says why and names `"web": {"quiet": false}`. ssoxy doesn't start its own browser instead, since a connection the site reset on purpose looks the same. | Read `message`. |

## What `needs_user` needs

| Reason | What the user does |
|--------|--------------------|
| `captcha` | Answers the site's captcha or bot check, in the tab ssoxy keeps for it in their own browser, or else by opening the site there. When ssoxy's own browser met it (`cookies`, `capture`, or `extension` with `render`), no tab of theirs has it: they switch to the extension method, or drop `render`, or the agent uses another source. |
| `sign_in` | Signs in to the site, in their own browser. |
| `consent` | Answers the site's cookie consent page. |
| `subscription` | Has the site's paid plan, or signs in there with the account that has it, in their own browser. |

## How a page was loaded

Every answer has a `via` field, so an agent can say which browser read the pages:

```json
"via": { "method": "extension", "started_by": "user", "browser": "chrome" }
```

`method` is the config's `method`, where the session comes from. `extension` loads every page of a
site you allowed in your running browser, through the ssoxy extension, and a page of one you haven't
with no session: by ssoxy's quiet fetch (`tiers` says `quiet`), or by a headless browser of ssoxy's
own when the page needs its scripts (`browser`). `started_by` says whose browser loads the pages, which `method` doesn't when
`render` is set: `user` is your own running browser, and `ssoxy` is one ssoxy started, without a
window, behind the quiet fetch, which then carries the session it copied in. That is `cookies` and
`capture`, `extension` with `render`, whose `method` stays `extension`, and `screenshot` under plain
`extension`, which takes its picture in a browser of its own. `browser` is the id of
the browser that loaded the pages, as `--browser` and `--render` take it (`chrome`, `edge`, `brave`, `brave-origin`),
when ssoxy knows it: with `--render` that is the one it names, not the browser the session was read
from.

Right after you upgrade ssoxy, the extension's host that is still running from before reports its
version as unknown, and ssoxy lists it that way in `extension_not_connected`, until the browser
reconnects the extension (restart the browser, or reload the extension).

A page that shows no text at all is the `empty_page` error, so a blank page isn't mistaken for an
empty one; this is `fetch`, where the page is the answer. When a page is a bot check ssoxy
recognizes, such as Anubis's, ssoxy first looks at its tab every two seconds for eight seconds,
without touching the page: a proof of work or a script that sets a cookie and reloads is past by
then, as in any browser. If it isn't, the page goes to you as a captcha does, below. ssoxy never
answers a check or looks for another way around one.

A page that found nothing is an error as well when it may not have finished loading:
it shows none of what its site's `ready` selector names and no text of its own (a blank page, a
footer alone), or it lacks the data its site's `each` `script` reads. A page with text of its
own and no results, such as "no results for …", is an empty result, and so is a loading screen
that shows any text of its own. A product search reports
each store's outcome on its own, so one store's refusal doesn't hide the others' products, and an
error several stores share is said in full once. When no store answers, not even with nothing
found, the answer is still that list of stores, each with its error, flagged with `isError` (and
the command exits 1).

## When a check shows up

One rule, for every tool and every command: when a site shows a check (a captcha, a sign-in,
consent or subscription page) in your own browser, ssoxy keeps its tab, brings it to the front, says
which site it is and what to do, waits, and goes on from the same step once you have answered. It
never looks for another way by itself: no other engine, store or address, and no other browser.
The agent chooses another source only after you have had your say. One exception: an
[action](/web/actions/) that has already clicked waits only for a host that can ask you, so that
nothing clicks twice unasked.

It waits when somebody can be asked: your MCP host can ask you questions during the call (form
elicitation, on a protocol older than 2026-07-28), or what ssoxy says reaches you: you run the
command in a terminal, or ssoxy's dialogs (`--ask`) or the overlay card (`--notify`) is on. It
tells you once per site, with a line on stderr and a notice card, and tells the host every ten
seconds that it is still waiting when the host asked for progress. In this order:

1. ssoxy keeps the tab open and brings it to the front. Through the extension, a tab is kept
   only when its page is at a captcha or sign-in path. It stays open while you go through pages
   the extension can't see, such as another site's sign-in, and the extension closes it six
   minutes after ssoxy last asked about it.
2. A notice asks you to answer the page in that tab, and so does your MCP host when it can ask
   during the call. Decline there, and the tool call ends with `needs_user`.
3. ssoxy checks the same tab every two seconds, without reloading it.
4. Once the page is past the check, ssoxy reads it there, going back to the page it asked for if
   your answer led elsewhere, and the tool answers as usual.

All of it, the question included, takes at most five minutes. A tool call of `ssoxy mcp`
that is no task (see below), `run_action` aside, waits until 45 seconds after it started, then answers `needs_user`
and leaves the tab open, so that the answer reaches your agent before its host gives the call up
([ADR 0091](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0091-a-call-answers-before-its-host-gives-up.md)). Answer the check and have the agent call again: the next call takes the
same tab up.

When nobody can be asked (no host that asks during the call, no terminal, `--ask never` and
`--notify never`), or after the five minutes, or when you say no, the call stops with `needs_user`,
naming the site and the `reason`, and the tab closes. The error's `agent` tells the agent to ask
you, then call again, and which other sources it may choose, and `retry_after_s` to leave that site
alone for a while. Cancelling the tool call closes the tab.

A host that takes MCP tasks (the `io.modelcontextprotocol/tasks` extension of the 2026-07-28
protocol, such as Claude Code) doesn't hold the tool call open meanwhile. When a call starts to wait for you, or for something
slow such as another call's load of the same page, it answers a task at once and goes on in it:
the task's status says what it waits for and the host polls for the result. Cancelling the task
closes the tab too. A call that doesn't wait answers at once, and so does every call from a host
without tasks, MCPProxy included.

A 2026-07-28 host, with tasks or without, is asked nothing while a call waits for you. A task could
carry a question, but in most Claude Code sessions one that can't be shown [cancels the whole
call](https://code.claude.com/docs/en/mcp#answer-a-question-from-an-mcp-task)
([ADR 0108](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0108-a-task-asks-nothing.md)),
and without tasks the only way to ask is to end the call with the question. So only
`request_access` and `run_action` ask such a host, before they do anything. While any other call
waits, ssoxy tells you with the tab, the notice and its cards, goes on once you have answered, and
otherwise ends in `needs_user` or `site_not_allowed`.

ssoxy loads at most one page per site every 1.5 seconds, four tabs at a time: a person's pace,
for one person's use. Respect each site's terms; this is not a crawler. A site with a
[`pace`](/web/sites/) is slower: all your ssoxy processes together load its pages one at a time,
that many seconds apart, as with Google's search pages (10).

When a bot check reaches you, [the log](/reference/log/) has a `check` line, and once you pass it
the answer says so in its `warnings`. For the next 30 minutes, a search that names no engine leaves out an engine on
that host and uses the next one, and says why in `skipped` (`rate_limited`), in every ssoxy process
of yours, a search already waiting for its turn included. Naming the engine still searches it, with a warning. When every engine would be left out,
none is, and neither is one holding a tab ssoxy left open for you, so that calling again takes it
up. A check that passes by itself doesn't count
([ADR 0109](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0109-pace-a-site-and-rest-it-after-a-check.md)).

On a site with a [`pace`](/web/sites/), while a call waits for you to answer a bot check, other
loads of that site wait behind it without opening a tab, however many agents are searching, and go
on once you have answered. If you don't, they end as `needs_user` too. A call that stopped waiting
no longer holds them back, so a later one can open a tab of its own
([ADR 0111](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0111-one-bot-check-at-a-time.md)).

### A site the extension isn't allowed on

The same rule holds for the extension's own permission, which only you can give (from a click on
its popup in your browser). When somebody can be told (your MCP host can ask you during the call; or you are
at a terminal or ssoxy may show the card, and you haven't passed `--ask never`) and a page needs the
permission, ssoxy tells you which site, keeps the call open, and looks again every two seconds. The moment you allow the site, the
same call goes on and loads the page: nobody has to say "try again".

1. ssoxy tells you: a notice card and a line on stderr. If you haven't allowed the site 20 seconds
   later and your MCP host can ask you during the call, it asks too ("Accept" says you
   did it and ssoxy hasn't noticed; "Decline" stops the wait). The question goes away with the wait.
2. You click the ssoxy icon in your browser. With an extension newer than 0.11.0, the popup lists
   the site at the top under **Requested by ssoxy**, newest first, with **Allow** (and **Allow all
   N** for two to five sites); with an older one, open the site first and click "Allow" there, as
   the message says. The browser then asks once more. A newer extension also shows how many sites
   asked on the icon's badge and opens the popup by itself, at most once every five minutes,
   bringing the browser to the front for it
   ([the extension](/getting-started/extension/#the-popup-opens-by-itself)).
3. ssoxy sees the permission and goes on with the call.

It waits up to five minutes, the question included. After that, or when you decline, the call ends
with `site_not_allowed` and ssoxy doesn't wait on that site again in this run. A decline within a
second of the question is your host's own (a headless session): that call ends, and the next one
asks again. A tool call of
`ssoxy mcp` that is no task (`run_action` aside) waits until 45 seconds after it started,
then answers `site_not_allowed`, so that your agent can tell you before its host gives the call up
([ADR 0091](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0091-a-call-answers-before-its-host-gives-up.md)). The next call waits for you again. When nobody can be
told, the call fails at once with `site_not_allowed`, with the click in `user`; nothing is loaded
again by ssoxy. That is the case with no host that asks during the call and either `--ask never` (whatever the
terminal), or no terminal and `--notify never` (`CI` turns the card off too). A command run
with `--ask never --notify never`, as scripts and tests should, never waits.

A redirect (a link shortener, a search result that goes through the engine's own address) to a
site you haven't allowed fails at once, and doesn't wait. The browser doesn't tell the extension
which site the tab ended on (it shows an address only for a site the extension may read), so there
is nothing for ssoxy to name or for you to allow from the popup. The failure has `hop: true`, and its
`host` is the site that sent the browser on, which is allowed already: open the link in your browser to
see where it ends, allow that site, and ask again. If you said you had allowed it and the extension still
refuses, the call says so.

A page that is slow or fails to load can look like such a redirect, so when ssoxy has no site to
name, it tells your agent to call once more before asking you, and then to take a `screenshot` of
the address: it loads in ssoxy's own browser, which needs no permission, and its `url` says where it
ends.

`ssoxy run` and `ssoxy request` wait the same way, for the same five minutes, when somebody can be
told (a terminal, a card or a dialog, and no `--ask never`): they say so once on stderr, look again
every two seconds, and go on with the same command the moment you have allowed the site. Without
somebody to tell, or after five minutes, they stop with `site_not_allowed` and exit code 1. Pass
`--ask never` to a command that nobody watches (an agent through pipes) so that it stops at once.

A server started by `ssoxy run --mcp`, or `ssoxy mcp <url>`, doesn't exit for it and doesn't wait: your
host sees it running, and each request answers with the extension's words (the click to make)
until you have made it. The next request then works.

It doesn't exit for `extension_not_connected` either, whatever the reason: the browser isn't running
yet, ssoxy isn't set up in it, two browsers are connected and none is chosen, a policy stops the
extension, or the browser didn't answer. Each request answers with that code, in the 401 body's
`error` for `run --mcp`, with what to do about it, and works once you have. The system's own error
and the endpoint are on stderr, not in the 401 or in a notification. A plain `ssoxy run` stops with
exit 70 for all but a browser that isn't running, where it starts the command with the same 401 (it
said `session_unreadable` before).

### What ssoxy writes

As an MCP server, `ssoxy web` writes one line on stderr each time it loads a page: `loaded`,
or the failure's code and message, such as `ssoxy web: lista.mercadolivre.com.br in ssoxy's
own browser: needs_user: …`. A page loaded again with your copied session writes a line for each. Your MCP
host keeps them in the server's log: MCPProxy in `server-<name>.log` (`mcpproxy upstream logs
<name>`), Claude Code in its MCP logs. The commands below don't write them.

To see what ssoxy judged when a refusal looks wrong, set `SSOXY_WEB_DUMP` to a folder. Each
page that ends refused, or without what the tool looked for, is written there as it was read:
`<time>-<n>-<host>.html` with its HTML, and a `.json` beside it with the URL, title, HTTP status,
the browser that loaded it (`own` or `user`), whether the site's reader found anything,
the characters of main or article text the captcha test counted, and the refusal. A page from a
signed-in session holds what that session shows you: keep the folder to yourself, and delete it
when done.

