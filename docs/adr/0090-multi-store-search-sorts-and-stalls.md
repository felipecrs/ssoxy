# ADR 0090: A multi-store search groups a price sort, and reports a stalled read

Status: accepted (2026-12-27). Comes from
[#395](https://github.com/felipecrs/ssoxy/issues/395) and
[#393](https://github.com/felipecrs/ssoxy/issues/393).

## Sort by price: what may not be the product searched comes last

`search_products` with `sort: price` put items the user didn't search first. Sorting `related`
products after the others is not enough: in a live `ssoxy web products "JBL Flip 6" --sort price`
over seven stores (ssoxy 0.17.1), none of 35 items was marked `related`, and the five
cheapest were other products (a JBL Grip, a JBL speaker, a JBL ceiling speaker, a JBL Flip 7 and a
Galaxy Z Flip 6). Each of the five lacks a word of the query.

So a price sort has three groups, each cheapest first: titles that hold every word of the query
(case and accents aside), then titles that lack one, then what a store marks `related`. It is a
sort, not a filter: nothing is dropped, and each store's `per_source` cut is made as before, in the
store's own order. The cost of a wrong call is small and one-sided: a match worded otherwise (a
title without "de", or "1 TB" for a query "1tb") comes after the other matches.

## A stalled read is `timed_out`, and ssoxy does not read it again

A multi-store search failed to read four of eight stores (#393): two tabs "didn't answer in time
(frozen or busy)" and one store got no answer from the extension. Both were `other`, which tells an
agent nothing. They are now `timed_out`, with `retry_after_s`.

ssoxy does not read the page again by itself:

- A stalled read takes about 35 s to fail (25 s for the page to settle, then 10 s for the
  snapshot, `background.js`), and a silent extension 45 s (`host.rs`). A second attempt inside the
  same call adds that again, and
  [MCPProxy cuts a call at two minutes](0023-long-calls-as-tasks.md) by default: several stalls
  could then lose the whole answer, the stores that worked included.
- The agent can retry only what failed (`sources`), with fewer tabs loading at once.
- There is already a limit on tabs at once (four, `TABS` in `browser.rs`). Nothing measured says a
  lower one would help, and it would slow every search. The stalls did not reproduce in two later
  live runs.

Revisit if a run shows that a second read, alone, succeeds where the first stalled.
