# Web tools for agents: ssoxy-webtools

`ssoxy-webtools` gives an agent tools that load pages in a real browser. It needs no API key
and no sign-up. Why it works the way it does, with the measurements, is in
[ADR 0017](adr/0017-web-tools.md).

| Tool | What it does |
|------|--------------|
| `search` | Google, Bing or DuckDuckGo results: title, URL, snippet. Without `engine`, the first engine that answers. |
| `fetch` | A page as Markdown, its main content when it has an article, in parts of `max_length` characters (5,000 by default; `start_index` reads on). The first part also lists up to ten products described on the page (schema.org, or a store's product page as its site definition reads it), with their total when there are more. When the page leads to another host or path (a canonical address, an ad's click counter, a removed listing's store search), its `notice` names the page that follows. |
| `search_site` | One website's own search: a site you defined, or any domain that offers an OpenSearch description, such as Wikipedia or GitHub. Without a definition it returns the first 5,000 characters of the results page. On the results host of a `search_products` store or a `search` engine, or its domain (`mercadolivre.com.br`), the error names that tool's call instead; the site's other hosts, such as its help pages, are searched as any other site. |
| `search_products` | Mercado Livre, Amazon Brazil, AliExpress, KaBuM!, Magazine Luiza, Casas Bahia and Google Shopping side by side, five per store (`per_store`, at least 1): title, price, store, URL, rating, reviews, availability. `price` is the lowest a buyer can pay: where Amazon, KaBuM!, Magazine Luiza or Casas Bahia sell for less by PIX, that price, with the card price as `list_price`; `sort: price` sorts by it. `original_price` is a price before a sale, never the card price. `detail: full` adds seller, brand, units sold, shipping and installments, as each store's results show them: Mercado Livre gives brand, units sold, shipping, and the seller on an official store's listing; Amazon units sold and shipping; AliExpress units sold, shipping and installments; KaBuM! seller, brand, free shipping and installments; Magazine Luiza seller, brand and installments; Casas Bahia installments; Google Shopping seller and installments. It reads each store's first results page: each store's answer says so (`pages_read`), and `truncated` when that page listed more than `per_store`. |
| `search_stays` | Hotels and other places to stay in a `place` from `checkin` to `checkout` (`yyyy-mm-dd`), from Google Hotels, ten per site (`per_site`, those with a price first): name, a night's `price`, the `total`, stars, rating, reviews, and `sponsored` for ads. `sort: price` puts the cheapest night first. Google Hotels can't be told how many guests: it prices for 2 adults, and when the agent names `adults` the site's answer says so in its `caveats`, as it does when the site priced other nights than asked. An ad comes without a price, which on Google isn't for the dates asked, names its `provider`, and links to Google's page of the hotel rather than the ad click; an ad for a place the results also list is that place. [ADR 0024](adr/0024-stays.md) has the measurements. |
| `cashback` | What each cashback site and points program pays at a store in Brazil, from CompareMania. |
| `list_actions`, `run_action` | Act for you on a site, such as claiming a free game, once you confirm it: see [Act for the user](#act-for-the-user). |

A page writes most of what the tools return, so every value is kept short: URLs come without a user name or password and at most 2,000 characters after the host, titles on one line and at most 300 characters, summaries at most 1,000, other fields 300, and any other string 4,000. Only a page's `content` is longer, as long as `max_length` (or `search_site`'s 5,000) lets it be. Counts are capped too: a tool keeps at most 100 results, products or offers from a page. `search` lists the first 10 results of the engine's results page that its `page` names, and `fetch` the first 10 products; each says how many the page had when it lists fewer. `search_site` lists 10 results or products per `page`. It finds the site's results page that holds them by what each page before it held, which it remembers until ten minutes pass without a call using it (for up to 500 pages), and says where they stand (`Results 11–20 of 48 or more`). So a later `page` usually loads only its own site page, or none when it is among the 16 pages ssoxy keeps whole for ten minutes after reading them. A page that came back empty is read again next time. Calls that need the same page at once share one load and its result, even an error, and each waiting call tells the MCP host every ten seconds that it waits. One call reads at most five site pages it knows nothing of yet; past them it asks for the same `page` again, and the next call reads on. Results past the 100 it keeps of a site page aren't counted, and the answer says how many there were. When a site has no `paging`, or its OpenSearch template no `{startPage}`, ssoxy can't turn its pages: the tools say so, and say there are no more results past its first page instead of showing it again.

Every site it knows is a few lines of JSON, and you can add your own without writing code: see
[Add a site](#add-a-site).

## Set it up in an MCP host

```json
{
  "mcpServers": {
    "web": {
      "command": "mise",
      "args": ["x", "packslip:github.com/felipecrs/ssoxy/ssoxy-webtools", "--", "ssoxy-webtools", "mcp"]
    }
  }
}
```

`mise x` installs ssoxy-webtools on first use and runs it. With nothing else set, it uses the
`browser` in [ssoxy's config file](../README.md#configuration) when that is Chromium-based,
else the first of Chrome, Edge, Brave, Chromium and Vivaldi that is installed. Add
`"--browser", "edge"` to pick one.

The server tells the host which tool to use when in its `instructions`, and again in each tool's
description, for hosts and proxies that don't pass the instructions on (mcpproxy's
`retrieve_tools` mode). It lists its tools in a fixed order, by name, so a host's prompt cache
holds across starts, with an icon for the server and each tool
([SEP-973](https://github.com/modelcontextprotocol/modelcontextprotocol/issues/973)).

### Prompts

The server also offers a prompt, a ready-made request you pick in your MCP host. Claude Code lists
it as the slash command `/mcp__web__compare-prices` (`web` being the server's name in your
config):

| Prompt | Arguments | What it asks the agent to do |
|--------|-----------|------------------------------|
| `compare-prices` | `product`, and optionally `stores` (store ids, separated by commas) | Search the stores by price with full detail, leave out other products and repeated listings, open each store's cheapest offer to check its price, check the cashback of the three cheapest stores, and answer with a table. |

Hosts that complete prompt arguments get the catalog's store ids for `stores`, your own stores
included. MCPProxy passes prompts on only with `"aggregate_upstream_prompts": true` in its
config, as `<server>__compare-prices` (in Claude Code, `/mcp__mcpproxy__ssoxy__compare-prices` for
a server named `ssoxy`). It doesn't pass completions on
([smart-mcp-proxy/mcpproxy-go#1970](https://github.com/smart-mcp-proxy/mcpproxy-go/issues/1970)).

## Which browser loads the pages

There are two, and by default (`--devtools auto`) ssoxy picks one per site:

- **ssoxy's own profile** of your browser, started without a window on the first request and
  closed after five idle minutes. It is ssoxy-webtools' alone (`ssoxy/profiles/<browser>-webtools`
  in your local app data folder), apart from the one `ssoxy-devtools` uses; with
  `SSOXY_USER_DATA_DIR` set, both tools use the one folder it names. Nothing shows on screen. It
  is an automated browser and ssoxy does not hide that, so some sites (Google, DuckDuckGo) answer
  it with a captcha.
- **Your running browser**, your everyday profile, in background tabs that close once read.
  Sites work here as they do for you. Two ways in, tried in this order:
  - the [ssoxy browser extension](../README.md), for the sites you allowed in it: nothing to click;
  - DevTools: turn on remote debugging once at `chrome://inspect/#remote-debugging` (`edge://`,
    `brave://`, ...); then your browser asks you to click Allow once each time the server starts.

A site marked `"browser": "user"` (Google, DuckDuckGo, Google Shopping, Magazine Luiza, Casas
Bahia) always loads in your browser. Any other site loads in ssoxy's profile first; if that one
gets a captcha or a sign-in page, or fails, the same page loads in your browser, and ssoxy
remembers it (in `webtools/browsers.json` under ssoxy's data folder) so the next request goes
straight there. If such a site then fails in your browser or is turned away there, ssoxy's
profile gets a try too. A site with no session to bring stays in ssoxy's profile: Google Hotels
(www.google.com shares your session only with `/search`) reports a captcha as it is, and the page
doesn't move to your browser.

Only the sites in the catalog load with your session, in your browser or with your cookies copied
into ssoxy's profile: each site's own host, or the hosts its `session` key lists, and on those
only the paths its `session_paths` key lists when it has one (Google's, Bing's and Google
Shopping's `/search`). Any other page loads in a private browser context with no cookies, like a
private window, so a page an agent picks can't read what you see signed in. With
`--devtools running`, and for a site marked `"browser": "user"`, that private context is in your
browser when ssoxy reaches it over DevTools; otherwise it is in ssoxy's own, and the answer says
so.

`session_paths` hold per host, across every site file: on a host where any site lists them, only
the union of the paths they list gets your session, and a site there without a list adds none. So a site
of your own on Google's host, such as Maps at `https://www.google.com/maps/search/{query}`, loads
without your session until its file says `"session_paths": ["/maps"]`.

A site's own redirect links, such as Google's `/goto` results and Bing's `/ck/a`, could forward
to any site, so they never load with your session: ssoxy goes straight to the target when the
link carries it, and otherwise loads the link in a private context and lets the redirect follow
there. Any other redirect or script navigation that leaves the site's hosts is stopped before
the request goes out, and the target loads in a private context. The extension can't stop that
in time: your browser follows a redirect before the extension sees it. It watches the tab from
the moment it opens and closes it unread as soon as it leaves the site's hosts, but by then the
target of a redirect the site's definition doesn't list got the page request with your cookies
for it, and possibly the first requests of its page. ssoxy then loads the page in a private
context.

To let more hosts use your session, list them in ssoxy's config file:

```jsonc
{
  "webtools": {
    // Hosts besides the catalog's that may load with your session: exact or *.example.org,
    // as a URL writes them, never a wildcard on a public suffix such as *.com.br.
    "allow": ["intranet.example.org", "*.example.com"],
    // The language ssoxy's own browser asks sites for. Default: the system's.
    "lang": "pt-BR"
  }
}
```

`"*"` lets every host load with your session and turns the private context off: any page an
agent opens could then read what you see signed in. An agent can't change the list. When a host
outside it sends ssoxy to a sign-in or consent page and your MCP host can ask you questions (form
elicitation), ssoxy asks you whether that host may load with your session: **Allow once** (this
tool call), **Always allow** (ssoxy adds it to `allow` in your config file, keeping its comments
and layout, and uses it at once) or **No** (not asked again until ssoxy-webtools restarts). Only
your answer in the host counts, never anything the agent passes. Other hosts tell the agent to ask
you, and so does HTTP 401; a bare 403 from an API host doesn't.

When your browser isn't reachable, or you closed or denied its Allow dialog, ssoxy doesn't ask
again for ten minutes: one dialog at a time, and every tool call waiting on it shares your answer.
While it waits for you, a tool call tells an MCP host that asked for progress every ten seconds.
The error says what keeps your browser away, by the method in your ssoxy config: with
`extension`, why the extension doesn't answer (the browser is closed, say), never how to turn
remote debugging on; with the others, how to turn it on or install the extension. A page that
loads without your session in your browser opens in a private tab, which only DevTools opens:
with `extension` and remote debugging off, the error names the site that needed it, and the
agent goes elsewhere. Searches leave out the engines and stores that need your browser unless
the agent names them, and list each one left out under `skipped` with the reason.

When another ssoxy-webtools, or `ssoxy-webtools login`, already has ssoxy's profile open, ssoxy
starts its browser on a temporary profile for this run, deletes it on exit, and
says so once in a tool answer.

`--devtools dedicated` uses only ssoxy's profile and `--devtools running` only your browser.

### Signed-in sites

Some sites show their content only to a signed-in visitor: Mercado Livre sends every browser
without its session to a sign-in page. If your ssoxy config uses the `extension` method, ssoxy
copies your cookies for that site from your browser into its own profile the first time it hits
the wall, and tries again. Otherwise the page loads in your browser, as above.

When the wall, a captcha or a consent page is still there in ssoxy's own profile, the MCP server
shows you that profile in a window at the page, for you to answer it
([ADR 0021](adr/0021-sign-in-while-serving.md)):

- An MCP host that opens links for servers (URL elicitation, MCP 2025-11-25) shows you a link to a
  page that ssoxy serves on `127.0.0.1`. Opening it opens the window. Once you're through, the
  host hears so and can run the tool call again.
- Any other host: ssoxy opens the window at once, with a desktop notification, and the agent hears
  that a window is open on your desktop.

The window closes by itself once the site shows its own page again, or when you close it, and in
10 minutes at the most. Pages for ssoxy's profile wait for it meanwhile, then load without a window
again, on the same profile; pages in your own browser don't wait. One window shows at a time: a
second site's opens once you're done with the first, and each message says which comes first. If
you close a window that opened by itself without getting through, ssoxy opens none for that site
for 10 minutes.

Without an MCP server running, sign ssoxy's profile in by hand:

```sh
ssoxy-webtools login https://www.mercadolivre.com.br
```

It opens ssoxy-webtools' own profile in a window. Sign in, then close the window. A running
ssoxy-webtools (an MCP server) holds that profile until 5 minutes after its last page, and `login`
can't open it until then: it says which process holds it instead of opening a window.

## When a site says no

ssoxy never solves or works around a captcha, and never answers a sign-in or consent page for
you. When a site shows one, or asks it to slow down, the tool's answer is an error (`isError`)
that says which, and what to do: try another source, wait, or ask you to sign in.

Every failure is the same object, in `structuredContent` (each tool's output schema describes
it) and as the same JSON in the text: a failed call answers `{"error": {...}}`, and each store
of `search_products` and each action of `list_actions` has its own `error`.

| Field | What it holds |
|-------|---------------|
| `code` | What kind, to branch on: `captcha`, `sign_in`, `consent`, `rate_limited`, `http_status`, `unfinished`, `not_allowed`, `browser_unreachable`, `wrong_tool`, `invalid_input`, `not_found`, `unsupported` or `other`. |
| `site` | The host that failed. |
| `message` | What happened, in each browser that tried. |
| `status` | The HTTP status, with `http_status`. |
| `retry_after_s` | How long to leave the site alone: 300 after a captcha, 60 after a rate limit or a site-side 5xx, 10 after a page that didn't finish. |
| `agent` | What the agent can do now, said once even when both browsers failed: usually another source to try, and for `wrong_tool` the exact call to make. |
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

As an MCP server, ssoxy-webtools writes one line on stderr for each browser a page tried: `loaded`,
or the failure's code and message, such as `ssoxy-webtools: lista.mercadolivre.com.br in ssoxy's
own profile: sign_in: …`. A page that falls back to your browser writes a line for each. Your MCP
host keeps them in the server's log: MCPProxy in `server-<name>.log` (`mcpproxy upstream logs
<name>`), Claude Code in its MCP logs. The commands below don't write them.

To see what ssoxy judged when a refusal looks wrong, set `SSOXY_WEBTOOLS_DUMP` to a folder. Each
page that ends refused, or without what the tool looked for, is written there as it was read:
`<time>-<n>-<host>.html` with its HTML, and a `.json` beside it with the URL, title, HTTP status,
the browser that loaded it (`dedicated` or `user`), whether the site's reader found anything,
the characters of main or article text the captcha test counted, and the refusal. A page from a
signed-in session holds what that session shows you: keep the folder to yourself, and delete it
when done.

## From the shell

The same tools are commands, printing Markdown, or with `--json` the JSON the MCP tool returns:

```sh
ssoxy-webtools search "melhor air fryer 2026"
ssoxy-webtools fetch https://en.wikipedia.org/wiki/Rust_(programming_language) --max-length 5000
ssoxy-webtools site en.wikipedia.org "html to markdown"
ssoxy-webtools shop "ssd nvme 1tb" --store amazon --store aliexpress --by-price
ssoxy-webtools stay "Belo Horizonte" --checkin 2026-12-30 --checkout 2027-01-02 --by-price
ssoxy-webtools cashback "Magazine Luiza"
```

## Act for the user

An action is one thing ssoxy can do for you on one site, written as data in the site's catalog
entry. Built in: claim the free games on Epic, GOG and Luna (Prime Gaming), turn on
Méliuz cashback at a store, activate Mercado Livre's coupons, and spin IndieGala's daily
Wheel of Fortune. Why it works this way is in
[ADR 0019](adr/0019-agent-actions.md).

The agent finds what it can do with `list_actions`, then asks for a run with `run_action`. ssoxy
reads the page again, and you confirm the run yourself, seeing every value the agent passed:

1. in a form from your MCP host, when it supports elicitation;
2. else in ssoxy's dialog;
3. else the tool refuses and tells the agent that you have to confirm. For MCPProxy, add
   `"client_features": ["elicitation"]`, or run the action yourself from a terminal.

The agent can't confirm for you through MCP. An agent that has a shell runs as you, though, and
could run `ssoxy-webtools actions run` and answer its prompt: give such an agent only what you
would do yourself. The confirmation starts with the sites the action acts on and the browser
it runs in, and says so when the action isn't built in but added by you, with the file it came
from.

An action clicks and reads pages; it never types. ssoxy stops at a payment page, a captcha, a
sign-in page and a card field, and hands that page to you. It refuses a click on a button that
reads like a purchase ("Buy", "Place order", "Rent HD R$ 14,90", "Pague com Pix"), unless the
action is built in and its page's order total, as the recipe marks it, reads zero. A built-in
action never pays. An action you added gets no such promise: the purchase check is a list of
words and prices that a page can word around, so the action can click any button on its sites,
including one that pays with a saved card. The confirmation of each run says so. When it's a
captcha or a sign-in in your own browser, it waits for you there as for [a site that says
no](#when-a-site-says-no), then carries on with the items you confirmed, if you left the tab
on that site. Actions run in your own browser, where you are signed in, when ssoxy can drive it
over DevTools, else in ssoxy's profile; `--devtools` and the site's `browser` key override
that. In ssoxy's profile, a sign-in it meets tells you to run `ssoxy-webtools login <site>`.
ssoxy connects to that browser before it asks you. Before each page load and click, and after
each item, a line goes to `webtools/actions.jsonl` under ssoxy's data folder. Cancelling the
tool call stops the run where it is and closes the tab; the stopped item counts toward the
action's daily limit, and the ones not started don't.

Méliuz's action runs only in your own browser: it activates cashback and opens the store in a
tab there, which ssoxy leaves open for you. Finish your purchase in that tab.

From the shell, `run` asks you to type `yes`:

```sh
ssoxy-webtools actions list
ssoxy-webtools actions list meliuz --param store=cupom-magazine-luiza
ssoxy-webtools actions run gog claim_free_games
ssoxy-webtools actions run meliuz activate_cashback --param store=cupom-magazine-luiza
```

`ssoxy-webtools actions check` reads every action that takes no params and sends a desktop
notification when one has something new to do. It changes nothing. Run it from cron, Task
Scheduler or your agent host's scheduled tasks. It reads in ssoxy's own profile only, so it
never shows your browser's "Allow remote debugging?" dialog while you're away.

## Add a site

Your sites go in the `sites` folder next to [ssoxy's config file](../README.md#configuration), one
`.jsonc` file per site, read in file-name order. They use the format of the
[built-in sites](../crates/webtools/sites/), which are the best examples. A definition with the
`id` of a built-in one replaces it.

To add a definition someone shared, give its path or https URL (at most 256 KiB). ssoxy checks
it, shows which hosts will load with your signed-in session, which hosts its actions act on
when it has any, the marks it adds for [pages that need you](#pages-that-need-you) and what a
built-in site it replaces had that it drops (its `session_paths`, `redirects` and actions), and
asks before saving it in the folder. An action's list loads its sites with your session without
asking you, and what the list picks from the page goes to your agent; in ssoxy's own profile,
your cookies for those sites are copied there first. An action from such a file can click any
button on its sites, including one that pays with a saved card (`--yes`
skips the question; without a terminal to ask in, it's required):

```sh
ssoxy-webtools add https://raw.githubusercontent.com/felipecrs/ssoxy/master/crates/webtools/sites/bing.jsonc
```

A site file looks like this:

```jsonc
{
  "sites": [
    {
      "id": "mystore",
      "name": "My Store",
      "kind": "shop",
      "url": "https://www.mystore.example/busca/{query:slug}",
      // Products the page describes with schema.org; fields default to the usual ones.
      "items": { "schema": "Product" }
    },
    {
      "id": "docsrs",
      "name": "Docs.rs",
      "kind": "site",
      "url": "https://docs.rs/releases/search?query={query}",
      "wait": ".recent-releases-container",
      "items": "a.release",
      "fields": {
        "title": ".name",
        "url": { "attr": "href" },
        "snippet": ".description"
      }
    }
  ]
}
```

| Key | Meaning |
|-----|---------|
| `id`, `name` | What the tools' `engine`, `stores` and `site` arguments call it (lowercase ASCII letters, digits, `_` and `-`), and its usual name (each at most 64 characters; `add` shows both). |
| `kind` | `search` (for `search`), `shop` (`search_products`), `stay` (`search_stays`), `cashback` or `site` (`search_site`). |
| `url` | The results page. `{query}` is the query URL-encoded; `{query:slug}` its words in lowercase joined by dashes, accents kept (`cafeteira-el%C3%A9trica`); `{query:ascii-slug}` the same without accents (`cafeteira-eletrica`). A `stay`'s also has the trip: `{checkin}` and `{checkout}`, which it needs, as `2026-12-30`, or in the format after a colon, where `yyyy`, `mm` and `dd` are the year, month and day (`{checkin:dd/mm/yyyy}` is `30%2F12%2F2026`); and `{adults}`. |
| `paging` | `{ "param", "first", "step" }`: the query parameter for later pages, its first value (0) and how much it grows per page (10). Without it, the site has one results page. |
| `wait` | A CSS selector that matches once results are on the page. |
| `scroll` | Screens to scroll first, for pages that load more as they scroll. |
| `items` | Each result: a CSS selector; `{ "schema": "Product" }` for schema.org items; or `{ "script": pattern, "path": "results" }` for the entries of a list in data one of the page's scripts holds, which its scripts then draw. The `pattern` (a regular expression, counted with the `matches`) matches just before the data, such as `app\.init\(`: the data (a `{` or `[`) follows the match, spaces aside, or a quoted string right after it holds the data as text from its first `{` or `[`. Each match reads one value, up to where its brackets close. Every match is tried, and a list with entries wins over an empty one; reading stops after 8 MB of script over every match on a page, and ssoxy then says the page was too long to read rather than that it found nothing. The data may be written as JavaScript: an unquoted key, a name or a number such as `200`, reads as that key, any other bare name (`undefined`, `NaN`, `-Infinity`, a variable) or `@12` reference reads as `null`, and `.5`, `5.` and `+1` read as numbers. Strings in single quotes, escapes JSON lacks (`\x41`, `\'`), hex numbers (`0x1F`), BigInts (`1n`), `5.e3`, `1_000`, `- Infinity` with a space, sums (`1+2`), calls such as `new Date()`, comments and trailing commas don't read, and one of them anywhere in the value leaves the page without its data. A number key keeps its spelling: `{1e3: 1}` reads as key `1e3`, where JavaScript has `1000`. Such data is in the page as soon as it loads, so it needs no `wait`, and a tab in the background reads it before drawing. A page without it, or without a list at `path`, may not have finished loading, and ssoxy says so; only an empty list there is an empty result. |
| `fields` | How to read each field of a result (below). |
| `page` | Fields of the whole page, such as the store a cashback page is about. With `items` from a script's data, they read that data (paths from its top, such as `results.paging.total`); else the page's elements. A `shop`'s `related`, when it finds a value, says the store found nothing for the query: its products come marked `related`, and its `found` count leaves them out. A product whose title holds every word of the query (case and accents aside) is a match all the same. |
| `browser` | `auto` (default), `dedicated`, or `user` for sites that turn automated browsers away. |
| `session` | The hosts that load with your session for this site: `www.example.com` or `*.example.com` (the domain and its subdomains), written as a URL writes them: a name (`wiki`, `xn--caf-dma.com.br` for `café.com.br`), an IPv4 address or `[::1]`. A port or another spelling (capitals) is refused with the right form; so is an empty label (a trailing dot) or a wildcard on an IP address or a public suffix (`*.com.br`). Default: the `url`'s host. |
| `session_paths` | The only paths on those hosts that load with your session (`["/search"]`): each starts with `/` and holds only URL path characters (ASCII letters, digits, `-._~!$&'()*+,;=:@/`, and `%` escapes for anything else), and slashes alone (`"/"`) are refused: leave the key out for every path. Matched from the start as whole segments, exactly as written, and joined with the other sites' on the same host (above). Any other path loads without it. Default: every path, while no site on the host lists any. |
| `redirects` | Paths of the site's own redirect links (`["/goto", "/url"]`), written as `session_paths` are, matched as whole segments after decoding escaped letters and digits (`/%67oto` is `/goto`). A URL on one goes to the target an `unwrap` rule reads from it, or else loads without your session. |
| `currency`, `decimal` | For a `shop` or a `stay`: its prices' currency as an ISO 4217 code (`BRL`) and the separator before their decimals (`,`), where the price text alone doesn't tell. JSON items write numbers as JSON does (`261.81`), whatever these say. |
| `thousands` | For a `shop` or a `stay` whose prices group thousands with a space (`1 099,00 €`, no-break and narrow spaces too): `" "`; with an apostrophe (`CHF 1'099.00`, `’` too): `"'"`. Without it, a space ends a number. |
| `units` | Count suffixes and what they multiply by, such as `{ "mil": 1000 }` for `5,9 mil vendidos`. |
| `adults` | For a `stay` whose `url` has no `{adults}`: how many adults its prices are for (Google Hotels: 2). An agent that names another number is told the prices are for this one. |
| `default` | `false` to search it only when named. |
| `stores` | For a `cashback` site: its names for the catalog's stores, by their id (`{ "amazon": "Amazon" }`), so `cashback` takes a store's id as well as its name. A store's id that isn't listed takes the store's `name`. |
| `product` | For a `shop` whose product pages say nothing in schema.org: `{ "paths", "fields", "drop" }`. `paths` are path segments that mark a product page anywhere in its path (`["/dp"]` matches `/Some-Name/dp/B0B2K9M1G4`); `fields` read the page's one product, as result fields read a result, under the whole page (its `url` defaults to the page's); `drop` lists CSS selectors of what `fetch` leaves out of the page's text, such as a box its scripts show. |
| `actions` | What ssoxy can do for you on the site (above). A site can have only `actions`, without `kind`, `url` and `items`. The format is in [ADR 0019](adr/0019-agent-actions.md#recipes-are-data-in-the-site-catalog); the built-in ones are examples. |

The fields each kind reads: `search` and `site` read `title`, `url` and `snippet` (extra fields
come along); `shop` reads `title`, `url`, `price`, `list_price`, `original_price`, `currency`,
`availability`, `seller`, `brand`, `rating`, `reviews`, `sold`, `shipping`, `installments`,
`sponsored` and `id`; `stay` reads `title`, `url`, `price` (a night), `total`, `nights` (the
nights the site priced, checked against the trip's), `currency`, `provider`, `stars`, `rating`,
`reviews`, `sponsored` and `id`; `cashback` reads `program` and `rate` per row and `store` from
`page`. A price of 0 is no price: an unavailable listing shows that, so the product comes without
one. `id` is the store's own id for a listing, which the results leave out: products with the same
`id` (or else URL) are one, and an ad for a listing the results also show on their own gives way to
that listing, unsponsored, where the listing is: an ad's place on the page is paid for.

A store that shows two prices now, one paid at once by PIX and one by card or in installments,
gets both: `price` reads the lower (the PIX price) and `list_price` the other. When a definition
reads them the other way round, the lower one is still the `price`, and that is the one
`search_products` sorts by. `original_price` is the struck-through price before a discount; one
at or below the card price is the card price itself (Amazon strikes it through beside a PIX
price), and is left out.

A `price`, `list_price` or `original_price` text may hold more than one amount: the first one
wins, read next to its currency sign (`R$ 199,90 R$ 149,90` is 199,90; `2,49 € 1 kg = 4,98 €` is
2,49). With a number on each side of the sign, the one in cents wins (`4,99 € 100 g` is 4,99).
When the price is another, pick it with `matches`. A space ends a number unless the site sets
`thousands`: then `1 099,00 €` is 1.099,00, and so is a count right before a price
(`Kit 2 199,00 €` reads 2.199,00).

A field is a CSS selector under the result (`.` is the result itself), a path on JSON items
(`offers.price`), an object with the keys below, or a list of these, where the first that finds a
value wins.

| Rule key | Meaning |
|----------|---------|
| `select` | CSS selector; every match is tried in order. |
| `closest` | Move up to the nearest ancestor matching this first. |
| `attr` | Read this attribute instead of the text. |
| `matches` | A regular expression the value must match; its first group, if any, is the value. A site file holds at most 64, each with at most 4 groups and compiling to at most 256 KiB (a file of the largest takes about 25 MB); ASCII classes such as `(?-u:\w)` are far smaller than Unicode `\w`. |
| `template` | Build the value: `{@attr}` an attribute, `{query}` the query, `{selector}` that element's text; on JSON items, `{path}` the value there. |
| `path` | A path into a JSON item, its steps joined by `.`: a step on a list takes the first entry that has it, and `image[2]` is the third entry of `image`. |
| `words`, `leaves` | Join separate elements' text with spaces; only elements with no children. |
| `unwrap` | For URLs: the query parameter (or a list of them, tried in order) that holds a redirect's target, such as `"u"` in `/l?u=https%3A%2F%2F...`. For an encoded target, an object: `{ "param": "u", "decode": "base64", "skip": 2 }` drops two characters, then decodes base64url. |
| `strip_query` | For URLs: drop the query, such as tracking parameters. |
| `strip_params` | For URLs: drop these query parameters, such as `["srsltid"]`, and keep the rest. |
| `prefix`, `suffix` | Text put before and after the value once `matches` has cut it, such as a site's address before an id and `.html` after it. |

ssoxy checks the file when it starts: an unknown key, a bad selector (also inside a template's
braces), a bad regular expression or an empty mark is an error that names the site.

### Pages that need you

How ssoxy tells a captcha, a sign-in or a consent page from results is data too:
[challenges.jsonc](../crates/webtools/sites/challenges.jsonc) holds the marks every site shares,
and a site's file can add its own next to its `sites`:

```jsonc
{
  "sites": [ /* ... */ ],
  "challenges": {
    "captcha": { "paths": ["/sorry/"], "html": ["my-captcha-widget"] },
    "signin": { "paths": ["account-verification"] }
  }
}
```

Each of `captcha`, `signin` and `consent` takes `hosts` (the host starts with one), `paths` (the
path holds one as whole segments: `/login` matches `/en/login`, not `/login-help`), `html` (the
page's HTML contains one) and `titles` (its title, in lowercase, contains one). A captcha's
`html` mark inside a form, or in the script or stylesheet that loads it, doesn't count on a page
whose main or article content stands on its own, such as an article with a reCAPTCHA or
Turnstile on its comment form. Nor does one anywhere on a page whose main or article content
runs past 2,000 characters (spaces aside), which a check's page never says. ssoxy checks that
on the whole page, also while it waits for you to answer one. Write a widget's class with what follows it
(`g-recaptcha"`, `g-recaptcha `), so the hidden `g-recaptcha-response` field an invisible check
leaves on ordinary pages doesn't match. A refusal names the mark that told it and how much main
or article text stood beside it, such as `by its HTML "g-recaptcha\"" beside 0 characters of main
or article text`.

With no definition at all, `search_site` still works on any site that publishes an OpenSearch
description (its home page links one), and `fetch` reads schema.org products from any page, and a
store's product page through its definition's `product`.
