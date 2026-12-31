# ADR 0105: Leave the account and delivery blocks out of what ssoxy reads

Status: accepted (2026-12-31).

## Context

Store pages show who is signed in and where orders go
([#464](https://github.com/felipecrs/ssoxy/issues/464)). With the user's session, `fetch` returned
the account's first name and city on AliExpress, and name, city and postcode on Amazon.com.br with
`extract: page`; a screenshot showed the delivery city and postcode in the header. All of it lands in
the agent's transcript when the task was only to read a price.

## Decision

- A site file's `private` lists CSS selectors of those blocks, on the entry's `session` hosts. It is
  data: a user's file can say it too.
- One place takes them out of the page: as soon as the browser hands the HTML over, before anything
  reads it. So the Markdown of both `extract` modes, products, results, a drafted entry's saved page
  and `SSOXY_WEB_DUMP` get the page without them, and a new tool can't forget to.
- The elements stay, without their text and without attributes but `class` and `id`: a `signed_in`
  mark or a `ready` selector that looks for one (Mercado Livre's `.nav-header-username`) still finds
  it.
- A screenshot is taken in ssoxy's own browser, which hides them first (no opacity, so nothing
  moves), in the document and in open shadow roots. No extension change.
- `show_private` on `fetch` and `screenshot` (`--show-private`) gives them. The page cache keys on
  it.
- `probe` answers structure only, so it reads the page as it is.

## Evidence

One product page per store in the user's browser, 2026-12-31, searching the Markdown of
`extract: page` for the account name and delivery city:

| Page | What held them | With `private` |
| --- | --- | --- |
| Amazon.com.br | the header and the delivery line: name and city, both in the Markdown with `show_private` | neither |
| AliExpress | the header's account menu (name) and ship-to box (city) | neither |
| Mercado Livre | the header's account menu and delivery link (name) | neither |

An Amazon.com.br screenshot showed city and postcode in the header and under the price; by default
both places are now blank.

## Not taken

- Removing the elements: a signed-in mark inside one would read as signed out.
- Masking in each tool: the next tool that reads a page would forget.
- Guessing names and addresses in the text: it misses some and hides product text. The site file
  knows where they are.

## What it does not cover

- A page that names the user outside those blocks (an order history, a profile page).
- `download`: it saves a file as the server sends it. It refuses a web page that is not sent as an
  attachment.
- Data the page carries in its scripts: ssoxy reads only the fields a site file names from it, but
  a saved dump holds it.
- Stores with no `private` yet (Casas Bahia, KaBuM!, Magalu, Shopee, OLX, Facebook Marketplace).
- What an action's own tab reads for `run_action`: only its recipe's selectors.
- A site's own API answers (`page_request`, API tools, a `fetch` of a JSON address): there are no
  blocks to select in them.
- In a screenshot, frames. A selector on a shadow host covers a closed shadow root.
