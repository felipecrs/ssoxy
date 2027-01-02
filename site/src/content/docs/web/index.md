---
title: Web tools for agents
description: "Web search, pages as Markdown, and product, stay, flight, cashback and points promotion search for AI agents, loaded by your own browser. No API key."
sidebar:
  order: 1
---

`ssoxy mcp`, with no site, is ssoxy's MCP server: it gives an agent tools that load pages in a real
browser, and `ssoxy web` runs the same from a terminal. It needs no API key
and no sign-up. Why it works the way it does, with the measurements, is in
[ADR 0017](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0017-web-tools.md).

| Tool | What it does |
|------|--------------|
| `search` | Google, Bing or DuckDuckGo results: title, URL, snippet. Without `engine`, the first of the default engines that ssoxy can load here, passing over one whose [bot check reached you](/web/errors/#when-a-check-shows-up) in the last 30 minutes, as `skipped` says. When it fails, its error is the answer, and ssoxy tries no other engine by itself: the agent names one (`engine`) once any check on the first has been answered. |
| `fetch` | A page as Markdown, its main content when it has an article, or the text of a [PDF](/web/browsers/#pdfs), in parts of `max_length` characters (5,000 by default; `start_index` reads on). A response that is no web page (JSON, plain text) comes as its body, not as the browser or a JSON viewer extension draws it; XML comes as its body only under `extension`. Under `extension`, a response that something redrew is asked for once more, so its address is requested twice (mind one that does something each time, as taking a message off a queue does), and that needs a ssoxy extension new enough to do it. The first part also lists up to ten products described on the page (schema.org, or a store's product page as its site definition reads it), with their total when there are more. Where the page's schema.org data lists a product's variants (a `ProductGroup`, or several offers each with a name of its own), each is a product of its own with its `variant`, price, availability and URL, and up to 100 are listed; a variant with the same title as the first gives only its start. A page whose data holds only the selected variant, as AliExpress's does, lists only that one. A page read in a browser also holds what its open shadow roots show. On Amazon.com.br, AliExpress, Mercado Livre, Google and sites whose file says [`private`](/web/sites/), your account menu and delivery address are left out; `show_private` includes them. Where a component draws over text it already has, as a relative date over the full one, only that text is kept. On Amazon, AliExpress and Mercado Livre pages, and on any site whose definition says how ([`links`](/web/sites/)), the site's own links come without their tracking. A page whose main part shows no text, as a results page a background tab never drew, gets a warning, and on a site with a definition `products` lists what the page's data holds. When the page leads to another host or path (a canonical address, an ad's click counter, a removed listing's store search), its `warnings` name the page that follows. |
| `probe` | How a page can be read, as structure only: the requests it made (`fetch` and XHR, by path and query names), the shape of the JSON it carries (script tags and `__…` globals, one line a path and a type), the names of its cookies, and for each of up to 10 `selects` how many elements match and the tag and attribute names of the first. With `request`, also the shape of what that request of the page answers. Never a value. For finding where a site's data comes from: see [Find where a page's data comes from](/web/probe/). Needs the user's browser. |
| `screenshot` | A picture of a page, or of the first element a CSS `selector` matches, taken in a browser ssoxy starts without a window, with your session only where a page of a host in `allow` asks you to sign in or answers 401 or 403 (under `extension` with no `render`, `warnings` says when it has none): a PNG or a JPEG (`format`) sent as an image, or an `<svg>` element as SVG (`format: svg`), with the account menu and delivery address left blank on those same sites unless `show_private`, 1280×800 by default (`width`, `height`, 200 to 3,840), the whole page from its top with `full_page`, in a `light` or `dark` colour scheme with `theme`. About 1,400 tokens at the default size, where `fetch` costs a few hundred: for how a page looks or a chart it draws, not for reading it. See [Take a screenshot](/web/screenshot/). Needs a Chromium-based browser installed. |
| `download` | A file saved to disk by ssoxy's own request, with your session where its site is in `allow`: never a tab or a download in your browser. See [Download a file](/web/download/). |
| `search_website` | One website's own search: a site with a definition (`booking` is built in, and any you add), by its id or its domain, or any other domain that offers an OpenSearch description, such as Wikipedia or GitHub. Without a definition it returns the first 5,000 characters of the results page as text, with its `total_length`; when there is more, `next_start_index` says where to read on with `fetch` on the same `url`. On the results host of a `search_products` store or a `search` engine, or its domain (`mercadolivre.com.br`), the error names that tool's call instead; the site's other hosts, such as its help pages, are searched as any other site. |
| `search_products` | Mercado Livre, Amazon Brazil, AliExpress, KaBuM!, Magazine Luiza, Casas Bahia and Google Shopping side by side, and Shopee, OLX and Facebook Marketplace when you name them (`sources: ["shopee", "olx", "facebook_marketplace"]`), five per store (`per_source`, at least 1): title, price, store, URL, rating, reviews, availability (and the `seller`, where a store lists others' offers). A product without a price says why in `no_price` (`out_of_stock`, `price_in_cart` or `not_read`). `price` is the lowest a buyer can pay: where Amazon, KaBuM!, Magazine Luiza or Casas Bahia sell for less by PIX, that price, with the card price as `card_price`; `sort: price` sorts by it, cheapest first, in three groups: products whose title holds every word of the query, then those that lack one, then those a store marks `related`. A store's `per_source` are picked from those groups in that order, each in the store's own order, so a match further down its page isn't cut for another product. Case, accents, a plural in "s" or "es" and a space between two words ("1 TB" holds "1tb") don't count, and a decimal stays one number, so "1,5L" is not "15L". Nothing is left out. The groups read titles only: an accessory that names the product is in the first group too, and a match worded otherwise (a title that leaves out "de") comes after it. `was_price` is a price before a sale, never the card price. `detail: full` adds seller, brand, units sold, shipping and installments, as each store's results show them: Mercado Livre gives brand, units sold, shipping, and the seller on an official store's listing; Amazon units sold and shipping; AliExpress units sold, shipping and installments; KaBuM! seller, brand, free shipping and installments; Magazine Luiza seller, brand and installments; Casas Bahia installments; Shopee units sold; OLX free shipping and installments, where the seller takes OLX Pay; Google Shopping seller and installments. Shopee loads only in your browser, signed in to Shopee, and reads the whole list of results from the request its own page makes (58 to 60 on 2026-12-10), where an extension too old for that reads the few cards a background tab draws (3 to 4) and warns: a browser that isn't gets its bot check or sign-in page, which ssoxy asks you to answer and never solves, so a price comparison leaves it out unless you name it. OLX is a classifieds site, where people and shops ask their own price for used and new things, so it is searched only when named too; `sponsored` is the "Destaque" a seller pays for. Facebook Marketplace is another: it lists what is near the place your account is set to, loads only in your own browser, signed in to Facebook and with the site allowed in the extension (signed out wasn't checked), and is written for the page in Brazilian Portuguese (read on 2026-12-17). It reads the first screen of results, 23 or 24 listings: the page most likely draws more as it scrolls, which wasn't tried, and ssoxy doesn't scroll it. A search with no result comes back empty after about ten seconds. A listing given away ("Gratuito") has no `price`: its `no_price` is `not_read` and its `availability` is `Gratuito`. Facebook may limit or block an account that loads pages automatically; ssoxy reads only what your own signed-in browser shows, one page at a time. A product has no field for where a listing or an ad is, and only the deal boards say when a price was posted, so Facebook Marketplace's results leave both out. It reads each store's first results page: each store's answer says so (`pages_read`), and `more` when that page listed more than `per_source`. Pelando, Promobit and Zoom are searched when named too: the first two are Brazilian deal boards, where a result is a price someone posted on a day, with when it was `posted` (a day, or the board's words, such as "4 dias atrás"), `votes` and `availability` (`expired` once it ran out: `sort: price` puts those last, and no cashback is taken off them), and Zoom compares stores, with the lowest price each product has. `fetch` on a Zoom product page also gives `price_history`, its price over the last 40 days; the two boards show no history. |
| `search_stays` | Hotels and other places to stay in a `place` from `checkin` to `checkout` (`yyyy-mm-dd`), for `adults` (2 by default), from Google Hotels, ten per site (`per_source`, at most 50, those with a price first): name, a night's `price`, the `total`, stars, rating (out of 5), reviews, and `sponsored` for ads. Name `sources: ["google_hotels", "booking_stays"]` for Booking.com's own list beside it: its `total` adds the `taxes` it lists apart, its `price` is that total over the nights, and `provider` is Booking.com. It is searched only when named: its bot check turns ssoxy's plain request away, so under the extension it needs `www.booking.com` allowed there, and with your session its prices are the ones it shows you. `sort: price` puts the cheapest night first, and a site's `per_source` are then its cheapest rather than its first. Google takes the dates and the adults in its `ts` parameter, which ssoxy builds from the site's definition, so the list and the place pages its links open price the trip asked. `requested` is the trip asked and each site's `observed` the dates and adults its page says it priced (read from its own date box and guest picker, not from its links, which repeat what was asked); when they differ, or the page doesn't say, the site's `caveats` say so, as they do when it priced other nights than asked. The first `offers` places with a page of their own, which Booking's don't have (3 by default, 0 for none, at most 20), are also opened on it, one more page load each: they come with their `address` and `neighborhood`, an `offers` list (the five cheapest providers, each with a night's `price`, its `guests` and its `cancellation` when it is free) and `warnings` when the cheapest offer is under 70% of the median of the others' (a price like that is often not for the room the others sell), when it is priced for other guests than asked, when the page lists no offers, or when it priced another trip than asked. An ad comes without a price, which on Google isn't for the dates asked, names its `provider`, and links to Google's page of the hotel rather than the ad click; an ad for a place the results also list is that place. [ADR 0024](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0024-stays.md) has the measurements, and [ADR 0032](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0032-protobuf-in-site-data.md) why the trip goes in `ts` from the site's file. |
| `search_flights` | Flights `from` one airport `to` another (IATA codes, `CNF` to `GRU`) on `depart`, and back on `return` when given (`yyyy-mm-dd`), from Google Flights, ten per site (`per_source`): airline, the airports it flies `from` and `to`, `depart` and `arrive` times (`06:30+1` lands the next day), `duration`, `stops`, `price` for every passenger and both ways, the site's `url`, and each site's `price_level`, such as Google's "Os preços estão baixos no momento (R$ 367 mais barato que o normal para a pesquisa)". Google lists its "best" flights; when its "Menores preços" tab offers a fare below all of them, the site's `caveats` say so, since ssoxy doesn't open that tab. Only a page loaded in a browser has that fare, not one from [the quiet fetch](/web/browsers/#the-quiet-fetch) (each answer's `via.tiers` says which). On a round trip each flight is the outbound leg, priced for both ways; the return legs are not listed. `sort: price` puts the cheapest first, and a site's `per_source` are then its cheapest rather than its first, by the price before cashback: with `cashback`, a flight that is cheaper only after it can be left out. A site may take a code or city it doesn't know for another: Google read `XXQ` as a station in Budapest, so the site's `caveats` say when its flights don't leave from, or land at, the codes asked, or don't leave on the `depart` day, and when a flight's airports or day could not be read. The `return` day is not checked. A city code such as `SAO` flies from several airports, which the caveat lists. A site that lists no flights says in its `caveats` what may be why: Google shows its home page, with no search, for a code it finds no airport by. A site that prices flights in points gives `points`, `program`, `taxes` and, with a cash price too, `value_per_1000`: (price − taxes) ÷ points × 1000. Google Flights prices 1 adult, and says so in its `caveats` when the agent names `adults`. [ADR 0031](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0031-flights.md) has the measurements. |
| `cashback` | What each cashback site and points program pays at a store in Brazil, from CompareMania. Give the store's id (`mercadolivre`) or its name; one CompareMania has no page for is looked up in its list of its most popular stores, then with its punctuation gone (`Trip.com` is `tripcom`) and without a domain at the end (`Booking.com` is `Booking`). When none is found, the error names the closest stores in that list and the pages tried: CompareMania may still have a page for a store outside it. To tell whether today's rate is good, `history: true` (`--history`) adds to each program `last_30d`: the `usual` (median) and `best` it paid on the `days` of the last 30 that CompareMania has for it, from the store's rate history page, which CompareMania shows only to signed-in visitors, so it needs the `extension` method with `www.comparemania.com.br` allowed in it. That costs one more page load; when it can't be read, the offers come without it and `skipped` says why (a sign-in, a captcha), with a partial answer. |
| `search_promos` | Points promotions that still run, from CompareMania (signed in): a bonus for moving points from a bank to an airline program, points sold with a bonus or a discount, club sign-ups and upgrades. Each gives its `title`, `kind`, `from` and `to` programs, the most it pays as `bonus` (in percent: the program's rules may pay less), its last day `until`, and its page. Those past their last day are left out, give or take a day for the time zone; `program` keeps only those that name it. |
| `list_actions`, `run_action` | Act for you on a site, such as activating coupons, once you confirm it: see [Act for you](/web/actions/). |
| `<service>_<tool>` | The tools of an [API tool](/web/api-tools/) entry, such as `google-home_list_devices`: a service's own API, read with your session, only for a service whose hosts you allowed. |

## Tools for ssoxy itself

The same server says what ssoxy may do, and asks you for more
([ADR 0093](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0093-one-mcp-server.md)):

| Tool | What it does |
|------|--------------|
| `status` | The method, the connected extensions, the `allow` list, what was refused in the last day, what ssoxy sees of the computer the browser runs on (locked, display off, idle, busy, page loads under way), and, for a `url`, what would make a call about it fail and how to fix it. |
| `request_access` | Asks you to let ssoxy use your session on the hosts the agent names, up to 20 in one question: in a form from the MCP host, else in ssoxy's dialog. A yes adds them to [`allow`](/reference/configuration/#allowed-sites). Under `extension` it also opens the popup, with your browser brought to the front, and waits for you to click Allow; the popup allows up to 5 with one click, and more one by one. The agent can't grant anything, and a "no" holds until the server restarts (a decline within a second of the question is your host's own, not a "no"). It notifies you of a click to make once per host in five minutes. Public pages need none of this: [they load without the session](/web/browsers/#sites-you-havent-allowed-in-the-extension). |
| `read_log` | The [local log](/reference/log/), the latest entries, filtered by `since`, `host` and `event`. An [action](/web/actions/)'s lines come without the page's words and the values you confirmed, which `ssoxy log` shows. |

To read an API, `fetch` its address (under `cookies`, your session comes in when the API refuses
a signed-out call). To write through one, use [an API tool](/web/api-tools/),
an [action](/web/actions/), or [`ssoxy request`](/guides/request/) in a terminal.

## Prices after cashback

`search_products`, `search_stays` and `search_flights` take `cashback: true` (`--cashback` on
`ssoxy web products`, `stays` and `flights`). Each result then gets the best program that pays
back at its seller, as `cashback` reads it, and what it costs after that:

- `cashback`: the `program`, its `kind` (`cashback` or `points`), its `rate` as the cashback site
  words it, and the `amount` it pays back on this price.
- `effective_price`: the price less that `amount`. With `sort: price`, products and flights sort
  by it.

A program may pay nothing on taxes and fees
([Méliuz doesn't](https://ajuda.meliuz.com.br/hc/pt-br/articles/12289789520404-O-valor-do-cashback-est%C3%A1-errado-no-extrato)),
so where a stay's site lists them apart (`taxes`, as Booking.com's does), the `amount` is on the
night's price without them. A price that includes them without saying how much, as Google Hotels'
do, earns it on the whole price, so its `amount` may be higher than what's paid.

The seller is a product's store (or its `seller`, for a store whose catalog entry says
[`sold_by: seller`](/web/sites/), as Google Shopping's, Zoom's and the deal boards' do), a flight's `provider` or else its
airline, and each offer a stay's place page lists (`offers`) by its provider. A stay's own price
is priced only when its site names who sells it (`provider`), as Booking.com's does. Each seller costs a page load or a few on the cashback site, one
seller at a time, and a call looks up at most six, those with the most results first; `warnings`
names the sellers left out, and those the site has no page for, which get nothing.

A lookup that meets a check, a sign-in or an error stops the rest. The results are still there,
those not looked up without a `cashback`, and the answer is partial (`ok: false`, exit code 1):
the cashback site is in `skipped` with its failure, such as `needs_user` and its `reason`, as any
site left out is.

A points offer counts only for a program whose points have a value in the config's
[`points-value`](/reference/configuration/), in reais per 1,000 points: `{"Livelo": 35}` makes
"3 pt(s)" per real pay back 10.5%. `warnings` names the programs that had none.

A rate quoted as a ceiling ("até 12%", "up to 12%") is never taken off a price: a purchase may earn
far less. ssoxy takes off the best rate quoted without a ceiling, and when a ceiling is higher,
`warnings` names the program, the seller and the rate. A program's rules may still lower a rate, and
shipping is not in the price, so `effective_price` is not a quote.

Every answer says how its pages loaded, in `via` (`method`, `started_by` and `browser`), and a failure has a stable `code`: [the list](/web/errors/#error-codes).

A page writes most of what the tools return, so every value is kept short: URLs come without a user name or password and at most 2,000 characters after the host, titles on one line and at most 300 characters, summaries at most 1,000, other fields 300, and any other string 4,000. Only a page's `content` is longer, as long as `max_length` (or `search_website`'s 5,000) lets it be. Counts are capped too: a tool keeps at most 100 results, products or offers from a page. `search` lists the first 10 results of the engine's results page that its `page` names, and `fetch` the first 10 products; each says how many the page had when it lists fewer. `search_website` lists 10 results or products per `page`. It finds the site's results page that holds them by what each page before it held, which it remembers until ten minutes pass without a call using it (for up to 500 pages), and says where they stand (`Results 11–20 of 48 or more`). So a later `page` usually loads only its own site page, or none when it is among the 16 pages ssoxy keeps whole for ten minutes after reading them. A page that came back empty is read again next time. Calls that need the same page at once share one load and its result, even an error, and each waiting call tells the MCP host every ten seconds that it waits. One call reads at most five site pages it knows nothing of yet; past them it asks for the same `page` again, and the next call reads on. Results past the 100 it keeps of a site page aren't counted, and the answer says how many there were. When a site has no `paging`, or its OpenSearch template no `{startPage}`, ssoxy can't turn its pages: the tools say so, and say there are no more results past its first page instead of showing it again.

Every site it knows is a few lines of JSON, and you can add your own without writing code: see
[Add a site](/web/sites/).

## Set it up in an MCP host

```json
{
  "mcpServers": {
    "web": {
      "command": "ssoxy",
      "args": ["mcp"]
    }
  }
}
```

[Install ssoxy](/getting-started/install/) first, with mise's shims on the `PATH` your host sees
([Install the tools ssoxy runs](/guides/install-tools/)). By default the pages load in your running
browser through the ssoxy extension, so set that up once with `ssoxy setup --browser <name>`, as
in [Set up the extension](/getting-started/extension/). `--browser` picks one browser when the
extension runs in several. With `"method": "cookies"` or `"capture"` (`--method`, or `method` in
the `web` object or at the top of [ssoxy's config file](/reference/configuration/)), ssoxy starts its
own browser instead, with your session copied in: `--render` or the config's `web.render` names
it, else the config's `web.browser` or `browser` when that is Chromium-based, else the first of
Chrome, Edge, Brave, Brave Origin, Chromium and Vivaldi that is installed. Add `"--render", "brave"` to pick one;
`--browser` says where the session is, as in `"--browser", "chrome"`
([Which browser loads the pages](/web/browsers/#read-the-session-in-one-browser-and-load-the-pages-in-another)).

A running server takes up a change to the config file, or an upgrade of ssoxy, within seconds and
keeps the host's session, so you don't restart it by hand: see
[Replacing ssoxy or its config while a server runs](/concepts/how-it-works/#replacing-ssoxy-or-its-config-while-a-server-runs).

The server tells the host which tool to use when in its `instructions`, and again in each tool's
description, for hosts and proxies that don't pass the instructions on (mcpproxy's
`retrieve_tools` mode). It lists its tools in a fixed order, by name, so a host's prompt cache
holds across starts, with an icon for the server and each tool
([SEP-973](https://github.com/modelcontextprotocol/modelcontextprotocol/issues/973)).

### Prompts

The server also offers a prompt, a ready-made request you pick in your MCP host. Claude Code lists
it as the slash command `/mcp__web__compare_prices` (`web` being the server's name in your
config):

| Prompt | Arguments | What it asks the agent to do |
|--------|-----------|------------------------------|
| `compare_prices` | `product`, and optionally `stores` (store ids, separated by commas) | Search the stores by price with full detail, leave out other products and repeated listings, open each store's cheapest offer to check its price, check the cashback of the three cheapest stores, and answer with a table. |

Hosts that complete prompt arguments get the catalog's store ids for `stores`, your own stores
included. MCPProxy passes prompts on only with `"aggregate_upstream_prompts": true` in its
config, as `<server>__compare_prices` (in Claude Code, `/mcp__mcpproxy__ssoxy__compare_prices` for
a server named `ssoxy`). It doesn't pass completions on
([smart-mcp-proxy/mcpproxy-go#1970](https://github.com/smart-mcp-proxy/mcpproxy-go/issues/1970)).

### Skills

The server also serves one skill, `ssoxy-connect`, with the [MCP skills extension](https://modelcontextprotocol.io/extensions/skills/overview)
(`io.modelcontextprotocol/skills`, [SEP-2640](https://modelcontextprotocol.io/seps/2640-skills-extension)).
It walks an agent through putting ssoxy in front of another MCP server or CLI: pick `run`, `run --mcp`,
`mcp` or a shim, map `{url}`, `{token}`, `{proxy}` and `{ca}` into the tool's environment, allow the
site, print the host's config with `ssoxy mcp config`, and check that it works. Its supporting
files are the tested [recipes](/recipes/mcp-servers/) and [Install the tools ssoxy runs](/guides/install-tools/),
copied from these pages when the binary is built, so the agent copies a configuration that worked. The
[`skills/` folder](https://github.com/felipecrs/ssoxy/tree/master/skills) of the repository
holds the same files, and the server's instructions give the skill's URI,
`skill://ssoxy-connect/SKILL.md`, to hosts that don't list skills. Only `ssoxy mcp` with no site
serves it: `ssoxy run --mcp` and `ssoxy mcp <url>` pass the wrapped server's messages on untouched.
[ADR 0045](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0045-skills-over-mcp.md) says why one skill.

A host that doesn't know the extension sees four changes: a `resources` capability and the
extension's key in the server's capabilities, one entry (`SKILL.md`) in `resources/list`, and one
more sentence in the instructions. The tools and the prompt stay as they were.

Which hosts load it:

| Host | Loads it | Source |
|------|----------|--------|
| Claude Code 2.1.331 and later | Yes, in public beta. It lists it as `<server>:ssoxy-connect` (`web:ssoxy-connect` for a server named `web`). Its docs say auto mode, the default, loads it without a prompt (not confirmed here; a third-party report says each new version asks), and that in manual mode "Allow this version" lasts until the server changes the skill's files, so a release that edits a recipe asks again. Not in `claude -p`, cloud sessions or the Agent SDK. On a Team or Enterprise plan, an organization turns MCP skills on first. | [Claude Code: use skills from MCP servers](https://code.claude.com/docs/en/mcp#use-skills-from-mcp-servers) |
| MCPProxy | Yes, on by default: agents get it through `retrieve_skills` and `load_skill`, or natively on `/mcp/s/<server>`. With the default `scan` trust mode a new skill is approved after a clean scan, and a changed one waits for you, so a release that edits the skill or a recipe asks once more. | [MCPProxy: skills](https://docs.mcpproxy.app/features/skills) |
| VS Code with GitHub Copilot, OpenCode | Listed with support in the MCP project's matrix. | [MCP client matrix](https://modelcontextprotocol.io/extensions/client-matrix) |
| Claude Desktop, Cursor, other hosts | No: the matrix doesn't list them, and they ignore the extension. | [MCP client matrix](https://modelcontextprotocol.io/extensions/client-matrix) |

It has not been tried in a real host yet. ssoxy's tests drive the server with a fake host that
declares the extension and one that doesn't, and read each file back against its digest. The table
comes from the hosts' own pages as of 2026-12-10, which change, and the matrix is kept by the MCP
project, not by the hosts. Whether MCPProxy's scan approves this skill by itself is also unchecked:
its docs say a skill that tells an agent to run commands can be held for review.

## From the shell

The same tools are commands, printing Markdown, or with `--json` the [envelope](/reference/for-agents/) `{"ok", "data", "warnings"}`, whose `data` is the JSON the MCP tool returns:

```sh
ssoxy web search "melhor air fryer 2026"
ssoxy web fetch https://en.wikipedia.org/wiki/Rust_(programming_language) --max-length 5000
ssoxy web website en.wikipedia.org "html to markdown"
ssoxy web probe https://store.example/search?q=mouse --select "li.card" --request /api/search
ssoxy web catalog new "https://store.example/search?q=mouse" --query mouse --dry-run
ssoxy web products "ssd nvme 1tb" --source amazon --source aliexpress --sort price
ssoxy web stays "Belo Horizonte" --checkin 2026-12-30 --checkout 2027-01-02 --sort price
ssoxy web flights CNF GRU --depart 2027-01-15 --return 2027-01-20 --sort price
ssoxy web cashback "Magazine Luiza" --history
ssoxy web promos Smiles
```

When a search comes back empty, `ssoxy web catalog check` runs each site's test case and says which sites
still work: see [Check that sites work](/web/check/), and the [site catalog](/web/catalog/).

