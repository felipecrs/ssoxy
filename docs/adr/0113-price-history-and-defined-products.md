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

- A site entry may have `price_history`: `data` names the object of the page's data that holds
  the days, `days` the array under it, `fields` read each day's `date` and `price`, and `note` says
  what it leaves out. `fetch` sums it up (first and last day, latest, lowest and its day, highest,
  median, and the lowest of each week, twelve at most) on any page of the site that holds it. The
  days themselves are not answered: 40 rows would tell an agent what seven numbers do.
- A `{/pointer}` in `days` is a value of that data. Zoom keys its histories by product id, and
  taking whichever one had days read another product's where the page's own had none.
- It is on the entry, not under `product`: Zoom's product URLs share no path segment that
  `product.paths` could mark, and the data itself says whether a page is a product's.
- A results' `each` may be `{ "css", "attr", "pointer" }`, JSON held in an element's attribute,
  beside a `script`.
- A definition's `product` is the one `fetch` answers where schema.org describes no product, as
  before. Where it does, only a definition with `product.data` takes its place: when its product
  has a price or says it expired, or schema.org's has no price. Letting every definition win
  collapsed a page's variants into the one its elements showed. A deal's own object is another
  matter: Promobit's and Pelando's schema.org say less than the post, and lose that it expired.
- `product.data` (`css`, `attr`, `pointer`) names one object of the JSON an element holds, and
  `fields` read only that. Regular expressions over the whole of that JSON did not hold: where an
  offer's own value was `null` or escaped, the match ran on into the related offers after it, and
  a live offer read as another store's finished one.
- With `sort: price`, deals that ran out (`availability: expired`) come after the rest, and no
  cashback is taken off them.
- Deal boards are `shop` entries with `sold_by: seller` and `default: false`: a post is a price
  seen on a day, not what a store asks now, so a price comparison names them to include them.

## Consequences

- A `product.data` definition answers with one product: its page's schema.org variants, brand and
  rating are not merged into it.
- A page whose data moved has no product by `product.data`, and falls back to schema.org.
- A history the page draws from a request, or only after a click, is not read. `capture` and
  `page_request` are where that would go.
- A median over 40 days says what is usual lately, not over a year.
