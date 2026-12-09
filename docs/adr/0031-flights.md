# ADR 0031: Flights are a `flight` kind, with one-way and round-trip addresses

Status: proposed (2026-12-09)

## Context

The owner asked their agent "pay this flight in cash or in points?", and ssoxy had nothing to
call ([#146](https://github.com/felipecrs/ssoxy/issues/146)). A flight's answer is a route, a
date and maybe a return, and the useful result is the airline, the times, the stops and the
price, in money or in points plus taxes.

Three sources were named. Each was measured on 2026-12-09:

| Source | What it took | Verdict |
|---|---|---|
| Google Flights, `q=Flights to GRU from CNF on 2027-01-15 one way` | Read the route and date; its results and "Os preços estão normais" come in the page's HTML | Built in |
| Google Flights, `… on 2027-01-15 through 2027-01-20` | A round trip, each price for both ways ("Preço total a partir de 713 Reais brasileiros, ida e volta") | Built in, as `round_trip_url` |
| Google Flights, `… returning 2027-01-20`, `… one way 2 adults`, `… for 2 adults` | Left the search unread (no flights), or the passengers ignored | Not used: Google prices 1 adult |
| Oktoplus `buscador.oktoplus.com.br/busca-passagem` | A JavaScript app: its search calls `api.oktoplus.com.br` with an invisible reCAPTCHA token, polls for results, keeps the session in `localStorage`, not cookies, and counts each search against the subscriber's paid quota (`verificar-limites`, `pacote-tokens`) | Not built in |
| CompareMania `/passagem-com-pontos` | Subscribers only; not captured signed in in time | Not built in |

The 2026-12-09 measurements of Google ran as plain HTTP requests: the fifth in a minute got a
"Verifying your request..." page, which a browser passes by running its script.

## Decision

- A `kind` of its own, `flight`, and a tool of its own, `search_flights` (`ssoxy web flight`),
  built as `search_stays` is: every default site side by side, `sort` by relevance or price,
  `per_site` flights each, each site's answer or error.
- A `flight` site's `url` is one way, with `{from}` and `{to}` (IATA codes, checked as three
  letters), `{depart}` (a date, written as a stay's are, `{depart:dd/mm/yyyy}`) and `{adults}`.
  Its `round_trip_url` adds `{return}`; a site without one answers a round trip with
  `unsupported`.
- A flight carries `price` or `points` with `program` and `taxes`, or both; with both, ssoxy
  works out `value_per_1000`, what a thousand points are worth on that flight. A flight with no
  page of its own links to the results page. Each site's answer carries its `price_level`, a
  page field.
- Google Flights is the first `flight` site, as data, without the user's session (www.google.com
  gives it to `/search` only) and without `"browser": "user"`.

## Alternatives

- Oktoplus as a built-in source. Each call would spend the user's paid searches, needs a
  reCAPTCHA token per request that only their own browser's page can get, and holds its session
  where the cookies method can't copy it. A user who wants it can define it once ssoxy can read a
  page that polls an API.
- Flights as `shop` sites. Their results have no route, dates or points, and the tool's schema
  would grow for every agent on every turn, as ADR 0024 found for stays.
- One `url` with an optional `{return}`. A one-way search must say "one way" to Google, so the
  address differs by more than the date.

## Consequences

- Google Flights can't be asked for more than 1 adult; the answer says so when the agent names
  another number. Cabins aren't asked either.
- No built-in source gives points yet: `value_per_1000` waits for a site that prices flights in
  points, which a user's site file can add today.
- Google Flights may answer an automated browser with its "Verifying" page or a captcha at times:
  the answer reports what it saw, as for any site.
