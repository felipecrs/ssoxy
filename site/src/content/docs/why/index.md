---
title: Why ssoxy
description: Why a browser session can be a better credential for an agent than an API token, for developers and for companies, and when a token is still the better choice.
sidebar:
  order: 1
---

An API token is the right credential when you can get a good one. Often you can't.

The app may have no token for you, or your company won't issue one, or the one it issues can do far
more than the job needs. Meanwhile you are signed in to the app in your browser, under your
company's rules.

ssoxy lets a tool use that sign-in. The tool never sees it.

## What is wrong with a token

A token is a secret that someone has to look after.

- Someone has to ask for it, and someone has to approve it.
- You paste it into an MCP config, a dotfile or an environment variable.
- It lives until someone rotates it, and rotating it means pasting it everywhere again.
- It can leak through a commit, a log, a screenshot or a chat message.
- It keeps working after you leave the company or lose your laptop, until someone revokes it.

## What a browser session gives you

A session already exists. It ends on its own, when your company's session rules say so. It follows
your company's single sign-on and multi-factor checks, because you signed in through them. And it
is yours: nobody had to create a second identity for the agent.

```mermaid
flowchart LR
    subgraph token["With a token"]
        direction LR
        A1[Admin issues token] --> A2[You paste it into configs]
        A2 --> A3[Tool sends it]
        A3 --> A4[Someone rotates it, you paste it again]
    end
    subgraph session["With ssoxy"]
        direction LR
        B1[You sign in once, in your browser] --> B2[ssoxy attaches the session]
        B2 --> B3[Session ends, you sign in again]
    end
```

## For developers

You skip the request, the approval and the wait for a token.

Nothing needs pasting or rotating. The MCP config holds the ssoxy command and a placeholder, and the
placeholder becomes a random value for each run. That value is useless to anyone else.

There is less to leak. The command never sees your cookie. ssoxy keeps the cookies in memory and
writes no cookie value to a log or to an error message. It writes none to disk either, except that
reading Firefox's cookies with the cookies method copies Firefox's own database for a moment.

One sign-in covers every tool. The same browser session serves your MCP servers, your CLIs and your
scripts. When it ends, you sign in once and all of them carry on.

## For companies

Agents act as the employee, under rules you already enforce. An internal app is reached through the
employee's own sign-in, with the same single sign-on, access rules and session lifetime as in their
browser. Web searches that an agent runs through the employee's browser go out as that employee
too.

There is no parallel set of credentials: no service account per agent, no vault for agent secrets,
no leaked token to hunt down after an offboarding. Revoke the employee's access and the agent loses
it in the same step.

Developers who can't get a token reach for cookie copiers, browser scrapers and unofficial clients
from the internet. Each of those handles your session with no review by IT. ssoxy is one open
source tool that security can read, and its [extension](/concepts/security/#the-extension) reads
nothing until the employee allows a site.

IT can review it once. The extension needs no `debugger` permission and runs no content scripts on
its own. [Company machines](/guides/company-machines/) lists the browser policies that affect it
and the settings to ask for.

## When a token is still better

Use the token when any of these is true.

- Nobody is there to sign in. A CI job, a cron job or a server has no browser and no person, and
  ssoxy needs a signed-in browser on the same machine.
- You can get a narrow token. A token limited to one project or to read-only calls is safer than a
  session that can do everything you can. An agent behind ssoxy has your access to that site, no
  less.
- You need the agent to be told apart. A token named "agent" shows up under that name in the app's
  audit log. Behind ssoxy, the agent's calls look like yours.
- The app refuses cookie-only API calls. Some apps answer API paths without an `Authorization`
  header with an empty result, and ssoxy sends only your cookies. See
  [Apps ssoxy can't help with](/guides/connect-a-tool/#apps-ssoxy-cant-help-with).
- You need WebSockets. ssoxy answers them with `501`.

The two also work together. When a tool sends its own token, ssoxy adds your session beside it. See
[When the tool sends its own Authorization](/guides/connect-a-tool/#when-the-tool-sends-its-own-authorization).

## Compared

| | API token | ssoxy |
|-|-----------|-------|
| Who issues it | An admin, on request | Nobody: you sign in |
| How long it lives | Until someone rotates it | Until the session ends |
| Where it sits | In configs, dotfiles and environment variables | In your browser. The tool gets a random per-run value. |
| Follows single sign-on and MFA | No | Yes |
| Scope | As narrow as the app allows | Your access to that site |
| Works with nobody signed in | Yes | No |
| Seen in the audit log as | The token's name | You |

[Alternatives](/why/alternatives/) compares ssoxy with a driven browser, copied cookies, the search
built into agents and search APIs, with what each costs an agent in tokens.

Next: [install ssoxy](/getting-started/install/), or read [how it works](/concepts/how-it-works/).
