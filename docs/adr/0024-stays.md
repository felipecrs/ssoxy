# ADR 0024: Hotels are a `stay` kind, with the trip's dates in the site's URL

Status: accepted (2026-12-05).

## Context

The owner asked for the cheapest hotel for some dates, and ssoxy-webtools had nothing to call:
`search_products` compares things a store sells, at one price, with no dates. A hotel's price
depends on the nights and the guests, and the useful answer is a night's price, the total, who
sells it (a booking site or the hotel), its class and its guests' rating.

Google Hotels lists Booking.com, Decolar and hotels' own sites side by side, so it was measured
first, on 2026-12-05, in ssoxy's own headless profile, for Belo Horizonte:

| Search | What Google priced |
|---|---|
| `checkin=2027-03-12` as a URL parameter | Its own dates: the parameter is ignored ([others measured the same](https://dev.to/emilienmarotta/google-hotels-ignores-your-check-in-date-and-still-answers-200-ok-5240)); the dates live in `ts`, an encoded protobuf |
| `q=hotéis em Belo Horizonte de 20 a 22 de dezembro de 2026` | 20 – 22 Dec, 2 nights, R$ 465 in all |
| `q=… de 30/12/2026 a 02/01/2027` | 30 Dec – 2 Jan, 3 nights |
| `q=… 2026-12-30 a 2027-01-02` | Its own dates, 1 night |
| `q=… para 3 adultos` | Another place ("Beco Vinte A"), other dates, 2 adults |

The page loaded without a captcha, unlike Google's search. Its first block is ads: their link is
Google's ad click with an empty `adurl`, and their price isn't the trip's (R$ 622 for a hotel whose
own card said R$ 396 a night, R$ 294 against R$ 192 for another). Only ads name a provider; a place
names its providers after "Ver preços", on Google's page of it.

## Decision

- A `kind` of its own, `stay`, and a tool of its own, `search_stays` (`ssoxy-webtools stay`), built
  as `search_products` is: every default site side by side, `sort` by relevance or price, `per_site`
  places each, each site's answer or error. Its places carry `price` (a night), `total`,
  `currency`, `provider`, `stars`, `rating`, `reviews` and `sponsored`.
- A `stay` site's `url` takes the trip as placeholders: `{checkin}` and `{checkout}` (required),
  written as `yyyy-mm-dd` or in the format after a colon (`{checkin:dd/mm/yyyy}`), and `{adults}`.
  The format is the whole syntax: `yyyy`, `mm` and `dd`. That covers a site that takes dates as
  parameters (Booking.com's `checkin=2026-12-30`) and one that reads them in its search (Google).
- When a site reads a place's nights (`nights`) and they aren't the trip's, its answer says the site
  may not have taken the dates. When the agent names `adults` and the site's URL has no
  `{adults}`, its answer says its prices are for the guests it assumes.
- Google Hotels is the first `stay` site, as data: the dates written into `q` as `dd/mm/yyyy`,
  without `"browser": "user"` (it showed no captcha to an automated browser) and without the
  user's session. An ad and a place with the same name are one place, where the place is.
  An ad alone comes without a price and links to Google's page of the hotel
  (`/travel/hotels/entity/<key>`), not the ad click.

## Alternatives

- Encode Google's `ts`. It carries the dates reliably, but it is a Google protobuf: code for one
  site in core, which the catalog's rule against per-site code forbids, and it carries no guests
  either. (ADR 0032 does it as data in the site file, and it does carry the guests.)
- Hotels as `shop` sites in `search_products`. Its products have no dates, no total and no class,
  and a store needs none of them. Two tools keep each schema small, which every agent reads on
  every turn.
- Guests in `q`. Measured above: it breaks the search.

## Consequences

- Google Hotels can't be asked for more or fewer than its default 2 adults. Its prices for 1 adult
  are usually the same room's; for 3 or more they may be too low, and the answer says so.
- An ad alone links to Google's page of the hotel for Google's own dates, not the trip's.
- Google Hotels answers an automated browser with a captcha at times. The answer reports it as
  for any site, with no places; nothing moves the page to the user's browser.
- A `compare-hotels` prompt, like `compare-prices`, is left for later. It needs the tool to have
  more than one lodging site worth comparing (Booking.com answered ssoxy's profile with a check
  passed off as a page, per the owner's feedback), and a step that opens a place's page for its
  providers' prices, which `fetch` can't read as data yet.
