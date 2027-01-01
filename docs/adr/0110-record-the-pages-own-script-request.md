# 0110. Record the answer the page gets to its own script request

## Problem

A product page can sell several variants, each with its own price and stock, and show one.
[AliExpress](https://pt.aliexpress.com/item/1005005292676126.html) is the case of
[#461](https://github.com/felipecrs/ssoxy/issues/461): an agent loaded a page per variant, with
ids it had guessed. The list comes from the page's `mtop.aliexpress.pdp.pc.query`, signed by the
page, and replaying it ([ADR 0048](0048-replay-the-pages-own-request.md)) doesn't reach it: that
calls `fetch` and XHR requests of the page's own origin again, and this one is a script
(JSONP) on another host.

## Decision

A site's `product.capture` names the path of that script. The extension, asked with
`read.capture`, injects a recorder into the page's own world with `chrome.scripting`
(`injectImmediately`), from the moment the tab is sent to the page, and again on each settle poll,
since a redirect is a new document. A `MutationObserver`, and one pass over `document.scripts`,
finds the script and wraps the page's `callback`, which still runs. The read then waits up to 5
seconds for an answer to every request seen, and hands the last as `data`, as a replayed request
is. No new permission, no content script, no request of its own.

The binary reads the answer with the fields a site file gives, and two new rule keys: `lookup`, a
pointer into the whole answer for what a variant names by id, and `split`, for the ids one value
holds. A JSON Pointer step `key=value` picks that entry of a list.

## Evidence (2027-01-01, before building)

One load of the listing above, in headless Chrome 159.0.8154.113 on a fresh temporary profile,
with a prototype of the recorder in an unpacked extension and the DevTools network log. No
captcha or bot check appeared.

| Measured | Result |
|----------|--------|
| How the data arrives | A `Script` request to `acs.aliexpress.com/h5/mtop.aliexpress.pdp.pc.query/1.0/` with `callback=mtopjsonpN` |
| First answer, with no token cookie | `FAIL_SYS_TOKEN_EMPTY`, and the page asks again 20 ms later; the second answer, 67,122 characters, succeeds |
| Arming | `executeScript` every 20 ms from `tabs.update`: refused on `about:blank`, in after 33 tries and 801 ms, with the document still `loading` |
| Order | The recorder was in at 805 ms of the page's clock, the first script element at 1,040 ms; both callbacks were wrapped and both answers recorded |
| The answer | 9 entries in `SKU/skuPaths`, their prices in `PRICE/skuPriceInfoMap` as text (`R$22,81`), the currency in `GLOBAL_DATA/globalData/currencyCode` |

Two things the field names taken from other people's code had wrong or didn't say: a price has no
number and no currency of its own, and `skuId` is a number that JavaScript has rounded, so two
variants share one. Only `skuIdStr` tells them apart.

`crates/webtools/tests/fixtures/aliexpress-variants.json` is that answer, cut to the keys read,
with nothing of the visitor in it.

Then with the code as built: one more load in the same setup, calling the extension's `read_`
(its native host renamed, so it reaches no ssoxy), gave a `data` of 67,058 characters with
`SUCCESS` and 9 variants, and no `data_error`, in 11.7 s. The site file reads that answer to the
fixture's variants and prices.

Not verified on this listing: that a variant's `url` opens that variant. The design study saw it
once on item 32992227812, where `pdp_ext_f` with `sku_id` 66940265509 selected `15mm Plum`, and
`20mm Plum` without it. A check of the listing above on 2027-01-01 stopped at its first load, the
page without a `sku_id` as the control: it selected `Micro M` and held a bot-check element
(a `baxia` dialog or `punish` frame), so no variant URL was opened.

## Consequences

- Only the extension does it. ssoxy's own browser, the quiet fetch and an older extension list
  the one variant the page describes, with a warning. `MIN_EXTENSION` is 0.25.0.
- Chrome doesn't promise that `injectImmediately` runs before the page's scripts. A page that asks
  and is answered before the recorder is in gives no answer, and the warning says so. A tab kept
  for the user at a captcha is read after the page has loaded, so it can miss the answer too.
- The page can see the wrapper, and can change what is kept: the answer is untrusted, as the
  page's HTML is. It is never logged.
- The field names are those of one listing. A listing that keeps its variants or prices elsewhere
  gives a warning, not an error. The page's own product stands where it describes one; where it
  describes none, variants without a price are listed as they are. A listing that keeps only the
  option names elsewhere lists its variants without them.

## Rejected

- Clicking each option: `fetch` is read-only.
- Signing the request in the binary: code for one site, and requests no page makes.
- `chrome.scripting.registerContentScripts`: a content script, which the extension declares none of.
