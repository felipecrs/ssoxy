# ADR 0102: Rate history is asked for, Booking is a named stay source, points flights stay out

Status: accepted (2026-12-30).

## Context

[#146](https://github.com/felipecrs/ssoxy/issues/146) had three pieces left after
[ADR 0031](0031-flights.md) and the cashback prices: "is today's rate good", Booking.com beside
Google Hotels, and flights priced in points. All three were measured on 2026-12-30 with read-only
page loads.

## Rate history

CompareMania's store pages graph the last five days and, for a signed-in visitor, link to
`/promocao/graficohistorico/<store>`. That page holds two dictionaries in a script, one of cashback
(percent) and one of points (per real), each with a program's `Label` (date) and `Y` per entry.
`?dataInicial=…&dataFinal=…` picks the period: 30 days asked gave 30 days (without it, 8). A
program can have many entries on one day (Cuponomia had 3,033 in 30 days), so a day is its highest,
as the page's title, "best gain per day", says. Today's rate at Booking's Livelo was 4 against a
best of 10 in 30 days; Banco Inter's 6% against a usual 7% and a best of 8%.

A visitor who isn't signed in is sent to the home page, and the store page shows them no link to the
history. So it needs the `extension` method: ssoxy's own browser copies the session in only for a
sign-in wall, which a missing link is not, and with `--method cookies` the store page came with no
link even with the site in `allow`.

So `cashback` takes `history: true` and adds `last_30d` (`usual`, the median; `best`; `days` with a
record) to each offer. It costs a second page load, so nobody pays for it unasked, and a search
with `cashback: true` never reads it. When the page can't be read, the offers are still the answer,
and `skipped` says why. Where the page and the data are is in CompareMania's definition
(`history`); ssoxy reads any site described that way.

## Booking.com

Its search page takes `checkin`, `checkout` and `group_adults`, and each card says the total for the
nights, the taxes beside it and its count of nights and adults ("1 semana" or "2 semanas" for
exactly 7 or 14, "10 diárias" for 10, which the entry's `units` turns into nights), so it is a `stay` entry,
`booking_stays`, in data. It adds two generic things: a `taxes` field, added into `total` (a night's
`price` is then that over the nights, and Google Hotels' prices compare with it), and `rating_max`
for a site that rates out of 10.

It is searched only when named (`sources: ["google_hotels", "booking_stays"]`). ssoxy's quiet fetch
did not read it (it escalated to the browser), and under the extension a site that isn't allowed
there is read by the quiet fetch alone ([ADR 0066](0066-anonymous-first-under-the-extension.md)), so
as a default it would make every `search_stays` partial until the user allowed `www.booking.com`.

## Not built: flights priced in points

No source gave them:

- CompareMania's `/passagem-com-pontos`, its own link, answered HTTP 500, signed out and in the
  user's browser.
- Oktoplus: each search spends the subscriber's quota and needs a reCAPTCHA token
  ([ADR 0031](0031-flights.md)).
- The airlines' own points searches: Smiles came back with no text, from the quiet fetch and from
  ssoxy's headless browser; LATAM's needs the site allowed in the extension, and failed without it.

`value_per_1000` still works for any site file that prices flights in points.

## Alternatives

- Read history on every `cashback` call: a second page load for a question most calls don't ask.
- Read the five days the store page graphs to a signed-out visitor: they are the store's best of
  each kind, not each program's, and five days say little about a usual rate.
- A `cashback_owed` field from the store page's "a receber" lines: they come from CompareMania's own
  diary ("Diário") and not from the programs, and `fetch` of the store's page already returns them.
