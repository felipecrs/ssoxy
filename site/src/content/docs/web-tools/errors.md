---
title: When a site says no
description: "Captchas, sign-in walls and rate limits: the error object every tool returns, and how the agent waits for you."
sidebar:
  order: 3
---

ssoxy never solves or works around a captcha, and never answers a sign-in or consent page for
you. When a site shows one, or asks it to slow down, the tool's answer is an error (`isError`)
that says which, and what to do: try another source, wait, or ask you to sign in.

Every failure is the same object, in `structuredContent` (each tool's output schema describes
it) and as the same JSON in the text: a failed call answers `{"error": {...}}`, and each store
of `search_products` has its own `error`.

| Field | What it holds |
|-------|---------------|
| `code` | What kind, to branch on: `captcha`, `sign_in`, `consent`, `subscription` (a page for the site's paying subscribers, with a `user` hint naming its plan), `rate_limited`, `http_status`, `unfinished`, `not_allowed`, `browser_unreachable`, `wrong_tool`, `invalid_input`, `not_found`, `unsupported` or `other`. |
| `site` | The host that failed. |
| `message` | What happened. |
| `status` | The HTTP status, with `http_status`. |
| `retry_after_s` | How long to leave the site alone: 300 after a captcha, 60 after a rate limit or a site-side 5xx, 10 after a page that didn't finish. |
| `agent` | What the agent can do now: usually another source to try, and for `wrong_tool` the exact call to make. |
| `user` | What to ask you, when only you can change the answer. |

A page that found nothing is an error as well when it may not have finished loading:
it shows none of what its site's `wait` selector names and no text of its own (a blank page, a
footer alone), or it lacks the data its site's `items` `script` reads. A page with text of its
own and no results, such as "no results for …", is an empty result, and so is a loading screen
that shows any text of its own. A product search reports
each store's outcome on its own, so one store's refusal doesn't hide the others' products, and an
error several stores share is said in full once. When no store answers, not even with nothing
found, the answer is still that list of stores, each with its error, flagged with `isError` (and
the command exits 1).

When the page needs you (a captcha, a sign-in or a consent page), ssoxy also tells you once per
site: a line on stderr and a desktop notification (`--notify never` turns those off).

When that page showed in your own browser and your MCP host can ask you questions (form
elicitation), the tool call waits for you, and tells the host every ten seconds that it is still
waiting when the host asked for progress. In this order:

1. ssoxy keeps the tab open and brings it to the front. Through the extension, a tab is kept
   only when its page is at a captcha or sign-in path. It stays open while you go through pages
   the extension can't see, such as another site's sign-in, and the extension closes it after six
   minutes in any case.
2. Your MCP host asks you to answer the page in that tab. Decline, and the tool call ends there.
3. ssoxy checks the same tab every two seconds, without reloading it.
4. Once the page is past the check, ssoxy reads it there, going back to the page it asked for if
   your answer led elsewhere, and the tool answers as usual.

All of it, the question included, takes at most five minutes.

After five minutes the answer says the page wasn't answered and not to retry right away.
Cancelling the tool call closes the tab. From the shell, or with a host that can't ask,
`--show-challenges` does the same without the question. Otherwise nothing comes to the front and
the tab closes.

A host that takes MCP tasks (the `io.modelcontextprotocol/tasks` extension, such as Claude Code)
doesn't hold the tool call open meanwhile. When a call starts to wait for you, or for something
slow such as another call's load of the same page, it answers a task at once and goes on in it:
the task's status says what it waits for, the question about the page reaches the host through
the task, and the host polls for the answer. Cancelling the task closes the tab too. A call that
doesn't wait answers as before, and so does every call from a host without tasks, MCPProxy
included.

ssoxy loads at most one page per site every 1.5 seconds, four tabs at a time: a person's pace,
for one person's use. Respect each site's terms; this is not a crawler.

As an MCP server, `ssoxy web` writes one line on stderr each time it loads a page: `loaded`,
or the failure's code and message, such as `ssoxy web: lista.mercadolivre.com.br in ssoxy's
own browser: sign_in: …`. A page loaded again with your copied session writes a line for each. Your MCP
host keeps them in the server's log: MCPProxy in `server-<name>.log` (`mcpproxy upstream logs
<name>`), Claude Code in its MCP logs. The commands below don't write them.

To see what ssoxy judged when a refusal looks wrong, set `SSOXY_WEBTOOLS_DUMP` to a folder. Each
page that ends refused, or without what the tool looked for, is written there as it was read:
`<time>-<n>-<host>.html` with its HTML, and a `.json` beside it with the URL, title, HTTP status,
the browser that loaded it (`own` or `user`), whether the site's reader found anything,
the characters of main or article text the captcha test counted, and the refusal. A page from a
signed-in session holds what that session shows you: keep the folder to yourself, and delete it
when done.

