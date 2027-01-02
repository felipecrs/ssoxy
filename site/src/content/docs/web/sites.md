---
title: Add a site
description: "The catalog entry format: add your own search engine, store or website to ssoxy web without writing code."
sidebar:
  order: 4
---

The catalog is the list of sites `ssoxy web` knows how to search and act on, each an **entry**.
Your entries go in the `catalog` folder next to [ssoxy's config file](/reference/configuration/),
one `.jsonc` file per site, read in file-name order. They use the format of the
[built-in entries](https://github.com/felipecrs/ssoxy/tree/master/crates/webtools/catalog), which are the best examples. An entry with the
`id` of a built-in one replaces it. The catalog is not the config file's `sites`, which name the
commands and MCP servers `run` and `mcp` take in place of a URL; both kinds of id follow
[one rule](#ids).

To start an entry for a site that isn't in the catalog, let ssoxy draft one from a results page:
[Draft an entry for a new site](/web/new/).

An entry can also declare MCP tools for a service's own API, for a service with no MCP server an agent
can use: [API tools](/web/api-tools/).

To add an entry someone shared, give its path or https URL (at most 256 KiB). ssoxy checks
it, shows which hosts will load with your signed-in session, which hosts its actions act on
when it has any, the marks it adds for
[pages that need you](#pages-that-need-you) and what a built-in site it replaces had that it
drops (its `session_paths`, `redirects`, `private` selectors and actions), and asks before saving it in the folder.
An action's list loads its sites with your session without asking you, and what the list picks
from the page goes to your agent; in ssoxy's own profile, your cookies for those sites are copied
there first. An action from such a file can click any button on its sites, including one that pays
with a saved card (`--yes` skips the question; without a terminal to ask in, it's required):

```sh
ssoxy web catalog add https://raw.githubusercontent.com/felipecrs/ssoxy/master/crates/webtools/catalog/bing.jsonc
```

A catalog file looks like this:

```jsonc
{
  "$schema": "https://ssoxy.felipecrs.com/schema/v0/catalog-entry.json",
  "entries": [
    {
      "id": "mystore",
      "name": "My Store",
      "kind": "shop",
      "url": "https://www.mystore.example/busca/{query:slug}",
      // Products the page describes with schema.org; fields default to the usual ones.
      "each": { "schema": "Product" }
    },
    {
      "id": "docsrs",
      "name": "Docs.rs",
      "kind": "site",
      "url": "https://docs.rs/releases/search?query={query}",
      "ready": ".recent-releases-container",
      "each": "a.release",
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
| `id`, `name` | What the tools' `engine`, `stores` and `site` arguments call it (an [id](#ids)), and its usual name (each at most 64 characters; `add` shows both). |
| `kind` | `search` (for `search`), `shop` (`search_products`), `stay` (`search_stays`), `flight` (`search_flights`), `cashback`, `promo` (`search_promos`) or `site` (`search_website`, which takes the site's id or its domain: a defined site is searched with its definition, not through OpenSearch). |
| `url` | The results page. `{query}` is the query URL-encoded; `{query:slug}` its words in lowercase joined by dashes, accents kept (`cafeteira-el%C3%A9trica`); `{query:ascii_slug}` the same without accents (`cafeteira-eletrica`). A `stay`'s also has the trip: `{checkin}` and `{checkout}`, which it needs, as `2026-12-30`, or in the format after a colon, where `yyyy`, `mm` and `dd` are the year, month and day (`{checkin:dd/mm/yyyy}` is `30%2F12%2F2026`); `{adults}` and `{nights}`. A `{name}` of the `protobuf` key is that message, encoded. |
| `protobuf` | For a `stay` whose address keeps the trip in a query parameter that holds an encoded protobuf message (Google Hotels' `ts`): the message for each `{name}` in `url`, as JSON, written as `url` is, and encoded as base64url without padding. An object of field numbers; a field is a number (a varint), a string, `{ "int": "{nights}" }` (a whole number the trip fills in: `{adults}`, `{nights}` or a date part such as `{checkin:yyyy}`), `{ "times": "{adults}", "of": value }` (`value`, that many times, up to 255), or an object (a message inside it); a list holds a field's values one after the other. Fields are written in order of number, and a message is at most 4,096 bytes. [Google Hotels' definition](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/google-hotels.jsonc) has one. |
| `place` | For a `stay`: how to read a place's own page, which a result's `url` opens. `each` is a CSS selector for each offer on it (and `ready` one that matches once they are in); `fields` read each offer, with `provider`, `price` (a night), `cancellation` (when the offer is free to cancel) and `guests`; `page` reads the page's own `address` and `neighborhood`, and `checkin`, `checkout` and `adults` as a results page's `page` does: a place whose page priced another trip says so in its `warnings`. `search_stays` opens the first `offers` places this way, and notes the places whose page listed no offer. |
| `paging` | `{ "param", "first", "step" }`: the query parameter for later pages, its first value (0) and how much it grows per page (10). Without it, the site has one results page. |
| `ready` | A CSS selector that matches once results are on the page. |
| `scroll` | Screens to scroll first, for pages that load more as they scroll. A site with one loads in a browser, never in the quiet fetch. |
| `render` | `true` for a site whose page needs its scripts to run before it shows its results, so that ssoxy's own browser loads it at once. Under `cookies` and `capture`, ssoxy first fetches a page with a plain HTTP request that has Chrome's fingerprint ([how](/web/browsers/#the-quiet-fetch)) and loads it again in the browser only when the response says it needs scripts (a `<noscript>` that asks for JavaScript, or an empty app root with scripts to fill it, and no text of its own). Default `false`: set it yourself for a client-rendered site whose first response doesn't say so, such as one that holds some of the results, or something that looks like them, and not all. Under `extension` it changes nothing. |
| `pace` | The least seconds between two loads of the site's pages, over every ssoxy process of yours, which then load them one at a time: the pages of its `session` hosts and, where it has `session_paths`, under those. For a site that asks a browser that loads too much to prove it isn't a bot: Google's is 10, a judgment, since it documents no threshold. The wait counts against the tool call's time, so a call far back in the queue ends as `timed_out`. Without it, each process leaves 1.5 s between the loads of a host. |
| `page_request` | For a site whose page draws only some of its results, but loads all of them from a request of its own: `{ "path", "each", "fields" }`. In your browser, once the page has loaded, the extension finds the latest `fetch` or XHR request the page made to its own site with a path ending in `path` (`/api/v4/search/search_items`), calls it again in the page with `GET`, so the page's own scripts sign it as they do their own, and hands ssoxy the body, which must be JSON. `each` is the JSON Pointer of the array of results in it and `fields` read each one, as for an `each` of data: a `pointer` or `template` rule, a plain string being a pointer. Only requests of the page's own origin are picked, and an answer that came from another origin (a redirect) is dropped; the extension reads nothing of what it hands over (up to 4,194,304 characters). It waits at most 5 seconds for the page to have made the request, and doesn't look on a page that needs you (a captcha, a sign-in). The `fields` write numbers as JSON does, whatever the entry's `decimal` says of its pages, and the entry's `page` fields read only the HTML, so a result from the request has none. Shopee's `sponsored` isn't read: its ad fields (`adsid`, `display_ad_tag`) did not match the page's own "Anúncio" labels when checked, 2026-12-10. The entry's own `each` and `fields` stay: a browser that can't replay the request (an older extension, a page that made none, an answer that isn't the list) reads the page's HTML as before, and the answer's `warnings` say so. [Shopee's definition](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/shopee.jsonc) has one. ssoxy's own browser doesn't replay it yet. To find a site's `path` and its pointers, probe the page: [Find where a page's data comes from](/web/probe/). |
| `each` | Each result: a CSS selector; `{ "schema": "Product" }` for schema.org items; `{ "css": selector, "attr": name, "pointer": "/results" }` for the entries of a list in the JSON that an element's attribute holds, as a component framework's island does; or `{ "script": pattern, "pointer": "/results" }` for the entries of a list in data one of the page's scripts holds, which its scripts then draw. The `pattern` (a regular expression, counted with the `matches`) matches just before the data, such as `app\.init\(`: the data (a `{` or `[`) follows the match, spaces aside, or a quoted string right after it holds the data as text from its first `{` or `[`. Each match reads one value, up to where its brackets close. Every match is tried, and a list with entries wins over an empty one; reading stops after 8 MB of script over every match on a page, and ssoxy then says the page was too long to read rather than that it found nothing. The data may be written as JavaScript: an unquoted key, a name or a number such as `200`, reads as that key, any other bare name (`undefined`, `NaN`, `-Infinity`, a variable) or `@12` reference reads as `null`, and `.5`, `5.` and `+1` read as numbers. Strings in single quotes, escapes JSON lacks (`\x41`, `\'`), hex numbers (`0x1F`), BigInts (`1n`), `5.e3`, `1_000`, `- Infinity` with a space, sums (`1+2`), calls such as `new Date()`, comments and trailing commas don't read, and one of them anywhere in the value leaves the page without its data. A number key keeps its spelling: `{1e3: 1}` reads as key `1e3`, where JavaScript has `1000`. Such data is in the page as soon as it loads, so it needs no `ready`, and a tab in the background reads it before drawing. A page without it, or without a list at `pointer`, may not have finished loading, and ssoxy says so; only an empty list there is an empty result. |
| `fields` | How to read each field of a result (below). |
| `page` | Fields of the whole page, such as the store a cashback page is about. With `each` from a script's data, they read that data (pointers from its top, such as `/results/paging/total`); else the page's elements. A `shop`'s `related`, when it finds a value, says the store found nothing for the query: its products come marked `related`, and its `products_total` count leaves them out. A product whose title holds every word of the query is a match all the same: case and accents aside, with two words written as one ("1 TB" for "1tb") and a plural in "s" or "es" counted, and each decimal number kept whole. A `stay`'s `checkin`, `checkout` (as `yyyy-mm-dd`) and `adults` say what the page priced: the answer's `observed`, which `search_stays` compares with the trip asked. Read them from where the page states what it priced, such as its date box, not from its links, which may repeat what was asked ([ADR 0032](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0032-protobuf-in-site-data.md#amendment-2026-12-27-the-links-repeat-what-was-asked)). |
| `browser` | `user` for sites that turn automated browsers away: their pages load only in your own browser, through the extension, whether their host is in `allow` or not. Under `cookies`, `capture` and `render`, ssoxy's own browser and its quiet fetch never load them: a call that needs one fails as `extension_required`. A page is the entry's when it fits its `url`: it has the `url`'s path when that has no placeholder, and each of its query parameters that has a fixed value (`udm=28`), which is how two entries on one host, Google's search and Google Shopping, each have their own `browser`. Of the entries on a page's host, the one it fits with the most of these wins, the first when it fits none. An entry of actions only has the hosts of its actions' `origins`. |
| `session` | The hosts this entry uses, and where a page may carry your session. It does not give the entry your session: in ssoxy's own browser, ssoxy copies your cookies for a host only when it is in [`allow`](/reference/configuration/#allowed-sites), so a site you want signed in needs `ssoxy allow add` (or **Always allow** when asked), whoever wrote the entry. Under the extension, your permission for the site in the extension decides. `www.example.com` or `*.example.com` (the domain and its subdomains), written as a URL writes them: a name (`wiki`, `xn--caf-dma.com.br` for `café.com.br`), an IPv4 address or `[::1]`. A port or another spelling (capitals) is refused with the right form; so is an empty label (a trailing dot) or a wildcard on an IP address or a public suffix (`*.com.br`). Default: the `url`'s host. |
| `session_paths` | The only paths on those hosts that load with your session (`["/search"]`): each starts with `/` and holds only URL path characters (ASCII letters, digits, `-._~!$&'()*+,;=:@/`, and `%` escapes for anything else), and slashes alone (`"/"`) are refused: leave the key out for every path. Matched from the start as whole segments, exactly as written, and joined with the other sites' on the same host (above). Any other path loads without it. Default: every path, while no site on the host lists any. |
| `private` | CSS selectors of the blocks of its pages that name you or say where you live: the account menu, the delivery address. `fetch` and the searches read the page without their text, and a `screenshot` leaves them blank, on every page of the `session` hosts, unless a `fetch` or `screenshot` call passes `show_private` (`--show-private`). Their elements stay, with only `class` and `id`: a `signed_in`, `signed_out` or `ready` selector that looks inside them can test tags, `class` and `id`, not `href`, `data-*` or text. A screenshot needs the browser to read each selector, so `:has-text()`, `:contains()` and `:only-text` are refused. `download` saves a file as the server sends it (it refuses a web page that is not sent as an attachment). The built-in entries of Amazon, AliExpress, Mercado Livre and Google have them; your own file that replaces one of those says them again, or they show. |
| `redirects` | Paths of the site's own redirect links (`["/goto", "/url"]`), written as `session_paths` are, matched as whole segments after decoding escaped letters and digits (`/%67oto` is `/goto`). A URL on one goes to the target an `unwrap` rule reads from it, or else loads without your session. |
| `currency`, `decimal` | For a `shop`, a `stay` or a `flight`: its prices' currency as an ISO 4217 code (`BRL`) and the separator before their decimals (`,`), where the price text alone doesn't tell. JSON items write numbers as JSON does (`261.81`), whatever these say. |
| `thousands` | For a `shop` or a `stay` whose prices group thousands with a space (`1 099,00 €`, no-break and narrow spaces too): `" "`; with an apostrophe (`CHF 1'099.00`, `’` too): `"'"`. Without it, a space ends a number. |
| `units` | Count suffixes and what they multiply by, such as `{ "mil": 1000 }` for `5,9 mil vendidos`. |
| `rating_max` | What the site's ratings are out of, when not 5 (Booking.com rates out of 10): a product's or a stay's `rating` is scaled to out of 5. |
| `adults` | For a `stay` or a `flight` whose addresses have no `{adults}`, two things. How many adults its prices are for when nothing in its address (the `url` or a `protobuf` template) asks for them, which an agent that names another number is told. And how many adults its `page` means when it states the dates and not the guests (Google Flights: 1). |
| `round_trip_url` | For a `flight`: the results page of a trip with a return. A `flight`'s `url` is one way and has `{from}` and `{to}`, the airports' IATA codes, `{depart}`, a date as a `stay`'s `{checkin}` is, and may have `{adults}`; this one also has `{return}`. Without it, the site searches one way only, and a round trip there says so. |
| `dates` | For a `promo`: how its pages write a date, as a `stay`'s `{checkin:…}` format does (`dd/mm/yyyy`), so `until` reads as a date. |
| `default` | `false` to search it only when named: a store that mostly shows a bot check, such as Shopee, or one whose prices a comparison of stores shouldn't mix with theirs, such as OLX and Facebook Marketplace (their sellers ask their own price, for many used things, and give some away; Marketplace also lists only what is near the account). Facebook may limit or block an account that loads pages automatically; ssoxy reads only what your own signed-in browser shows, one page at a time. |
| `test` | A sample search and what a good answer looks like, which [`ssoxy web catalog check`](/web/check/) runs against the real site: `{ "query": "air fryer", "min": 3, "fields": ["title", "url", "price"] }`. `query` is what to search for: a place for a `stay` (searched for a trip a month ahead, two nights, two adults), a store's name for a `cashback` site, two airport codes (`GRU LIS`, one way, a month ahead, one adult) for a `flight`, and none for a `promo` site. A good answer has at least `min` results (1 by default) that each have every one of `fields`, which the site's `fields` read (a `url` is an http(s) address, a price an amount above 0; any other field is any text); `page` lists page fields it has too. Products a store shows for no match don't count. Every built-in site that searches has one. |
| `sign_in` | `true` for a site whose results need you signed in to it, in your browser: the [catalog](/web/catalog/) says so. |
| `sold_by` | For a `shop`: which field of a product names who sells it, where `cashback: true` looks up its rewards. `store` (the default) is the shop itself; `seller` is for a shop that lists other stores' offers, as Google Shopping or a deal board does, and its products keep their `seller` in brief results too. |
| `stores` | For a `cashback` site: its names for the catalog's stores, by their id (`{ "amazon": "Amazon" }`), so `cashback` takes a store's id as well as its name. A store's id that isn't listed takes the store's `name`. |
| `index` | For a `cashback` site whose store pages have no rule a URL can follow (CompareMania names Hoteis.com `hoteiscom` and Booking.com `Booking`): `{ "url", "ready", "each" }`, the page that lists its stores, as `cashback` reads it when a store's own page has no offers. It needs only one page: a site that lists the rest on more pages (CompareMania lists its most popular stores) gets an error that says its list may leave the store out. `each` is a CSS selector for each store's link: its text is the store's name, its `href` the store's page. The store is looked up there by its letters and digits, as given and then without a domain at the end, and the error for a store that isn't there names the closest ones and the pages tried. |
| `history` | For a `cashback` site with a page of what each program paid at a store, day by day, which `cashback` reads with `history: true`: `{ "link", "query", "cashback", "points", "date", "value" }`. `link` is a rule that reads, on the store's page, the link to that page (only one to the same host is followed); `query` is added to it to ask for a period, `{from}` and `{to}` being its first and last day, written as a stay's dates are; `cashback` and `points` are regular expressions that end right before the object, in one of the page's scripts, that holds each program's days at its name (`{"Méliuz": [...]}`), for offers in percent and in points per real; `date` (`yyyy-mm-dd`) and `value` are JSON Pointers into a day. [CompareMania's definition](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/comparemania.jsonc) has one. |
| `product` | For a `shop` whose product pages say little in schema.org: `{ "paths", "data", "fields", "drop", "capture" }`. `paths` are path segments that mark a product page anywhere in its path (`["/dp"]` matches `/Some-Name/dp/B0B2K9M1G4`; one ending in `*` is how a segment starts, as `/MLB-*`); `fields` read the page's one product, as result fields read a result, under the whole page (its `url` defaults to the page's), or, with `data` (`{ "css", "attr", "pointer" }`: the JSON an element holds, in `attr` or as its text, and the JSON Pointer of one object in it), from that object alone, by JSON Pointer, so that no value comes from another product in the same data. Where schema.org describes no product, that product is the one `fetch` answers. Where it does, only a product read with `data` takes its place, when it has a price or `availability: expired`, or schema.org's has no price; else schema.org's products are answered, with the definition's delivery estimate (`shipping`) where schema.org describes one product without it. `capture` lists its variants (below); `drop` lists CSS selectors of what `fetch` leaves out of the page's text, such as a box its scripts show. Give `fields`, `capture` or both. |
| `price_history` | For a site whose page keeps a product's price on each day as data: `{ "data", "days", "fields", "note" }`. `data` is the object of the page's data that holds the days, as `product.data`; `days` is the JSON Pointer of their array under it, in which `{/pointer}` stands for the value there (`/history/{/product/id}`), so that a page that holds several products' histories reads its own product's; `fields` read each day's `date` (`yyyy-mm-dd`, or a time, cut to its day) and `price`, by JSON Pointer; `note` says what the history leaves out. `fetch` sums it up in `price_history`, on any page of the site that holds it: the first and last day, the `latest` price, the `lowest` and its day, the `highest`, the `usual` (median) and the lowest of each week, at most twelve. [Zoom's definition](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/zoom.jsonc) has one. |
| `links` | How `fetch` cuts the tracking off the links on the site's pages: a rule or a list of them, and the first whose `matches` fits a link's address (one without `matches` fits any) rewrites it, by `matches`, `prefix`, `suffix`, `unwrap`, `strip_path_from`, `strip_query` and `strip_params`. Only links on the `session` hosts are touched, and a link no rule fits stays as it is. Keep every parameter that changes what opens: the built-in ones drop only known trackers, so a seller, a condition or a variant stays. |
| `actions` | What ssoxy can do for you on the site ([Act for you](/web/actions/)). An entry can have only `actions`, without `kind`, `url` and `each`. The format is in [ADR 0019](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0019-agent-actions.md#recipes-are-data-in-the-site-catalog); the built-in ones are examples. |

A page that draws only the variant it shows, but gets them all from a request of its own, has a
`product.capture`: `{ "path", "each", "fields" }`, as a `page_request` has. Where `page_request`
calls the request again, this one records the answer the page gets, for a request that can't be
asked twice: a script the page loads with a `callback=` in its address (JSONP), on any host, whose
path ends with `path`. In your browser, the extension watches each document of the tab from its
first script, keeps what the page's callback is handed (the last answer, up to 4,194,304
characters of JSON) and waits up to 5 seconds for it. The page gets its answer as before. `each`
is the JSON Pointer of the array of variants in it, and `fields` read each one: `title`, `url`,
`price`, `currency`, `variant` (its option names), `stock` (how many are left, so `InStock` or
`OutOfStock`) and `id`. Prices are read as the site's pages write them. The variants then stand in
`products` in place of the one the page describes, up to 100. A browser that can't record it
(ssoxy's own, an older extension, a page that made no such request) lists what the page describes,
and the answer's `warnings` say so. An answer with no price for any variant does the same, unless
the page describes no product: then `products` lists the variants without prices. [AliExpress's
definition](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/aliexpress.jsonc)
has one.

The fields each kind reads: `search` and `site` read `title`, `url` and `snippet` (extra fields
come along); `shop` reads `title`, `url`, `price`, `card_price`, `was_price`, `currency`,
`availability`, `stock` (read when `availability` is not: how many are left), `seller`, `brand`,
`rating`, `reviews`, `sold`, `shipping`, `installments`, `interest_free`, `sponsored`,
`unavailable`, `unpriced`, `variant`, `id`, and, for a deal board, `coupon`, `posted` (a time or
a date, or the words the page writes) and `votes`; `stay` reads `title`, `url`, `price` (a night), `total`, `taxes` (listed apart, added into `total`), `nights` (the
nights the site priced, checked against the trip's; a count, so `units` apply), `currency`, `provider`, `stars`, `rating`,
`reviews`, `sponsored` and `id`; `flight` reads `title` (the airline), `url` (the results page
when it has none), `price`, `points`, `program`, `taxes`, `currency`, `depart`, `arrive`,
`duration`, `stops`, `from` and `to` (the airports' IATA codes) and `date` (the day it leaves, as `2026-12-30` or `20261230`), the three compared with what was asked, `provider`, `sponsored` and `id`, and from `page` `price_level`, `route` (what its page says it searched, named when it lists no flights) and `cheapest` (a fare the page offers elsewhere, such as under another tab: one below every listed flight is a caveat); `promo`
reads `title`, `url`, `kind`, `from`, `to`, `bonus` and `until`; `cashback` reads `program` and
`rate` per row and `store` from `page`. A price of 0 is no price: an unavailable listing shows that, so the product comes without
one. A product without a price says why in `no_price`: `out_of_stock` when schema.org's
`availability` says it can't be bought (`OutOfStock`, `SoldOut`, `Discontinued`) or the definition
gives an `unavailable` field with any text, such as the card's "currently unavailable";
`price_in_cart` when it gives an `unpriced` field, the text a card shows in place of a price ("see
buying options"); else `not_read`: ssoxy found no price, and `fetch` on its `url` shows the page. `id` is the store's own id for a listing, which the results leave out: products with the same
`id` (or else URL) are one, and an ad for a listing the results also show on their own gives way to
that listing, unsponsored, where the listing is: an ad's place on the page is paid for. Results of
`search` and `site` are one by `id` or else URL too, and keep it in their `fields`: give an `id`
where results share a page, as a store's coupons may.

An `availability` of `expired`, which a deal board's post has once its price is gone, changes more
than the text: with `sort: price` those products come after all the others, and `cashback: true`
takes nothing off them.

A schema.org product's `reviews` is its `ratingCount`, else its `reviewCount`: every rating, not
only the written ones.

A store that shows two prices now, one paid at once by PIX and one by card or in installments,
gets both: `price` reads the lower (the PIX price) and `card_price` the other. When a definition
reads them the other way round, the lower one is still the `price`, and that is the one
`search_products` sorts by. `was_price` is the struck-through price before a discount; one
at or below the card price is the card price itself (Amazon strikes it through beside a PIX
price), and is left out. A definition that reads the installments without interest into
`interest_free` (`12x de R$ 60,75`) also gets a `card_price` more than 1% above their total
replaced by that total: the higher price is a list price struck through (Amazon again), not what
the card pays.

A `price`, `card_price` or `was_price` text may hold more than one amount: the first one
wins, read next to its currency sign (`R$ 199,90 R$ 149,90` is 199,90; `2,49 € 1 kg = 4,98 €` is
2,49). With a number on each side of the sign, the one in cents wins (`4,99 € 100 g` is 4,99).
When the price is another, pick it with `matches`. A space ends a number unless the site sets
`thousands`: then `1 099,00 €` is 1.099,00, and so is a count right before a price
(`Kit 2 199,00 €` reads 2.199,00).

A field is a CSS selector under the result (`.` is the result itself), a JSON Pointer on JSON
items (`/offers/price`, which starts with `/`, as no selector does), an object with the keys below,
or a list of these, where the first that finds a value wins.

| Rule key | Meaning |
|----------|---------|
| `css` | CSS selector; every match is tried in order. |
| `closest` | Move up to the nearest ancestor matching this first. |
| `attr` | Read this attribute instead of the text. |
| `matches` | A regular expression the value must match; its first group, if any, is the value. A site file holds at most 64, each with at most 4 groups and compiling to at most 256 KiB (a file of the largest takes about 25 MB); ASCII classes such as `(?-u:\w)` are far smaller than Unicode `\w`. |
| `template` | Build the value: `{@attr}` an attribute, `{query}` the query, `{selector}` that element's text; on JSON items, `{/pointer}` the value there. |
| `pointer` | A [JSON Pointer](https://www.rfc-editor.org/rfc/rfc6901) into a JSON item: `/offers/price`, and `/image/2` is the third entry of `image`. Two additions: a key on a list takes the first entry that has it (schema.org's `offers` may be one offer or a list), and `key=value` takes the entry whose `key` is `value` (`/values/id=173/name`). |
| `lookup` | In the `fields` of a `page_request` or a `product.capture`: a pointer into the whole answer, for what a result names only by an id. `{/pointer}` is filled from the result, as in `/prices/{/skuId}/price`. |
| `split` | With `lookup`, and a `pointer` or `template` whose value holds several ids: what separates the pieces and the parts of one. With `[";", ":"]`, `14:173;5:9` is two pieces of two parts, `{0}` and `{1}` of each in `lookup`, and what is found is joined with `, `. Nothing unless every piece is found. |
| `words`, `leaves` | Join separate elements' text with spaces; only elements with no children. |
| `unwrap` | For URLs: the query parameter (or a list of them, tried in order) that holds a redirect's target, such as `"u"` in `/l?u=https%3A%2F%2F...`. For an encoded target, an object: `{ "param": "u", "decode": "base64", "skip": 2 }` drops two characters, then decodes base64url. |
| `strip_query` | For URLs: drop the query, such as tracking parameters. |
| `strip_path_from` | For URLs: drop the path from where this text first is in it, such as `/ref=`, and keep the query. |
| `strip_params` | For URLs: drop these query parameters, such as `["srsltid"]`, and keep the rest. In `links` they leave the fragment too. |
| `divide` | For JSON items: the value is a number in small units; divide it by this number and round to two decimals. Shopee writes `7836000` for R$ 78,36, so its `price` has `"divide": 100000`. |
| `prefix`, `suffix` | Text put before and after the value once `matches` has cut it, such as a site's address before an id and `.html` after it. |

ssoxy checks the file when it starts: a bad selector (also inside a template's braces), a bad
regular expression, a `css` on JSON items or a `pointer` on elements, or an empty mark is an error
that names the entry. A key it doesn't know is skipped with a warning that says where it is, as in
the config file: another machine's newer ssoxy may have added it. When it is a key an earlier
version read (`sites`, `items`, `select`, `wait`, `path`, `signin`), the warning says what it is now,
and so does the error of an entry that fails for want of it. The
[schema](https://ssoxy.felipecrs.com/schema/v0/catalog-entry.json) named by `$schema` makes an
editor flag a typo.

## One vocabulary

Entries and [action recipes](/web/actions/) share their names: `css` for a CSS selector, `ready`
for what matches once the page has what the entry waits for, `each` for the elements or items that
are the results, and a JSON Pointer for anything in JSON data. Every key is snake_case, as are
the placeholders in them (`{query:ascii_slug}`), the ids of actions and prompts and the names in the
tools' answers. Only the config file's keys are kebab-case, because they are flags. ADR
[0039](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0039-catalog-format-and-naming-rules.md)
has the reasons.

## Ids

An id, of an entry and of a site in the config file alike, is lowercase letters, digits, `-` and
`_`, starts with a letter or a digit, is at most 64 characters, and doesn't start with `ssoxy`. The
ids ssoxy ships use `_`.

## Pages that need you

How ssoxy tells a captcha, a sign-in or a consent page from results is data too:
[challenges.jsonc](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/challenges.jsonc) holds the marks every site shares,
and a file can add its own next to its `entries`:

```jsonc
{
  "entries": [ /* ... */ ],
  "challenges": {
    "captcha": { "paths": ["/sorry/"], "html": ["my-captcha-widget"] },
    "sign_in": { "paths": ["account-verification"] }
  }
}
```

A `subscription` mark tells a page the site shows only to its paying subscribers, such as
CompareMania's "Somente assinantes podem visualizar". On a page that holds none of the results
asked for, the tool answers `needs_user` with the reason `subscription` instead of an empty result; a page with results is
read as usual, whatever else it says.

`captcha` also takes `headers`: lowercase pieces of what the quiet fetch's response said of itself,
a header line (`cf-mitigated: challenge`) or a cookie's name (`cookie datadome`), as a bot-management
product sets them. They mean a check only when the response is an error (401, 403, 405, 429, 503) or
a success that shows no text of its own (a PDF aside), because a protected site sets the cookies on its
ordinary pages too. A browser's page has none.

With no mark at all, a page that is still at an OAuth authorization request (`response_type` and
`client_id` in its address) or a SAML one (`SAMLRequest`) once loaded is a sign-in page: an
identity provider redirects a visitor who is signed in straight back. That covers a first page that
asks only for a user name.

Each of `captcha`, `sign_in`, `consent` and `subscription` takes `hosts` (the host starts with one), `paths` (the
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

Two built-in sites rely on this. Shopee (`search_products`, only when named) draws its results with
scripts and shows a bot check, or its sign-in page, to a browser that isn't signed in to it; the
definition lists `shopee.com.br` as its `session` and waits for a product link. Shopee draws only its first few result cards in a background tab (3 to 4 on 2026-12-10), so its definition reads the data the page loads instead: its `page_request` replays the page's own search request, which lists all of them (58 to 60 in the two searches measured). An extension that is too old for that step reads the cards, with a warning. Booking.com
(`search_website`, as `booking` or `booking.com`) names its own CAPTCHA page. When either shows a check, the tool says the page needs you and, in your running
browser, waits for you to answer it there.

With no definition at all, `search_website` still works on any site that publishes an OpenSearch
description (its home page links one), and `fetch` reads schema.org products from any page, and a
store's product page through its definition's `product`.
