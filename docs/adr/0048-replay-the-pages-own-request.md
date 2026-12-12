# ADR 0048: Read a site's results from the request its page makes

Status: accepted (2026-12-10). Adds a field to the page read of [ADR 0036](0036-extension-protocol-v2.md)
and to the catalog format of [ADR 0039](0039-catalog-format-and-naming-rules.md). Comes from
[#239](https://github.com/felipecrs/ssoxy/issues/239).

## Context

A Shopee search in the user's browser returned 3 to 4 results. The extension reads a page in a
background tab, and Shopee draws the first ~10 of its ~59 result cards at load and the rest only
when they scroll into view, which a hidden tab never does (measured 2026-12-10, #236). Waiting
longer or scrolling didn't draw them. The cards it did draw had no sold count.

A live check in the owner's Brave, signed in to Shopee, found where the data is (#239): the page
fetches `GET /api/v4/search/search_items?...` when it loads, and the answer holds the whole list,
58 and 60 items for two searches, each with name, price, sold counts, rating and shop. The
cards are only a lazy drawing of it. The page's own code signs that request, so calling it with a
plain `fetch` from the extension's isolated world, or from the binary, would be refused; calling it
from the page's own world uses the page's patched `fetch`, which signs it.

## Decision

**A catalog entry may name the request its page makes for its results** (`page_request`: `path`,
`each`, `fields`). Once the page has loaded, the extension runs `replay(path, ms)` in the page's
world (`chrome.scripting.executeScript` with `world: "MAIN"`), which

1. finds the latest resource-timing entry whose `initiatorType` is `fetch` or `xmlhttprequest`, whose
   URL has the page's own origin and a path that ends with `path`, waiting at most 5 seconds for
   the page to make it (it is there once the content is, so this only covers a slow start);
2. calls that URL again with `fetch(url, { credentials: "include" })`, a `GET`;
3. returns the body as text, at most 4,194,304 characters, or the reason it could not (`{error}`),
   and drops an answer whose `url` is of another origin (a redirect led away).

A page that stops the read (a captcha, a sign-in path) is not replayed: it never makes the
request, and the user is needed at once.

The answer is `page.data` (the text) or `page.data_error` beside the page's HTML. The extension
parses nothing: the entry's rules read the JSON in the binary, `each` being a JSON Pointer to the
list and `fields` the `pointer` and `template` rules that a JSON `each` already has, plus one
rule key, `divide`, for a price written in small units (`7836000` is R$ 78,36, rounded to two
decimals). The results are JSON numbers, read with the JSON number style whatever `decimal` the
entry says of its pages (a `261.81` stays 261,81), and the entry's `page` fields don't apply to
them. Shopee's file has no Rust behind it. It reads no `sponsored`: Shopee's ad fields (`adsid` on
45 of 60 items, `display_ad_tag`, `campaignid`, `ads_keyword`) did not match the page's own
"Anúncio" labels when checked, 2026-12-10, so none is a verified ad flag.

**The extension stays small and keeps its permissions.** It is one function and a few lines in
`read_`. It needs no content script and no `debugger`, and the `scripting` and host permissions it
has already cover the sites the user allowed. `replay` only picks entries of the page's own origin that were a `fetch` or an XHR (an image or a
script is not data the page asked for), drops an answer that came from another origin, never reads
the answer, and refuses a path that doesn't start with a single `/`. A same-origin URL that
redirects elsewhere is still called once before its answer is dropped. A node test runs it
against a page of fakes for each of these (`crates/extension/tests/replay.rs`).

**The binary and the extension update apart (ADR 0029).** `request` is a new field of the `read`
message, which an extension ignores when it doesn't know it, and `data` a new field of its answer:
neither changes the `protocol` (2). An extension without the step (0.11 and before) answers no
`data` at all, and ssoxy reads the page's HTML as it always did, with a warning that names the
request and says to update the extension. So does a page that made no such request, an answer
that was refused, and one that is no JSON or has no list at `each`: the entry keeps its `each` and
`fields` for the HTML, and a change on the site shows as a warning and a short list, never as a
failure. A catalog file with `page_request` on an older ssoxy skips the key with the usual warning
and reads the HTML.

## Why not

| Option | Why not |
|---|---|
| A tab in front, or scrolling | A foreground tab draws 59 after scrolling (measured), but it takes the user's screen and focus; the extension reads in background tabs by design. Scrolling a hidden tab draws nothing. |
| The `debugger` permission, to read the network | The main extension never gets it (AGENTS.md): a company's IT review must be able to approve it. |
| A content script to hook `fetch` | The main extension declares none, and a hook must be in place before the page's scripts run: a `world: "MAIN"` script at `document_start` on every allowed site. |
| Calling the API from the binary or the isolated world | The page signs the request with a header its scripts compute; an unsigned call is refused. |
| Reading the HTML's JSON-LD (`ItemList`) | It holds 10 product URLs and no prices. |
| A function for each site in the extension | Every change would wait for a store review. The step knows a path; the sites' names and fields are catalog data. |

## Limits

- **`GET` only.** The resource timing records no method or body, so a site whose list comes from a
  `POST` can't use this. Its `path` is matched as written, with no query.
- **The browser keeps 250 resource-timing entries by default.** A page that loads many files
  before its request may have dropped the entry (`resourcetimingbufferfull`); `replay` then finds
  nothing and says so, and the page's HTML is read. Not seen on Shopee in the live check.
- **Only the extension.** ssoxy's own browser (when the config picks it) reads the HTML
  as before: Shopee loads only in the user's browser, and the others that would need it don't.
  Adding it means running `replay` through the DevTools protocol's `Runtime.evaluate`, as `linked`
  is; nothing here prevents it.
- **The replay is a second request,** with the user's session, to a site the user allowed. It is the
  page's own request, repeated once per read, no more often than the page itself is read.
- **Not measured by this change:** the live replay itself, which needs a browser signed in to Shopee.
  The node test holds `replay` to what it says, and the Rust tests hold the catalog entry to the JSON
  shape of the live check, from a hand-made file with the same field names.
