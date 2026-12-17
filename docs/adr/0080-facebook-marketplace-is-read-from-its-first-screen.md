# ADR 0080: Facebook Marketplace is read from its first screen

Status: accepted (2026-12-17). Builds on ADR 0029 (cheap to maintain), ADR 0034 (check the catalog
against the real web) and ADR 0048 (replay the page's own request).

## Context

Facebook Marketplace is where people sell and give away used things near them. Its search is a
signed-in page, drawn by scripts, set to the place of the account. The catalog has two ways to read
more than what a page draws at load: `scroll` (AliExpress uses 3 screens, Google Shopping 1) and
`page_request`, which replays a request of the page.

Measured on 2026-12-17 with ssoxy 0.12.6, the `extension` method, in a signed-in Brave, in
Brazilian Portuguese: a few page loads of `facebook.com/marketplace` pages, which the owner allowed
for this entry and nothing else.

- `/marketplace/search/?query=bicicleta` redirects to `/marketplace/<city id>/search/`, so the place
  never comes from the address.
- The results arrive in requests to `/api/graphql/` (one of 678,608 bytes), which the page signs.
  Not replayed: ssoxy replays with `GET`, and whether this one answers to it wasn't tried.
- A card is one link, with the price, the title and the city as three blocks in that order. Their
  classes are generated (`x1gslohp`).
- 24 cards at load for "bicicleta" (counted in three reads) and 23 listings for "playstation 5"
  (one read). Nothing was scrolled, so that the page draws more as it scrolls is a likely guess.

## Decision

**The entry reads the first screen and says so.** It has no `scroll` and no `paging`. A scroll is
ssoxy driving a signed-in Facebook account past reading a page, the owner's permission covered page
loads and nothing more, and nothing here shows what Facebook makes of it. 24 listings are more than
the five a search shows by default. Whoever measures a `scroll` on their own account adds one line.

**The fields read the position of a line, not a class.** The title is the second block of the card
and the price the first. A class like `x1gslohp` is made from a style and changes with it. The
position is checked this far: the price parsed on 22 of the 24 cards of a live check (the other 2
are free), and the 24 titles of another live run, read by eye, held no price, pill or city. The
"Acabou de chegar" pill sits over the picture, outside the three blocks, so the saved page's
titles never held it.

**It loads only in the user's browser** (`"browser": "user"`), and is searched only when named
(`"default": false`). The session is the one the page loads with, and ssoxy copies it nowhere. Asking
prices for used things, free listings and one city don't belong in a comparison of stores.

**A free listing has no price and says "Gratuito" as its `availability`.** A `price` of 0 is no
price, and `no_price` has no `free`. `availability` carries the store's own words about whether a
thing can be had, which is the nearest field.

## Consequences

- At most 24 listings per search. `per_source` above that returns fewer, and nothing says the page
  had more: `pages_read` is 1.
- A search with no result is an empty list, after the wait for the cards (about 10 s).
- The city of a listing and whether it was just posted are on the page and not in a `shop` result.
  A `location` field for `shop` would serve OLX too, and a `free` reason in `no_price` would stop
  `not_read` from standing for a listing that costs nothing. Neither is done here: both change the
  answer's schema, which is a change of its own.
- The entry is written for the page in Brazilian Portuguese ("Gratuito", "R$"). Another language
  is another entry, or a better field, when someone has the page.
- Not measured: a sponsored card, a vehicle or real estate card, the sort and price parameters of
  the address, a signed-out visitor, how often Facebook lets this run, and whether Marketplace
  shows other listings under a "no results" notice (OLX does, and marks them `related`; this entry
  has no equivalent, and the one search with no result showed no card).
