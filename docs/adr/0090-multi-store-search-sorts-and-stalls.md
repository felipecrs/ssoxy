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

So a price sort has three groups, each cheapest first: titles that hold every word of the query,
then titles that lack one, then what a store marks `related`. It is a sort, not a filter.

Each store's `per_source` cut takes the same groups in that order, each group in the store's own
order. Cut in the store's order alone, a live search with `--per-source 5` showed no JBL Flip 6
from Amazon: its first five were other JBL products, though six of the 40 on its page were Flip 6.
A sort by relevance keeps the store's order, matches before `related` ones, as before.

A word is held however it is written, by rules that are the same for every store
(`holds_every_word`, which also decides what on a "nothing found" page is a match all the same):

- case and accents don't count;
- two words written as one do ("1 TB" holds "1tb"), though two numbers are never run together;
- so does a plural in "s" or "es";
- a number's thousands mark doesn't count ("10.000mAh" holds "10000mah"), and a decimal stays one
  number: "1,5L" is not "15L", and "Bluetooth 6.0" is not a "6".

The rules read titles only, so an accessory or another model whose title holds every word ("Capa
Case para JBL Flip 6") is in the first group too. Telling those apart would take lists of
categories or models in each language, which ssoxy doesn't keep. The opposite mistake costs
little: a match worded otherwise (a title without "de") comes after the other matches.

## A stalled read is `timed_out`, and ssoxy does not read it again

A multi-store search failed to read four of eight stores (#393): two tabs "didn't answer in time
(frozen or busy)" and one store got no answer from the extension. Both were `other`, which tells an
agent nothing. They are now `timed_out`, with `retry_after_s`, and so is a tab the browser froze. A
native host that died or closed the connection is not a timeout and stays `other`.

ssoxy does not read the page again by itself:

- A stalled read takes about 35 s to fail (25 s for the page to settle, then 10 s for the
  snapshot, `background.js`), and a silent extension 45 s (`host.rs`). A second attempt inside the
  same call adds that again: two such reads take 70 to 90 s, within
  [the 100 s a call's loads get](0091-a-call-answers-before-its-host-gives-up.md) but past the
  60 s some hosts give a call.
- The agent can retry only what failed (`sources`), with fewer tabs loading at once.
- There is already a limit on tabs at once (four, `TABS` in `browser.rs`). Nothing measured says a
  lower one would help, and it would slow every search. The stalls did not reproduce in two later
  live runs.

One cause did reproduce in a lab (headless Chrome 159 on Windows, 16 logical cores, the
extension's `readPage` on a local 320 KB page, 2026-12-27). Chrome runs a background tab at the
`Idle` priority class, so it gets almost no CPU while every core is busy. The page read in under
1 s on a free machine. With 16 busy processes, two of four reads at once stalled, in each of three
runs. In two of those runs the stalled ones were read again with the cores still busy: read
together, both stalled again; read one at a time, one stalled again and the other was served after
33 s.

So a second read can succeed under the same load: here one of four did, after 33 s more. ssoxy
still leaves it to the agent. One success in two reads alone is too few to decide on: revisit with
more runs, or runs in a real browser.
