---
title: Act for you
description: "Actions: ssoxy activates coupons or turns on cashback for you, once you confirm each run, and never pays."
sidebar:
  order: 5
---

An action is one thing ssoxy can do for you on one site, written as data in the site's catalog
entry. Built in: turn on Méliuz cashback at a store and activate Mercado Livre's coupons. Why it
works this way is in
[ADR 0019](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0019-agent-actions.md).

The agent finds what it can do with `list_actions`, then asks for a run with `run_action`. ssoxy
reads the page again, and you confirm the run yourself, seeing every value the agent passed:

1. in a form from your MCP host, when it supports elicitation;
2. else in ssoxy's dialog;
3. else the tool refuses and tells the agent that you have to confirm. For MCPProxy, add
   `"client_features": ["elicitation"]`, or run the action yourself from a terminal.

The agent can't confirm for you through MCP. An agent that has a shell runs as you, though, and
could run `ssoxy web actions run` and answer its prompt: give such an agent only what you
would do yourself. The confirmation starts with the sites the action acts on and the browser
it runs in, and says so when the action isn't built in but added by you, with the file it came
from.

An action clicks and reads pages; it never types. ssoxy stops at a payment page, a captcha, a
sign-in page and a card field, and hands that page to you. It refuses a click on a button that
reads like a purchase ("Buy", "Place order", "Rent HD R$ 14,90", "Pague com Pix"), unless the
action is built in and its page's order total, as the recipe marks it, reads zero. A built-in
action never pays. An action you [added](/web/sites/) gets no such promise: the purchase
check is a list of words and prices that a page can word around, so the action can click any
button on its sites, including one that pays with a saved card. The confirmation of each run says
so.

With the `cookies` or `capture` method, actions run in ssoxy's own browser, with your session
copied in from your browser at a sign-in once you confirm the run; an action's list, which loads
before you confirm anything, gets your session only for a host in your
[`allow` list](/reference/configuration/#allowed-sites), so `ssoxy allow add` the sites you want
listed signed in. On a site that loads only in your own
browser (Méliuz), an action fails with `extension_required`. With the `extension` method
(the default), they run in your browser through the extension, on the sites you allowed in its
popup, and fail with `extension_not_connected` when ssoxy can't reach it, as a page load does (see
[Errors](/web/errors/)). Either way a
captcha stops the item, as `needs_user`, unless ssoxy can
[wait for you](/web/errors/#when-a-check-shows-up): through the extension, ssoxy then frees the tab for
you (so that a sign-in may go through another site), brings it to the front, tells you, asks in your
MCP host's form where the host can ask during the call, and goes on from the same item once the page
is past the check. Until the item has clicked, a bot check that passes by itself is waited out first.
Once it has clicked, going on by itself could click again, so ssoxy waits only for a host that can
ask, and goes on after your answer. With no such host (Claude Code on MCP 2026-07-28, or a terminal)
the item stays `needs_user`, and only running the action again reruns it. With `cookies` or
`capture`, the session copied at a sign-in doesn't rerun an item that has clicked either. A check
that reaches you is logged as a `check`. Before each page load and click, and after each item, an `action` event goes to [ssoxy's one log](/reference/log/), `log.jsonl` in its data folder.
Cancelling the tool call stops the run where it is and closes the tab; the stopped item counts
toward the action's daily limit, and the ones not started don't.

To watch a run through the extension, open its tab in the `ssoxy` group: ssoxy outlines what it
clicks there. Afterwards, `ssoxy log --event action` lists [what it did](/reference/log/#action).

Each item ends `done`, `needs_user`, `failed` or `unknown`. `failed` means nothing was clicked.
`unknown` means something was clicked, or may have been, and the item didn't end `done` or
`needs_user`: the tab didn't answer in time, the page didn't show what the action expects, or the
run was cancelled. The click may have taken effect, so read the page (`list_actions`, or `fetch`)
before you run the item again.

ssoxy runs no action on a host that [`limits`](/reference/configuration/#limits) narrows: it can't
check what a click sends, so the call fails with `not_permitted` before anything opens.

## From the shell

`run` asks you to type `yes`:

```sh
ssoxy web actions list
ssoxy web actions list meliuz --param store=cupom-magazine-luiza
ssoxy web actions run mercadolivre activate_coupons
ssoxy web actions run meliuz activate_cashback --param store=cupom-magazine-luiza
```

`ssoxy web actions notify` reads every action that takes no params and shows a notice
card when one has something new to do. It changes nothing. Run it from cron, Task
Scheduler or your agent host's scheduled tasks.
