---
title: Site catalog
description: "The sites ssoxy web ships with, what each is for, and whether it still works."
sidebar:
  order: 7
---

<!-- Generated from crates/webtools/catalog by `SSOXY_WRITE_CATALOG=1 cargo test -p ssoxy-webtools catalog`: edit the site files, and crates/webtools/catalog/status.json with `ssoxy web catalog check --write-status`, not this page. -->

These are the sites `ssoxy web` knows without any file of yours. Each has a test case in its file, which [`ssoxy web catalog check`](/web/check/) runs against the real site through your own browser. A site marked broken is one whose last check found its page changed: [file it](https://github.com/felipecrs/ssoxy/issues/new?template=broken-site.yml), or fix its file and send a pull request. [Add a site](/web/sites/) of your own the same way.

## Search engines

Tools: `search`, `ssoxy web search`.

| Site | Host | By default | Needs sign-in | Status | Last checked |
|------|------|------------|---------------|--------|--------------|
| [Google](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/google.jsonc) (`google`) | www.google.com | yes | no | not checked yet | - |
| [Bing](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/bing.jsonc) (`bing`) | www.bing.com | yes | no | not checked yet | - |
| [DuckDuckGo](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/duckduckgo.jsonc) (`duckduckgo`) | html.duckduckgo.com | yes | no | not checked yet | - |

## Stores

Tools: `search_products`, `ssoxy web products`.

| Site | Host | By default | Needs sign-in | Status | Last checked |
|------|------|------------|---------------|--------|--------------|
| [Mercado Livre](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/mercadolivre.jsonc) (`mercadolivre`) | lista.mercadolivre.com.br | yes | no | not checked yet | - |
| [Amazon.com.br](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/amazon.jsonc) (`amazon`) | www.amazon.com.br | yes | no | not checked yet | - |
| [AliExpress](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/aliexpress.jsonc) (`aliexpress`) | www.aliexpress.com | yes | no | not checked yet | - |
| [KaBuM!](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/kabum.jsonc) (`kabum`) | www.kabum.com.br | yes | no | not checked yet | - |
| [Magazine Luiza](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/magalu.jsonc) (`magalu`) | www.magazineluiza.com.br | yes | no | not checked yet | - |
| [Casas Bahia](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/casasbahia.jsonc) (`casasbahia`) | www.casasbahia.com.br | yes | no | not checked yet | - |
| [Shopee](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/shopee.jsonc) (`shopee`) | shopee.com.br | no | yes | not checked yet | - |
| [OLX](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/olx.jsonc) (`olx`) | www.olx.com.br | no | no | not checked yet | - |
| [Facebook Marketplace](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/facebook-marketplace.jsonc) (`facebook_marketplace`) | www.facebook.com | no | yes | not checked yet | - |
| [Google Shopping](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/google-shopping.jsonc) (`google_shopping`) | www.google.com | yes | no | not checked yet | - |

## Places to stay

Tools: `search_stays`, `ssoxy web stays`.

| Site | Host | By default | Needs sign-in | Status | Last checked |
|------|------|------------|---------------|--------|--------------|
| [Google Hotels](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/google-hotels.jsonc) (`google_hotels`) | www.google.com | yes | no | not checked yet | - |

## Flights

Tools: `search_flights`, `ssoxy web flights`.

| Site | Host | By default | Needs sign-in | Status | Last checked |
|------|------|------------|---------------|--------|--------------|
| [Google Flights](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/google-flights.jsonc) (`google_flights`) | www.google.com | yes | no | not checked yet | - |

## Points promotions

Tools: `search_promos`, `ssoxy web promos`.

| Site | Host | By default | Needs sign-in | Status | Last checked |
|------|------|------------|---------------|--------|--------------|
| [CompareMania](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/comparemania.jsonc) (`comparemania_promos`) | www.comparemania.com.br | yes | yes | not checked yet | - |

## Cashback

Tools: `search_cashback`, `ssoxy web cashback`.

| Site | Host | By default | Needs sign-in | Status | Last checked |
|------|------|------------|---------------|--------|--------------|
| [CompareMania](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/comparemania.jsonc) (`comparemania`) | www.comparemania.com.br | yes | no | not checked yet | - |

## Other sites

Tools: `search_website`, `ssoxy web website`.

| Site | Host | By default | Needs sign-in | Status | Last checked |
|------|------|------------|---------------|--------|--------------|
| [Booking.com](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/booking.jsonc) (`booking`) | www.booking.com | yes | no | not checked yet | - |

## Actions only

Sites with [actions](/web/actions/) and nothing to search, so `ssoxy web catalog check` does not run them.

| Site | Actions |
|------|---------|
| [Epic Games Store](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/epic.jsonc) (`epic`) | `claim_free_games` |
| [GOG](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/gog.jsonc) (`gog`) | `claim_free_games` |
| [IndieGala](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/indiegala.jsonc) (`indiegala`) | `spin_wheel` |
| [Amazon Luna](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/luna.jsonc) (`luna`) | `claim_free_games` |
| [Méliuz](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/meliuz.jsonc) (`meliuz`) | `activate_cashback` |

## API tools

Services with no MCP server an agent can use, whose web app has an API of its own. Each is [unofficial](/web/api-tools/): it can stop working whenever the service changes, and `ssoxy web catalog check` does not run it. `ssoxy web mcp` serves the tools of a service once you have allowed its hosts.

| Service | Tools | You set | Official route |
|---------|-------|---------|----------------|
| [Google Home](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/google-home.jsonc) (`google-home`) | `google-home_get_device_state`, `google-home_list_devices` | `key` | [Google's Home MCP server, which needs a Home Premium Advanced subscription](https://developers.home.google.com/mcp/home) |
