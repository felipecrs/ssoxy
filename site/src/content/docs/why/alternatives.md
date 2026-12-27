---
title: Alternatives
description: ssoxy next to a driven browser, copied cookies, API tokens and search APIs, with the tokens each one costs an agent, measured, and where each one wins.
sidebar:
  order: 2
---

This page names the tools you could use instead of ssoxy, says when each one is the better pick, and
shows what they cost an agent in tokens.

Reading a public page through `ssoxy web fetch` costs about 3 times fewer tokens than a
Playwright MCP snapshot of the same page (2.4 times fewer than a Chrome DevTools MCP one), and 17
and 11 times fewer for the first part ssoxy returns by default (median of six pages, five runs
each). Asking the browser for the page text instead costs about what ssoxy costs. Other tasks go
the other way, and the numbers below show those too.

## The short version

| Alternative | Pick it when | ssoxy is better when | ssoxy is worse when |
|-------------|--------------|----------------------|---------------------|
| [API token or service account](#api-tokens-and-service-accounts) | The app issues a narrow one, or nobody is signed in (CI, cron) | No token is on offer, or approval takes days | The job runs unattended, or you need a credential narrower than yours |
| [An agent that drives your own browser](#an-agent-that-drives-your-own-browser) (Claude in Chrome, Playwright MCP's extension mode, Chrome DevTools MCP's `--autoConnect`, browser-use) | The app has no API, or the task is clicks and forms | The app has an MCP server or a CLI, so data comes back and not pages | The task needs the page itself |
| [An agent that drives its own browser](#an-agent-that-drives-its-own-browser) (Playwright MCP, Chrome DevTools MCP) | You need clicks, forms, tests of your own app or another browser engine | You only read: 2.4 to 16.6 times fewer tokens per page than a snapshot (2.9 to 16.6 against Playwright MCP's, 2.4 to 11.1 against Chrome DevTools MCP's) | You need a click |
| [Copying the cookie](#copying-the-cookie) (a cookie exporter, `yt-dlp --cookies-from-browser`, "Copy as cURL") | A one-off, or a machine with no browser | The cookie would sit in a file, and the session will end | The machine has no browser |
| [Search and fetch built into the agent](#the-search-and-fetch-built-into-agents) | You want nothing to install, or the agent runs in a cloud | The page needs a browser or your sign-in | Nobody is at the machine |
| [A search API with a key](#search-apis-that-need-a-key) | The agent runs unattended or at volume | You search a few times a day and want no key | Almost everything else |

```mermaid
flowchart LR
    subgraph drive["A driven browser"]
        direction LR
        A1[Agent] -->|navigate, snapshot| B1[Browser MCP server]
        B1 --> C1[Page]
        C1 -->|accessibility tree| A1
    end
    subgraph ssoxy["ssoxy"]
        direction LR
        A2[Agent] -->|tool call| B2[MCP server or CLI]
        B2 -->|API request, your session added| C2[App]
        C2 -->|JSON| A2
    end
```

## The numbers

Every run is a script that calls real MCP servers and adds up what their answers would put in an
agent's context. No model runs. Each task is the shortest list of calls that answers it, which is
a floor for the browser paths: a real agent also spends tokens deciding what to click.

### Reading a public page

Six pages (Wikipedia, MDN, the Rust book, kubernetes.io, the Python docs, a GitHub repository),
five runs each, in headless browsers on throwaway profiles. Every path loads each page cold: ssoxy
in a new private browser context, and the other two servers in a new isolated context they open for
the read (`browser_tabs` and `new_page`).

| Path | Calls | Tokens per page (median) | Range over the pages | Seconds |
|------|------:|-------------------------:|---------------------:|--------:|
| ssoxy `fetch`, first part (5,000 characters, the default) | 1 | 1,312 | 1,155 to 1,352 | 1.2 |
| ssoxy `fetch`, the whole page in one call | 1 | 4,681 | 1,304 to 26,758 | 1.6 |
| Playwright MCP, open the page and `browser_snapshot` | 2 | 22,260 | 7,178 to 76,197 | 1.2 |
| Playwright MCP, open the page and `browser_evaluate` of the page text | 2 | 5,103 | 1,218 to 18,599 | 1.7 |
| Chrome DevTools MCP, `new_page` and `take_snapshot` | 2 | 14,789 | 4,805 to 63,844 | 0.8 |
| Chrome DevTools MCP, `new_page` and `evaluate_script` of the page text | 2 | 5,001 | 1,015 to 18,503 | 0.9 |

All 30 reads worked on every path. Opening a page in Playwright MCP 0.0.86 answers with a link to
a snapshot file, so the flow calls `browser_snapshot` to get the page into the answer. Against the
snapshots, the whole page through ssoxy is 2.9 times smaller than Playwright's and 2.4 times smaller
than Chrome DevTools MCP's, and its first part is 16.6 and 11.1 times smaller. Against the page text,
the whole page is the same size (1.0 times), and the first part 3.8 to 3.9 times smaller.

- The snapshot is the cost. An [independent test](https://garyparker.dev/blog/playwright-mcp-vs-cli-tokens)
  found the snapshot to be nearly all of the tokens a Playwright MCP call returns. An agent that
  asks the browser for the page text pays about what ssoxy does. ssoxy gives that by default, with
  the links and headings kept as Markdown.
- ssoxy is no faster here. A read took 1.2 to 1.6 seconds, against 0.8 to 1.7 for the browser
  paths, and all of them load the page cold, so a warm cache doesn't explain the gap. Chrome
  DevTools MCP was the quickest.

<details>
<summary>Tokens per page</summary>

| Page | ssoxy first part | ssoxy whole page | Playwright snapshot | Playwright text | DevTools snapshot | DevTools text | Raw HTML |
|------|-----:|-----:|-----:|-----:|-----:|-----:|-----:|
| en.wikipedia.org/wiki/HTTP_cookie | 1,155 | 26,758 | 76,197 | 18,599 | 63,844 | 18,503 | 150,546 |
| developer.mozilla.org/en-US/docs/Web/API/Fetch_API | 1,304 | 1,304 | 29,775 | 1,218 | 11,586 | 1,015 | 38,558 |
| doc.rust-lang.org/book/ch04-01-what-is-ownership.html | 1,319 | 6,766 | 19,008 | 7,703 | 14,222 | 7,585 | 14,000 |
| kubernetes.io/docs/concepts/overview/ | 1,228 | 2,595 | 7,178 | 2,872 | 4,805 | 2,776 | 127,153 |
| docs.python.org/3/library/json.html | 1,352 | 8,583 | 25,512 | 7,334 | 20,665 | 7,225 | 29,074 |
| github.com/tokio-rs/tokio | 1,346 | 2,231 | 11,419 | 2,474 | 15,356 | 2,641 | 82,983 |

</details>

A site search shows the same token gap. Wikipedia's search through `search_website` returned 1,155 tokens
(median of five runs, five different queries), and the results page through Playwright MCP 6,323
and through Chrome DevTools MCP 5,243. It took 1.8 seconds, against 1.5 and 1.3.

### Reading an app's data

The public demos of [Grafana](https://play.grafana.org) and [Argo CD](https://cd.apps.argoproj.io)
need no sign-in, so ssoxy added nothing to the answers here. What differs is what the agent reads:
an MCP server's answer, from the official [mcp-grafana](https://github.com/grafana/mcp-grafana) and
[argocd-mcp](https://github.com/argoproj-labs/mcp-for-argocd), or a snapshot of the page. "Answer
found" is the share of a ground truth (panel titles, application names) read from the app's own API
that appears in what the agent got, and it is the lowest of the five runs, because a median would
hide a run that read half a page. The browser flows wait 8 seconds for the page to render, which an
agent has to guess. The seconds leave that wait out.

| Task and path | Calls | Tokens | Answer found, lowest run | Seconds |
|---------------|------:|-------:|-------------------------:|--------:|
| **Grafana dashboard** (7 panel titles) | | | | |
| mcp-grafana, `get_dashboard_summary` | 1 | 381 | 100% | 0.4 |
| mcp-grafana, `search_dashboards` and `get_dashboard_summary` | 2 | 465 | 100% | 0.8 |
| Playwright MCP, snapshot | 2 | 4,105 | 100% | 0.8 |
| Playwright MCP, screenshot | 2 | 1,612 (1 image) | not checked | 0.8 |
| Chrome DevTools MCP, snapshot | 2 | 3,253 | 100% | 0.8 |
| **Argo CD applications** (57) | | | | |
| argocd-mcp, `list_applications` | 1 | 11,915 | 100% | 0.2 |
| Playwright MCP, snapshot | 2 | 9,187 | 18% | 3.0 |
| Chrome DevTools MCP, snapshot | 2 | 3,993 | 18% | 3.2 |

Grafana's answer is about 7 to 11 times smaller through the MCP server. Argo CD's is not: `argocd-mcp`
returns a lot per application, so listing all 57 costs more than a snapshot. The snapshot is smaller
because it shows 10 of the 57 (none of the five runs got more), and an agent would scroll and snapshot
again to see the rest. ssoxy leaves an MCP server's answer as the server wrote it and adds the
sign-in.

An earlier run of the same flows waited 4 seconds, in a warm browser. One of its five Playwright MCP
snapshots of the dashboard held 1 of the 7 titles, because the page had not finished rendering,
and the snapshots were smaller (3,953 tokens for Playwright MCP, 1,691 for Chrome DevTools MCP).
That run is kept as [`2026-12-09-run-1.json`](https://github.com/felipecrs/ssoxy/blob/master/benchmarks/results/2026-12-09-run-1.json).
Argo CD's snapshot showed the same 10 of 57 at both waits.

### What the agent carries before its first call

Tool definitions go into the context too, once per session. `ssoxy mcp` was measured when it
was `ssoxy web mcp` and served only the web tools.

| Server | Tools | Tokens |
|--------|------:|-------:|
| `ssoxy mcp` | 6 | 8,099 |
| Playwright MCP | 25 | 5,300 |
| Chrome DevTools MCP | 33 | 8,303 |
| mcp-grafana, default | 80 | 29,519 |
| mcp-grafana, `-enabled-tools search,dashboard` | 8 | 3,346 |
| argocd-mcp, read-only | 11 | 3,278 |

mcp-grafana's default tool list costs as much as 7 Playwright snapshots of that dashboard. Trim it
with the server's own options, as the last row does, and it costs less than Playwright MCP's.
`ssoxy mcp` costs 2,800 tokens more than Playwright MCP, which one page read repays.

### When the session has ended

A fake app ends every session after five good calls, and the agent keeps calling 15 more times.
Nobody signs in again, so this shows what the agent is told, and recovery is covered elsewhere. In
five runs, all 25 good calls worked and all 75 later calls failed on every path.

The two MCP-server rows use a toy server written for this test. It calls the app's API and returns
the error text, as many servers do. A real server may wrap, shorten or hide that error, so read the
table as what the agent sees when the server passes the error on, and expect real servers to vary.
In the first row, the `session_expired` message comes from ssoxy's proxy, not from the toy server.

| Path | The agent reads | Tokens |
|------|-----------------|-------:|
| ssoxy and an MCP server | `HTTP 401 {"error":"session_expired","message":"ssoxy: the session for … expired; log in at … in your browser, then retry in 3s"}` | 47 |
| A copied cookie and an MCP server | `HTTP 401 {"message":"Unauthorized"}` | 13 |
| Playwright MCP, signed-in profile | A page at `/login` titled "Sign in", and a snapshot of its form. The call itself succeeded. | 198 |

ssoxy names the cause and the next step. The copied cookie's error says only that the call was
refused, and the browser reports success on a page that isn't the one asked for. What happens after
you sign in again is shown by the [SSO lab](https://github.com/felipecrs/ssoxy/blob/master/docs/e2e-tests.md#the-sso-lab)
and [How it works](/concepts/how-it-works/#how-soon-a-new-login-counts).

### How the numbers were taken

- Tokens are the UTF-8 bytes of a tool result's text divided by 4, a rough rule and not any
  model's tokenizer. An image counts as Anthropic [documents it](https://platform.claude.com/docs/en/build-with-claude/vision)
  (width times height over 750, at most 1,600). The ratios should hold for any tokenizer
  that counts roughly by length, and the absolute numbers will move with it.
- Setup: 2026-12-09, Windows 11 on an AMD Ryzen 7 5800X (16 threads, 32 GiB), one machine in
  Brazil. Chrome 158 in headless mode on a throwaway profile, ssoxy 0.10.0
  (its own headless browser, no extension), Playwright MCP 0.0.86, Chrome DevTools MCP 1.15.0,
  mcp-grafana 2.4.0, argocd-mcp 0.9.0. The versions are pinned in `benchmarks/mise.toml` and
  written into the results file. Five runs of every flow, which is the script's default.
- Seconds are one machine's, and move with the network and the load.
- Safe to run: nothing opens a window or touches your browser, your sessions or the extension.
  ssoxy runs with `SSOXY_NO_OPEN=1`. `ssoxy web` runs with its home, config and profile folders
  pointed at empty ones, and before each start the script asks ssoxy, in that same setup, for
  Chrome's cookies and stops unless ssoxy answers that it found no Chrome profile. That check was
  tried on one machine. The other ssoxy runs get a made-up cookie in place of a browser's cookie
  store.
- Run it yourself: `cd benchmarks && mise install && mise run bench` takes about 15 minutes.
  The [scripts and every result](https://github.com/felipecrs/ssoxy/tree/master/benchmarks) are in the repository.

### What is not measured

- Claude in Chrome, Playwright MCP's extension mode, Chrome DevTools MCP's `--autoConnect` and
  Gemini in Chrome. They drive your own, visible browser, so they can't run headless, and a
  benchmark must never open a window on someone's desktop.
- browser-use. Its agent needs a model of its own, and its MCP mode is a Python executor that
  attaches to your running Chrome.
- Claude Code's web tools, other providers' search tools and every search API. They need a key,
  and a model reads what they return.
- Whether a search engine lets a headless browser in. A live bot-check test belongs to a person.
  [ADR 0017](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0017-web-tools.md) has the
  numbers, and ssoxy never solves a captcha.
- A real agent. The flows are the shortest ones. An agent that has to find the right page, or
  the right element, spends more on the browser paths and a little more on the others.
- Device-bound sessions. ssoxy has not been tested against sites that use them.

## Each alternative in turn

### API tokens and service accounts

A token is the right credential when you can get a good one. [Why ssoxy](https://ssoxy.felipecrs.com/why/)
makes the full case, and this is the short version.

**Pick the token when** the app allows a narrow one, or nobody is signed in to a browser (CI, cron,
a server). A token is scoped, revocable and shows up in the audit log under its own name. Grafana's
[service accounts](https://grafana.com/docs/grafana/latest/administration/service-accounts/) and
Argo CD's [accounts with the `apiKey` capability](https://argo-cd.readthedocs.io/en/stable/operator-manual/user-management/)
are built for this.

**ssoxy is better when** no token is on offer. Grafana's service accounts need an org admin to
create them, and Argo CD tokens belong to local accounts an admin sets up. A GitHub organization can
[block personal access tokens](https://docs.github.com/en/organizations/managing-programmatic-access-to-your-organization/setting-a-personal-access-token-policy-for-your-organization)
or make each one wait for approval. Behind Google IAP, a script needs a
[service account token](https://docs.cloud.google.com/iap/docs/authentication-howto) for the proxy
as well as one for the app.

**ssoxy is worse when** the job runs unattended, when you need a credential narrower than your own
access, or when the audit log must tell the agent from you.

### An agent that drives your own browser

Claude in Chrome, Playwright MCP's extension mode, Chrome DevTools MCP with `--autoConnect`,
browser-use and Gemini in Chrome's auto browse all let an agent click through the browser you
already use, signed in as you.

- [Claude in Chrome](https://code.claude.com/docs/en/chrome) is an extension for paid Claude plans.
  In Claude Code it opens a visible window that shares your login state, and it stops at sign-in
  pages and captchas for you. It runs in Chrome and other Chromium browsers, and stays off with an
  API key and in WSL. It asks [permission per site](https://support.claude.com/en/articles/12902446-claude-in-chrome-permissions-guide).
- Playwright MCP's [extension mode](https://github.com/microsoft/playwright/blob/main/packages/extension/README.md)
  attaches to tabs in your running Chrome or Edge, in a tab group of their own, after you approve
  the connection.
- Chrome DevTools MCP's [`--autoConnect`](https://raw.githubusercontent.com/ChromeDevTools/chrome-devtools-mcp/main/docs/advanced-usage.md)
  needs Chrome 144 or later, remote debugging turned on and one click on Allow. It connects to the
  default profile and can reach all its open windows. The project's README warns that an MCP client
  [can inspect and change anything in the browser](https://github.com/ChromeDevTools/chrome-devtools-mcp).
- [browser-use](https://docs.browser-use.com/open-source/mcp) is a Python library whose agent needs
  a model of its own. Its MCP mode gives your agent a tool that runs Python against a browser it
  attaches to, by default your running Chrome over remote debugging, with your sign-ins. Its
  documents say that code runs with access to the server's environment and files.
- Gemini in Chrome's [auto browse](https://support.google.com/chrome/answer/16821166) is
  experimental, in English, in the US, and needs a Google AI plan.

**Pick one when** the app has no API, or the job is a form, a click path or a page nothing else can
reach. ssoxy only sends HTTP requests: it can't click or fill in a form.

**ssoxy is better when** the app has an MCP server or a CLI. That tool returns data, and the agent
doesn't read a page (the numbers are above). ssoxy sends your cookies only to the one site you
named, and the tool never sees them.

**ssoxy is worse when** the task needs the page itself. It also needs an app that takes a cookie
alone: one that wants a header only the page's JavaScript sets can't be reached ([the list](/guides/connect-a-tool/#apps-ssoxy-cant-help-with)).

Not measured: Claude in Chrome, the two extension modes and Gemini in Chrome can't run headless,
and browser-use needs a model of its own. The benchmarks never open a window on someone's desktop
or attach to your browser.

### An agent that drives its own browser

Playwright MCP and Chrome DevTools MCP start a browser of their own, on a profile of their own, and
the agent navigates it.

- [Playwright MCP](https://github.com/microsoft/playwright-mcp) (Microsoft, Apache 2.0) returns the
  page as an accessibility tree with element references. Its README calls itself "not a security
  boundary".
- [Chrome DevTools MCP](https://github.com/ChromeDevTools/chrome-devtools-mcp) (the Chrome DevTools
  team) also returns a snapshot, and adds performance traces, network and console tools.

**Pick one when** the pages are public and you need more than text: forms, clicks, many steps, tests
of your own app, performance traces, or a browser that isn't Chrome (Playwright MCP also drives
Firefox and WebKit).

**ssoxy is better when** you only need to read, because a snapshot costs several times what
Markdown does (above). Signing in is the other problem. Both servers start on an isolated profile
that has no session, and giving it one means a storage-state file of cookies on disk, or pointing
the agent at your own browser, which is the previous section. ssoxy's web tools load pages in its
own headless browser or in yours, and the cookies stay out of the agent's reach.

**ssoxy is worse when** the task needs a click. On a public page it adds little beyond the saved
tokens.

Playwright's own documents say its [command-line mode costs fewer tokens](https://playwright.dev/agent-cli/introduction)
than the MCP server, because MCP puts tool definitions and snapshots in the context. The "page
text" rows above are the tuned path: one call for `document.body.innerText`.

### Copying the cookie

You copy a session cookie out of the browser and give it to a tool. Tools that do it for you include
[yt-dlp's `--cookies-from-browser`](https://github.com/yt-dlp/yt-dlp/wiki/FAQ), cookie-export
extensions and DevTools' "Copy as cURL".

**Pick it when** it is a one-off, or the machine has no browser of its own and you paste a cookie
copied elsewhere. It needs no software and works on every OS.

**ssoxy is better when** the cookie would live in a file. That file holds your session for every
site it names, and yt-dlp's documents warn to keep it private. Infostealers go after exactly these
cookies, as [Google describes](https://blog.google/security/protecting-cookies-with-device-bound-session-credentials/).
ssoxy keeps them in memory, sends them only to the site you named, and reads the browser again when
the session ends. A copied cookie works until the site ends the session, and then you copy it
again.

**ssoxy is worse when** the machine has no browser. Tools that read the cookie store, yt-dlp and
ssoxy's `cookies` method among them, can't decrypt Chrome 127 and later on Windows, which
[binds cookie encryption to Chrome](https://security.googleblog.com/2024/07/improving-security-of-chrome-cookies-on.html).
That is why ssoxy's default is the [extension](/concepts/methods/). Copying from DevTools still
works there. Sites that adopt [device-bound sessions](https://blog.google/security/protecting-cookies-with-device-bound-session-credentials/)
will refuse a cookie that leaves its device, and ssoxy has not been tested against them.

### The search and fetch built into agents

Claude Code's `WebSearch` returns titles and URLs, and its `WebFetch` has a separate model read the
page and answer the question ([tools reference](https://code.claude.com/docs/en/tools-reference)).
The Claude API's [web search](https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool)
costs $10 per 1,000 searches plus tokens, and its [web fetch](https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-fetch-tool)
doesn't support pages rendered by JavaScript. OpenAI's web search tool is
[$10 per 1,000 calls](https://developers.openai.com/api/docs/pricing), and Gemini's
[grounding with Google Search](https://aistudio.google.com/docs/pricing) is $14 per 1,000 queries
beyond a free monthly allowance.

**Pick them when** you want nothing to install, the agent runs in a cloud or in CI, or you want
ranked, indexed results at scale. They run on the provider's servers, so they don't need your
browser to be open.

**`ssoxy web` is better when** the page needs a browser or your sign-in. Cloudflare's
[JavaScript detections](https://developers.cloudflare.com/cloudflare-challenges/challenge-types/javascript-detections/)
can turn away a client that doesn't run JavaScript, and a fetch from a provider's server can't read
what you see signed in, such as a store's price for your account or an internal wiki. It needs no
key and no card.

**`ssoxy web` is worse when** nobody is at the machine: it needs your browser, and a bot check can
turn it away, which it never tries to solve. It has no index of its own, so a search goes to
Google, Bing or DuckDuckGo from your own address.

### Search APIs that need a key

| API | Price | Free tier |
|-----|-------|-----------|
| [Brave Search API](https://brave.com/search/api/) | $5 per 1,000 searches, from prepaid credits | Up to $20 of free calls a month, no subscription |
| [Tavily](https://www.tavily.com/pricing) | $0.008 per credit, a basic search is one | 1,000 credits a month |
| [Exa](https://exa.ai/pricing) | $4 to $7 per 1,000 searches | $10 of credit a month |
| [SerpApi](https://serpapi.com/pricing) | $25 for 1,000 searches | 250 a month |
| [Google Custom Search JSON API](https://developers.google.com/custom-search/v1/overview) | $5 per 1,000 beyond 100 a day | Closed to new customers, and ends on 2027-01-01 |
| Bing Search APIs | Retired on [2025-08-11](https://learn.microsoft.com/en-us/lifecycle/announcements/bing-search-api-retirement) | |

Prices were read on 2026-12-09 and change often.

**Pick one when** the agent runs unattended or at volume, or you want results as JSON with a
published rate limit. **`ssoxy web` is better when** you search a few times a day on your own
machine and want no key, no card and no account, or when the page you want is behind your sign-in.
These APIs are better at everything else.
