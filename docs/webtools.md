# Web tools for agents: ssoxy-webtools

`ssoxy-webtools` gives an agent tools that load pages in a real browser. It needs no API key
and no sign-up. Why it works the way it does, with the measurements, is in
[ADR 0017](adr/0017-web-tools.md).

| Tool | What it does |
|------|--------------|
| `search` | Google, Bing or DuckDuckGo results: title, URL, snippet. Without `engine`, the first engine that answers. |
| `fetch` | A page as Markdown, its main content when it has an article, in parts of `max_length` characters (10,000 by default; `start_index` reads on). Products described on the page (schema.org) come with it. |
| `search_site` | One website's own search: a site you defined, or any domain that offers an OpenSearch description, such as Wikipedia or GitHub. |
| `search_products` | Mercado Livre, Amazon Brazil, AliExpress and Google Shopping side by side, five per store: title, price, store, URL, rating, reviews. `detail: full` adds seller, units sold, shipping and installments. |
| `cashback` | What each cashback site and points program pays at a store in Brazil, from CompareMania. |
| `list_actions`, `run_action` | Act for you on a site, such as claiming a free game, once you confirm it: see [Act for the user](#act-for-the-user). |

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

## Which browser loads the pages

There are two, and by default (`--devtools auto`) ssoxy picks one per site:

- **ssoxy's own profile** of your browser, started without a window on the first request and
  closed after five idle minutes. Nothing shows on screen. It is an automated browser and ssoxy
  does not hide that, so some sites (Google, DuckDuckGo) answer it with a captcha.
- **Your running browser**, your everyday profile, in background tabs that close once read.
  Sites work here as they do for you. Two ways in, tried in this order:
  - the [ssoxy browser extension](../README.md), for the sites you allowed in it: nothing to click;
  - DevTools: turn on remote debugging once at `chrome://inspect/#remote-debugging` (`edge://`,
    `brave://`, ...); then your browser asks you to click Allow once each time the server starts.

A site marked `"browser": "user"` (Google, DuckDuckGo, Google Shopping) always loads in your
browser. Any other site loads in ssoxy's profile first; if that one gets a captcha or a sign-in
page, the same page loads in your browser, and ssoxy remembers it (in `webtools/browsers.json`
under ssoxy's data folder) so the next request goes straight there. When your browser isn't
reachable, the error says how to turn remote debugging on, and searches leave out the sites that
need it unless the agent names them.

`--devtools dedicated` uses only ssoxy's profile and `--devtools running` only your browser.

### Signed-in sites

Some sites show their content only to a signed-in visitor: Mercado Livre sends every browser
without its session to a sign-in page. If your ssoxy config uses the `extension` method, ssoxy
copies your cookies for that site from your browser into its own profile the first time it hits
the wall, and tries again. Otherwise the page loads in your browser, as above. To sign ssoxy's
profile in by hand instead:

```sh
ssoxy-webtools login https://www.mercadolivre.com.br
```

It opens the profile in a window. Sign in, then close the window.

## When a site says no

ssoxy never solves or works around a captcha, and never answers a sign-in or consent page for
you. When a site shows one, or asks it to slow down, the tool's answer is an error (`isError`)
that says which, and what to do: try another engine or store, wait a few minutes, or ask you to
sign in. A product search reports each store's outcome on its own, so one store's refusal doesn't
hide the others' products.

When the page needs you (a captcha, a sign-in or a consent page), ssoxy also tells you once per
site: a line on stderr and a desktop notification (`--notify never` turns those off). When the
page showed in your own browser, and your MCP host can open links for you (URL elicitation), the
host asks you to open it; answer it there and accept, and the tool tries again. Elsewhere,
`--show-challenges` opens it in a tab of your browser instead. Nothing opens otherwise.

ssoxy loads at most one page per site every 1.5 seconds, four tabs at a time: a person's pace,
for one person's use. Respect each site's terms; this is not a crawler.

## From the shell

The same tools are commands, printing Markdown, or with `--json` the JSON the MCP tool returns:

```sh
ssoxy-webtools search "melhor air fryer 2026"
ssoxy-webtools fetch https://en.wikipedia.org/wiki/Rust_(programming_language) --max-length 5000
ssoxy-webtools site en.wikipedia.org "html to markdown"
ssoxy-webtools shop "ssd nvme 1tb" --store amazon --store aliexpress --by-price
ssoxy-webtools cashback "Magazine Luiza"
```

## Act for the user

An action is one thing ssoxy can do for you on one site, written as data in the site's catalog
entry. Built in: claim the free games on Epic, GOG, IndieGala and Luna (Prime Gaming), and turn on
Méliuz cashback at a store. Why it works this way is in
[ADR 0019](adr/0019-agent-actions.md).

The agent finds what it can do with `list_actions`, then asks for a run with `run_action`. ssoxy
reads the page again, and you confirm the run yourself, seeing every value the agent passed:

1. in a form from your MCP host, when it supports elicitation;
2. else in ssoxy's dialog;
3. else the tool refuses and says how to confirm. For MCPProxy, add
   `"client_features": ["elicitation"]`, or run the action from a terminal.

The agent can't confirm for you. ssoxy stops before paying, at a captcha, at a sign-in page and
at any password, code, PIN or card field, and hands that page to you as it does for
[a site that says no](#when-a-site-says-no). Actions run in your own browser, where you are
signed in, when it is reachable, else in ssoxy's profile; `--devtools` and the site's `browser`
key override that. Each item ssoxy acts on goes to
`webtools/actions.jsonl` under ssoxy's data folder.

From the shell, `run` asks you to type `yes` (a pipe can't answer for you):

```sh
ssoxy-webtools actions list
ssoxy-webtools actions list meliuz --param store=cupom-magazine-luiza
ssoxy-webtools actions run gog claim_free_games
ssoxy-webtools actions run meliuz activate_cashback --param store=cupom-magazine-luiza
```

`ssoxy-webtools actions check` reads every action that takes no params and sends a desktop
notification when one has something new to do. It changes nothing. Run it from cron, Task
Scheduler or your agent host's scheduled tasks.

## Add a site

Your sites go in the `sites` folder next to [ssoxy's config file](../README.md#configuration), one
`.jsonc` file per site, read in file-name order. They use the format of the
[built-in sites](../crates/webtools/sites/), which are the best examples. A definition with the
`id` of a built-in one replaces it.

To add a definition someone shared, give its path or https URL. ssoxy checks it, saves it in the
folder and prints which hosts it will load:

```sh
ssoxy-webtools add https://raw.githubusercontent.com/felipecrs/ssoxy/master/crates/webtools/sites/bing.jsonc
```

A site file looks like this:

```jsonc
{
  "sites": [
    {
      "id": "kabum",
      "name": "KaBuM!",
      "kind": "shop",
      "url": "https://www.kabum.com.br/busca/{query:slug}",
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
| `id`, `name` | What the tools' `engine`, `stores` and `site` arguments call it, and its usual name. |
| `kind` | `search` (for `search`), `shop` (`search_products`), `cashback` or `site` (`search_site`). |
| `url` | The results page. `{query}` is the query URL-encoded; `{query:slug}` its words in lowercase ASCII joined by dashes. |
| `paging` | `{ "param", "first", "step" }`: the query parameter for later pages, its first value (0) and how much it grows per page (10). |
| `wait` | A CSS selector that matches once results are on the page. |
| `scroll` | Screens to scroll first, for pages that load more as they scroll. |
| `items` | Each result: a CSS selector, `{ "schema": "Product" }` for schema.org items, or `{ "state": "window.__NEXT_DATA__.props.items" }` for the page's own app state. |
| `fields` | How to read each field of a result (below). |
| `page` | Fields of the whole page, such as the store a cashback page is about. |
| `browser` | `auto` (default), `dedicated`, or `user` for sites that turn automated browsers away. |
| `default` | `false` to search it only when named. |
| `actions` | What ssoxy can do for you on the site (above). A site can have only `actions`, without `kind`, `url` and `items`. The format is in [ADR 0019](adr/0019-agent-actions.md#recipes-are-data-in-the-site-catalog); the built-in ones are examples. |

The fields each kind reads: `search` and `site` read `title`, `url` and `snippet` (extra fields
come along); `shop` reads `title`, `url`, `price`, `original_price`, `currency`, `seller`,
`rating`, `reviews`, `sold`, `shipping`, `installments` and `sponsored`; `cashback` reads
`program` and `rate` per row and `store` from `page`.

A field is a CSS selector under the result (`.` is the result itself), a path on JSON items
(`offers.price`), an object with the keys below, or a list of these, where the first that finds a
value wins.

| Rule key | Meaning |
|----------|---------|
| `select` | CSS selector; every match is tried in order. |
| `closest` | Move up to the nearest ancestor matching this first. |
| `attr` | Read this attribute instead of the text. |
| `matches` | A regular expression the value must match; its first group, if any, is the value. |
| `template` | Build the value: `{@attr}` an attribute, `{query}` the query, `{selector}` that element's text. |
| `path` | A path into a JSON item. |
| `words`, `leaves` | Join separate elements' text with spaces; only elements with no children. |
| `unwrap`, `resolve`, `strip_query` | For URLs: take a redirect's target from its query, ask the site where its redirect leads, drop a tracking query. |

ssoxy checks the file when it starts: an unknown key, a bad selector, a bad regular expression or
a state path that isn't a plain path is an error that names the site. A state path is only ever a
path, never code run in the page.

With no definition at all, `search_site` still works on any site that publishes an OpenSearch
description (its home page links one), and `fetch` reads schema.org products from any page.
