# Web tools for agents: ssoxy-webtools

`ssoxy-webtools` gives an agent four tools that load pages in a real browser: web search, a page
as Markdown, product search across stores, and cashback rates. It needs no API key and no sign-up.
Why it works the way it does, with the measurements, is in
[ADR 0017](adr/0017-web-tools.md).

| Tool | What it does |
|------|--------------|
| `search` | Google, Bing or DuckDuckGo results: title, URL, snippet. Without `engine`, the first engine that answers. |
| `fetch` | A page as Markdown, its main content when it has an article, in parts of `max_length` characters (`start_index` reads on). |
| `search_products` | Mercado Livre, Amazon Brazil, AliExpress and Google Shopping side by side: price, store, URL, rating, reviews, units sold, shipping, installments. |
| `cashback` | What each cashback site and points program pays at a store in Brazil, from CompareMania. |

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

- `--devtools dedicated`, the default: ssoxy's own profile of your browser, started without a
  window on the first request and closed after five idle minutes. Nothing shows on screen. It is
  an automated browser and ssoxy does not hide that, so Google, Google Shopping and DuckDuckGo
  answer it with a captcha. Searches and product searches leave Google and Google Shopping out
  unless the agent names them.
- `--devtools running`: your running browser and everyday profile, in background tabs that close
  when read. Google works here as it does for you. Turn on remote debugging once at
  `chrome://inspect/#remote-debugging` (`edge://`, `brave://`, ...), then click Allow in the
  browser's "Allow remote debugging?" dialog once each time the server starts.

To sign in to a site for the dedicated profile, such as Mercado Livre, whose listings need a
signed-in visitor:

```sh
ssoxy-webtools login https://www.mercadolivre.com.br
```

It opens the profile in a window. Sign in, then close the window.

## When a site says no

ssoxy never solves a captcha. When a site shows one, a sign-in page, a consent page or a rate
limit, the tool's answer is an error (`isError`) that says which, and what to do: try another
engine or store, wait a few minutes, or ask the user to sign in. A product search reports each
store's outcome on its own, so one store's refusal doesn't hide the others' products.

ssoxy loads at most one page per site every 1.5 seconds, four tabs at a time: a person's pace, for
one person's use. Respect each site's terms; this is not a crawler.

## From the shell

The same tools are commands, printing Markdown, or with `--json` the JSON the MCP tool returns:

```sh
ssoxy-webtools search "melhor air fryer 2026"
ssoxy-webtools fetch https://en.wikipedia.org/wiki/Rust_(programming_language) --max-length 5000
ssoxy-webtools shop "ssd nvme 1tb" --store amazon --store aliexpress --by-price
ssoxy-webtools cashback "Magazine Luiza"
```

## Add a store

Each store is one file in `crates/webtools/src/shop/` implementing `Store` (its search URL, what
to wait for, and how to read a results page), plus one line in `STORES`. Save a results page as a
fixture in `crates/webtools/tests/fixtures/` and test the parser against it. Search engines
(`search.rs`, `Engine`) and cashback sources (`cashback.rs`, `Source`) work the same way.
