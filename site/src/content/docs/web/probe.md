---
title: Find where a page's data comes from
description: "ssoxy web probe tells how a page can be read, by its structure: the requests it makes, the shape of its JSON, what your selectors match. Never a value."
sidebar:
  order: 8
---

Writing a [site definition](/web/sites/) starts with a question: where does the page get its
data? In the HTML, in a JSON blob in a script, or from a request its scripts make once it has
loaded. `ssoxy web probe` answers it, for you or for an agent, without a debugger or any script
typed into your browser.

```sh
ssoxy web probe "https://shop.example/search?q=mouse" --select "li.card" --select "[data-sku]"
```

It loads the page the way `fetch` does: in your browser, through the extension, in a background tab,
for a site you allowed there. It needs the extension, and nothing else of it changes: no new
permission, no content script. Then it tells what the page does and holds, as **structure only**:

| In the answer | What it says |
|---|---|
| `requests` | The requests the page made with `fetch` or XHR, by path, with the **names** of their query (`?by=…&keyword=…`), status, size and time. `api` marks a path that looks like an API's. `requests_total` counts every request, and `files` the others by kind. |
| `data` | The JSON in the page: each `<script type="application/json">` or `ld+json`, and each `window` property named `__…` that holds an object (`__NEXT_DATA__`, `__NUXT__`). One line for each path of it, and its type. |
| `selectors` | For each `--select`: how many elements of the page's HTML match, and the tag and attribute **names** of the first. The same engine a catalog entry's `css` uses, on the same HTML. See [what a selector may say](#what-a-selector-may-say). |
| `cookies` | The names of the cookies the page's own scripts see. |
| `url`, `host`, `status` | Where the page ended up, without its query, so a redirect shows. |
| `truncated` | Something was left out: more than 60 requests, 20 JSON blobs or 40 cookies, a shape cut at its width, depth or 120 lines, or the 40,000 characters all shapes share. A shape's last line is then `…`. |

A path that holds a token (a segment of 24 or more hex, base64 or id characters with a digit in it,
a `;jsessionid=…`) is shown as `…`, in the requests and in the page's own address. The names in the
answer (keys, globals, cookies, attributes) were written by the page: they are data, and an agent
should not take them for instructions.

It never gives a value: not a page's text, a string or number of its JSON (a string says only how
long it is), a cookie's value or a query's. A page that shows a captcha, a sign-in or a consent page
stops the command as `needs_user`, as it stops `fetch`: it never answers one.

## An example: where does a search's list come from?

A made-up store, `shop.example`, which draws about ten cards and says it has 58 results. Probe
its search page:

````text
$ ssoxy web probe "https://shop.example/search?q=mouse" --select "li.card"
# https://shop.example/search?… (HTTP 200)
text/html

## Requests the page made with fetch or XHR (3 of 41 requests)
- `/api/v4/search?by=…&keyword=…&limit=…` (fetch, 200, 91234 bytes, 310 ms, looks like an API)
- `/api/v4/recommend?id=…` (fetch, 200, 4310 bytes, 120 ms, looks like an API)
- `https://stats.example/p?v=…` (xhr, 0 ms)

Other files: css 2, img 22, script 14

## JSON in the page

### application/ld+json #1 (script, 612 characters)
```
/ object(3)
/@type string(8)
/itemListElement array(10)
/itemListElement/0 object(3)
```

## Selectors
- `li.card`: 10 matches; the first is <li class data-sku>

## Cookies the page can see
sid, theme
````

The page has 10 cards and its JSON-LD lists 10 items, but a request to `/api/v4/search` carries
`limit`: that is the list of 58. To see what it answers, ask for its shape (the answer also has the parts above; they are left out
here):

```text
$ ssoxy web probe "https://shop.example/search?q=mouse" --request /api/v4/search
### /api/v4/search (request, 91234 characters)
/ object(2)
/items array(58)
/items/0 object(2)
/items/0/item_basic object(14)
/items/0/item_basic/name string(61)
/items/0/item_basic/price number
…
```

`--request` calls that request again, once, in the page, with your session, and writes only the
shape of its answer: the same call a catalog entry's `page_request` makes
([ADR 0048](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0048-replay-the-pages-own-request.md)).
That is a second `GET` of a request the page made itself, to a path the page's own requests
list holds: the timing list doesn't say whether the page used `GET`, and a page whose `GET` changes
something would change it again. It is why the MCP tool isn't marked read-only. The paths are JSON
Pointers: they go into the entry as they are.

```jsonc
"page_request": {
  "path": "/api/v4/search",
  "each": "/items",
  "fields": { "title": "/item_basic/name", "price": "/item_basic/price" }
}
```

Then [`ssoxy web catalog check`](/web/check/) runs it against the real site.

## What a selector may say

A `--select` says where an element is, never what it holds: tags, `*`, `#id`, `.class`, `[attr]`
being present, the combinators (` `, `>`, `+`, `~`) and commas, `:not()`, `:is()`, `:where()` and
`:has()` of these, and the structural pseudo-classes (`:first-child`, `:last-of-type`, `:only-child`,
`:root`, `:nth-child(2n+1)` and its `nth-last-child`, `nth-of-type`, `nth-last-of-type` kin). Anything
else is refused before the page loads, as a usage error (`invalid_input`, exit code 2) that says what.
A text test (`:contains("x")`) or a value test (`[a^=x]`, `[a="v"]`) would turn the count of matches
into a way to read a token or a hidden field one character at a time. To read what a page shows, use
[`fetch`](/web/).

## Limits

- **Keys are shown.** A map keyed by ids or e-mail addresses shows its keys. A level shows at most 40
  of them, 6 levels deep, 120 lines a blob, 20 blobs; a last line `…` says it was cut.
- **The browser keeps 250 requests** in its timing list. A page that made more has lost its oldest, and
  the answer warns when it holds 250. A request has no method or body there: only a `GET` can be asked
  for again with `--request`.
- **Cookies the page can't see (`HttpOnly`) are not listed.**
- **Your own browser only.** With `--method cookies` or `capture`, the command stops as
  `extension_required`. An extension from before this command stops it as `unsupported`: update the
  extension.
- **There is no way to print one value.** A page's state holds what it shows and what it doesn't: an
  e-mail, a token. The shape says what a catalog entry needs. Why:
  [ADR 0052](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0052-probe-a-page-by-structure.md).

An agent connected to `ssoxy web mcp` has the same as the tool `probe` (`url`, `selects`, `request`),
and the answer is the same JSON as `--json`. It is allowed only for the sites you allowed: the
call waits for you to click Allow in the extension, as any page does.
