# ADR 0113: Price history from a page's data, and a definition's product before schema.org

Status: accepted (2027-01-02).

## Context

An agent that shops asks whether a price is good, which takes past prices. Checked live on
2027-01-02:

- Zoom, a Brazilian price comparison site, keeps the lowest price of each of the last 40 days in
  its product page's data (`__NEXT_DATA__`). Its 3, 6 and 12 month periods come from another host
  that ssoxy could not read. Buscapé lists the same products with the same prices.
- The deal boards Pelando and Promobit show no price history. Their posts, with a day, a price and
  whether they ran out, are the closest to one. Pelando's price alert quotes a 90 day low only
  while one is being set up.
- A deal board's page holds its data in other places: Pelando's results are JSON in an island
  element's attribute, and Promobit's offer page holds the offer beside sidebar coupons and
  related offers in one script.
- Their offer pages describe a schema.org product that says less than the post, or says it wrong:
  Promobit's has no coupon, no date and no "expired".

## Decision

- A site entry may have `price_history`: `each` names the data (a `script`, as results' `each`
  does, or an element's attribute), `fields` read each day's `date` and `price`, and `note` says
  what it leaves out. `fetch` sums it up (first and last day, latest, lowest and its day, highest,
  median, and the lowest of each week, twelve at most) on any page of the site that holds it. The
  days themselves are not answered: 40 rows would tell an agent what seven numbers do.
- It is on the entry, not under `product`: Zoom's product URLs share no path segment that
  `product.paths` could mark, and the data itself says whether a page is a product's.
- `each` may be `{ "css", "attr", "pointer" }`, JSON held in an element's attribute, beside a
  `script`.
- A definition's `product` is the one `fetch` answers when it has a title and a price ssoxy can
  read, or when schema.org's has no price. Before, schema.org always won and `product` only filled
  an empty page. A definition is written for the site and checked against it; schema.org is what
  the site tells search engines. A definition that read no price must not take a good one away.
- `product.data` (`css`, `attr`, `pointer`) names one object of the JSON an element holds, and
  `fields` read only that. Regular expressions over the whole of that JSON did not hold: where an
  offer's own value was `null` or escaped, the match ran on into the related offers after it, and
  a live offer read as another store's finished one.
- With `sort: price`, deals that ran out (`availability: expired`) come after the rest, and no
  cashback is taken off them.
- Deal boards are `shop` entries with `sold_by: seller` and `default: false`: a post is a price
  seen on a day, not what a store asks now, so a price comparison names them to include them.

## Consequences

- A user's `product` definition that reads a title and a price now replaces schema.org's product
  on its pages, brand and rating included. Write those fields too, or leave the price out to keep
  schema.org's.
- A page whose data moved has no product by `product.data`, and falls back to schema.org.
- A history the page draws from a request, or only after a click, is not read. `capture` and
  `page_request` are where that would go.
- A median over 40 days says what is usual lately, not over a year.
