---
title: Threat model
description: What a prompt-injected agent can do with your browser session through ssoxy, what stops it, and what doesn't.
sidebar:
  order: 4
---

An agent that reads web pages, tickets or email reads text other people wrote, and that text can
carry instructions the agent follows. This is prompt injection. ssoxy doesn't detect it. ssoxy
limits which sites' sessions the agent reaches and which steps need your yes.

## What a prompt-injected agent can do

It depends on what else the agent has.

| The agent has | It can, as you | It can't |
|---|---|---|
| Only the [`ssoxy mcp`](/web/) tools | Read any page of a site you allowed, at any address on it that [`limits`](/reference/configuration/#limits) doesn't rule out. A page that changes something when opened, such as a one-click link, changes it. Call the [API tools](/web/api-tools/) you turned on with no question from ssoxy; for a file you added, "read only" is its author's word. Start an [action](/web/actions/), which needs your yes each run, on a host `limits` doesn't narrow. Ask you to allow more sites, and read your allow list and [ssoxy's log](/reference/log/). | Add a site to your allow list or the extension without your yes or your click. Confirm an action itself. Get your cookie values from ssoxy. |
| A tool started by [`ssoxy run` or `ssoxy mcp <url>`](/concepts/how-it-works/) | Send that one site whatever the tool lets the agent send, reads and writes, unless `limits` narrows it. ssoxy adds the CSRF token a write needs and asks nothing per request. | Use another site's session through that tool. |
| A shell or file write under your account | All of the above for more sites: run `ssoxy allow add`, edit the config file, or ask the extension's host for the cookies of any site you allowed in it. | ssoxy doesn't protect you here. |

## What stops it

- **The allow list.** `ssoxy run`, `mcp <url>`, `request` and `cookies` use
  a site's session only when its host is in [`allow`](/reference/configuration/#allowed-sites). So
  does ssoxy's own browser, where your **Allow once**, or your yes to an action run, also lets a
  session in, for that call or run. Only you add to `allow`: `ssoxy allow add`, **Always allow** when
  a web tool asks in your MCP host, **Allow** on [ssoxy's card](/reference/dialogs-and-notifications/#notifications),
  or your yes when an agent calls `request_access`, whose question names every host. No tool
  argument can.
- **Limits.** [`limits`](/reference/configuration/#limits) narrows an allowed host to `GET` and
  `HEAD`, to paths you name, or both, and `ssoxy web` runs no action on a narrowed host. The
  ssoxy program enforces it, and only you write it.
- **The extension's permission per site.** Only your click grants it. With the default `extension`
  method, it is the gate for `ssoxy web`'s page loads, and `allow` isn't read for them. A site you
  haven't allowed there is still [read with no
  session](/web/browsers/#sites-you-havent-allowed-in-the-extension), from public addresses only, so
  the agent can read the public web without a click, and so is any site [while your browser is
  closed](/web/browsers/#with-your-browser-closed).
  [Screenshots](/web/screenshot/), [`web.render`](/web/browsers/#read-the-session-in-one-browser-and-load-the-pages-in-another)
  and [API tools](/web/api-tools/) need the host in `allow` too.
- **A question per action.** Each [action](/web/actions/) run asks in your MCP host or in an ssoxy
  dialog, and is refused when neither can ask.
- **A token per run.** Another program can't use your session through the proxy ssoxy started for
  your command without it.

No dialog asks before each use of a site you already allowed.

## What doesn't stop it

- **A write that looks like a read.** `limits` checks the method and the path. A `GET` that
  changes something passes, as does anything a `post` path accepts, and what a page's own
  scripts send in `ssoxy web`
  ([more](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#read-only-hosts-and-paths)).
- **Data leaving.** The agent can send what it read anywhere its tools reach. The web tools are
  enough: `fetch` and `screenshot` load any public address without your session, query string
  included. No ssoxy setting closes both.
- **Your local network.** An address of your machine or network loads only for a host you
  allowed. The checks differ in strength. A
  [load with no session under `extension`](/web/browsers/#sites-you-havent-allowed-in-the-extension)
  sends every connection through ssoxy, which refuses private addresses. With `cookies`, `capture`,
  `web.render` or `screenshot`, ssoxy checks only the pages, redirects and frames its own browser
  asks for: a name that answers with a public address first and a private one next gets through (DNS
  rebinding), and so may what a loaded page fetches. Both go
  [by range](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#ssoxy-web), so a global IPv6
  address of your machine or network still gets through.
- **An agent that controls your screen.** It can click **Allow** on ssoxy's card, or answer
  ssoxy's dialogs, as you would.
- **Broad entries.** `*.example.com` covers every host under it, and `*` in `allow` covers every site.
- **A host that answers for you.** The form for an action run comes with every item ticked, so an
  MCP host that accepts forms on its own, with their defaults, confirms the run. **Allow once**,
  **Always allow** and the choice `request_access` asks for have no default: the host would have to
  choose one.
- **Commands already running.** `ssoxy run` and `ssoxy mcp --port` keep their session after
  `ssoxy allow remove`, until you restart them. A stdio `ssoxy mcp`
  [reloads](/concepts/how-it-works/#replacing-ssoxy-or-its-config-while-a-server-runs) within
  seconds.

## To narrow it

- Allow exact hosts, not wildcards. In the extension's popup, use **Allow** under "This site": the
  button under "Requested by ssoxy" may offer the whole `*.domain`. The extension's options page
  lists what you allowed there, and `ssoxy allow list` shows `allow`.
- Make a host the agent only reads from
  [read-only](/reference/configuration/#limits), and name the paths it needs.
- Give an agent that reads untrusted content no shell or file write, or run it under another user.
- Have your MCP host ask before each tool call.
- Where a [narrow API token](/why/alternatives/#api-tokens-and-service-accounts) is available, use
  it: it can do less than your session.
- Check [`ssoxy log`](/reference/log/) for which sites, tools and actions ran.

[SECURITY.md](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md) has the full model,
including what web pages and other programs on your machine can do to the proxy.
