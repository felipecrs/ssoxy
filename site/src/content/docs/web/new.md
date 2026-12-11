---
title: Draft an entry for a new site
description: "ssoxy web catalog new drafts a catalog entry from a results page of a site that isn't in the catalog: where the results are, a test case, and a saved page to check it by offline."
sidebar:
  order: 9
---

[Adding a site](/web/sites/) starts from a blank file. `ssoxy web catalog new` starts it for you: it
reads a results page of the site and drafts the entry that would read it, with a test case and a
saved page to run that case against.

1. Search the site, in your browser, for something that has results: `mouse`.
2. Copy the address of the results page.
3. Run:

```sh
ssoxy web catalog new "https://shop.example/search?q=mouse&page=1" --query mouse --dry-run
```

`--query` is what you searched for: ssoxy finds it in the address and writes `{query}` there. It
loads the page the way [`fetch`](/web/) does: in your browser, through the extension, for a site you
allowed there, waiting for you to allow it. A captcha, a sign-in or a consent page stops it
(`needs_user`): it never answers one. It needs the extension (`--method extension`), like
[`probe`](/web/probe/).

## What it drafts

It tries the ways an entry can read results and keeps the one that reads the most of them from the
page it has:

| Source | When | What the entry says |
|---|---|---|
| `schema` | The page describes its results as schema.org `Product` or `Article` items | `each: {"schema": "Product"}`. No `fields`: they are the kind's usual ones. |
| `markup` | The page repeats an element for each result, with a link and a title in it | `each` a selector (a `data-testid` or the classes a person wrote, never `css-1x2y3z`), a selector for `title`, `url`, and `price` (a `shop`) or `snippet` |
| `script` | The page's JSON (`__NEXT_DATA__`) holds a list of objects with a title | `each: {"script": "^\\s*", "pointer": …}` and a pointer for each field |
| `request` | None of those reads a result, and the page asked its own server for a list | A `page_request` ([ADR 0048](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0048-replay-the-pages-own-request.md)), from the shape of the answer. ssoxy loads the page once more for it. |

Whichever it picks, it runs the entry it wrote on the page and counts the results that have every
field of the `test` it wrote (`min` is half of them, between 1 and 5). Tried on the pages saved for the built-in
sites, 9 of 12 give a draft that reads its own saved page: it is a first draft, not an entry that
ships. What it could not do comes back as `could_not`: the parameters it left out of the address
(a session id, a signed link), paging, a currency a bare `$` doesn't name, a price a site writes in
small units, a list with no link in it, a `page_request` whose values it never saw.

```text
$ ssoxy web catalog new "https://shop.example/search?q=mouse&sid=…" --query mouse --dry-run
// A first draft from `ssoxy web catalog new`: https://ssoxy.felipecrs.com/web/new/
{
  "entries": [{
    "id": "shop", "name": "Shop", "kind": "shop",
    "test": {"query":"mouse","min":5,"fields":["title","url","price"]},
    "url": "https://shop.example/search?q={query}",
    "ready": "li.card",
    "each": "li.card",
    "fields": {
      "title": "h3",
      "url": {"css":"a[href]","attr":"href"},
      "price": "span.price"
    }
  }]
}

To finish:
- the prices' sign names no currency (a bare `$`): add `currency`, such as "USD"
- paging: the draft reads the first page only; add `paging` for the rest
```

(The id `shop` and the site are made up.)

## Saving it

Without `--dry-run`, it shows the draft and `could_not`, and asks whether to save two files in your
catalog folder (`ssoxy web catalog list` says where): `<id>.jsonc`, the entry, and
`fixtures/<id>.html`, the saved page. Nothing is written before you say yes, and a file that is there
is replaced only if you say so in a second question. `--yes` is for a script with no terminal: it saves
without asking, and fails with `invalid_input` if either file exists (remove it, or pick another
`--id`). `--id` also names the entry: by default it comes from the host (`www.shopee.com.br` is
`shopee`), and an id the catalog has already is refused.

```sh
ssoxy web catalog new "https://shop.example/search?q=mouse" --query mouse
ssoxy web catalog check shop              # the real site, in your browser
ssoxy web catalog check shop --saved      # the saved page, with no browser and no network
```

`check --saved` runs the entry's case against its saved page and says `works` or `broken` as a real
run does: for the entries of your catalog that have one. If you send the entry to the catalog as a
built-in, the saved page goes in `crates/webtools/tests/fixtures/` and in the list of
`tests/site_cases.rs`, which the tests run.

## What is in the saved page

Not the page. It is rebuilt from it with what the draft reads: the first ten results, and in each
the elements the fields read with their text, the elements above them with their tag, id and class,
and the attributes the entry's selectors name. No script, form, field, style or comment. An address
in it has no query or fragment, and a long token-like piece of its path is `…`. A list in a script
keeps its first ten objects with only the keys the fields read.

That leaves what a result's own text says. A result may show your name, your city or a "recommended
for you" line: ssoxy shows the draft and the size of the saved page before it asks, and you should
read the file before you share it (in an issue, in a pull request). It reads no cookie, and a cookie
value is never in the draft or the saved page. The local log records `web catalog new`, the host and
how it ended, never an address, a query or a selector ([ADR 0044](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0044-rotation-reader-and-events.md)).

## For agents

`--json` prints the usual [envelope](/reference/for-agents/): `data` has the `draft` (the entry file as
text), `source`, `results` and `complete` for the saved page, `min`, `could_not`, and `written` when
it saved. An agent can run `--dry-run --json`, edit the draft and give it to the user. It has no MCP
tool: what it saves is for you to confirm. The decisions are in
[ADR 0055](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0055-draft-an-entry-from-a-page.md).
