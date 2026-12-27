# ADR 0032: A site's protobuf parameters are written in its file, and read back from its links

Status: accepted (2026-12-09). Amends ADR 0024, which left Google's `ts` out of `search_stays`.
Amended 2026-12-27 (at the end): a rule no longer reads a field back from a link.

## Context

ADR 0024 put a stay's dates into the search text (`q=hotéis em … de 10/12/2026 a 11/12/2026`),
because Google keeps the dates in `ts`, "a Google protobuf: code for one site in core, which the
catalog's rule against per-site code forbids". Two issues showed what that cost:

- #151: Google read the dates in `q` for some places and not for others. The search for
  `Avenida Brigadeiro Faria Lima, 4221, Itaim Bibi, São Paulo` came back priced for the default stay
  (15 to 16 December), and the places' pages opened from its links showed the default stay too, with
  2 adults. The nights check can't tell two one-night stays apart, and guests (`adults`) had no way
  into the address at all.
- #154: a place's cheapest offer (R$ 337 on Agoda) was far below the others (R$ 816 to 926), and the
  result had one price per place.

## Decision

The encoding is data, not Google's code. A site file's `protobuf` key writes the message a query
parameter holds as JSON, with the trip's placeholders in its numbers, and `{name}` in `url` is the
message encoded as base64url. A rule's `protobuf` key reads a field back from a link's parameter,
which is how `search_stays` learns what a page priced. Core knows protobuf's wire format and
nothing about any site: the field numbers are the site file's.

Google Hotels' `ts` for the trip is the smallest message that worked, measured on 2026-12-09 in
ssoxy's own headless browser and in a plain request, for Itaim Bibi, 14 to 16 December, 1 adult,
`q` holding only the place:

| `ts` | What the page priced |
|---|---|
| `{1: 1, 2: {1: {1: 3}, 2: 1}, 3: {2: {2: {1: date, 2: date, 3: 2}, 6: {1: 1}}}}` | 14 to 16 December, 1 adult, the place read from `q` |

The page rewrote the `ts` of every link it built (adding the place it resolved from `q`, in the
browser) and kept the dates and the guests, so a place's page opened from a link prices the trip
asked. The message has no place and no currency: Google resolves the first from `q`, and `curr`
carries the second. Its bytes reproduce the strings in #151's two comments (checked in
`proto.rs`'s tests), which carry the place and the currency.

`search_stays` also opens the first `offers` places (3 by default) on their own page, which lists
every provider's offer (`place` in the site file). A result carries the cheapest offer of each
provider (at most 5), the place's address and neighborhood, and `warnings`:

- the cheapest offer is under 0.7 of the median of the others', given at least 2 others. A place read
  on 2026-12-09 had 16 offers from R$ 330 to R$ 370, its cheapest at 0.89 of the others' median; #154's
  outlier sat at 0.40. 0.7 flags a price the others are over 43% above (1 / 0.7) and leaves the normal spread alone.
- the cheapest offer is for other guests than asked (a hotel that sells only for 2 showed 2 guests on
  every offer for 1 adult).
- the page listed no offer, which is said instead of returning the place with nothing.

## Alternatives

- Encode `ts` in Rust, for Google only. Smaller, but the very code ADR 0024 ruled out, and the next
  site that keeps state in a parameter would need its own.
- Read the dates the page shows (its check-in field, "seg., 14 de dez."). It has no year, the
  month is a word of the page's language, and the guests sit in a counter whose markup has no
  stable name. The links' `ts` has all of them as numbers.
- Open every place on the page for its offers. Each is a 2 to 3 MB page and at least 1.5 seconds
  of the pacing between loads of one host (10 places: 20 to 30 seconds), so the first three are
  opened by default and `offers: 0` skips them.

## Consequences

- Google Hotels takes `adults` and the dates. A site file can do the same for any address that keeps
  its state in a protobuf parameter, without a release.
- The page's own links are the witness of what it priced. A page whose links have no `ts` gets a
  caveat saying it did not say, and no check.
- `adults` in a site file keeps a second meaning: what a page means when its links leave guests
  out (Google leaves the field out for its default of 2).
- A place whose page loads no offers (the section is a heading with nothing under it) is reported
  as such on the place; in ssoxy's own browser the read waits for an offer first (`place.wait`).
- `fetch` of a place's page is unchanged: it still returns the page as Markdown, offers or not.

## Amendment (2026-12-27): the links repeat what was asked

The claim that the page rewrites the `ts` of every link to what it priced was wrong. Measured with
plain requests for Itaim Bibi, 1 adult, on 2026-12-27:

| `ts` asked | The page's date box | The `ts` of its links |
|---|---|---|
| 26 to 28 January 2027 | 26 to 28 January 2027 | 26 to 28 January 2027 |
| 10 to 12 January 2026 (past), list | 27 to 28 January 2027 | 10 to 12 January 2026 |
| 10 to 12 January 2026 (past), a place | 23 to 25 March 2027 | 10 to 12 January 2026 |

So a trip Google did not take showed as taken, with no caveat (#151). The same pages say what they
priced in attributes: `data-default-days="2027-01-27,2027-01-28"` on the date box, and
`data-adults="1"` on the guest picker, present on the list and on a place's page. `page` in
`google-hotels.jsonc` now reads those, on the list and on each place's page it opens (`place.page`),
so the objections under "Alternatives" to reading the date field (no year, a month word, a counter
with no stable name) do not apply to them. With that, no built-in site read a link's `ts`, and the
one case made for reading it had proved wrong, so the rule's `protobuf` key is removed. The entry's
`protobuf` key, which writes `ts`, stays.
