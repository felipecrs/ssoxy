# ADR 0055: Draft an entry from a page

Status: accepted (2026-12-10). Builds on [ADR 0034](0034-check-the-catalog-against-the-real-web.md)
(a site's case), [ADR 0048](0048-replay-the-pages-own-request.md) (`page_request`) and
[ADR 0052](0052-probe-a-page-by-structure.md) (`web probe`). The last open idea of
[#178](https://github.com/felipecrs/ssoxy/issues/178): `ssoxy web catalog new`, the issue's
`web new`, under `web catalog` with `add`, `check` and `list`.

## Context

A site that isn't in the catalog takes a person an hour: find where the results are, write the
selectors, write a case, save a page to test it against. `web probe` answers the first question and
nothing else. The pieces of the rest are in the code already: the same reader that reads an entry
later (`Site::read`), the same judgment that `web catalog check` makes of it (`Case::judge`), the
forms an entry's `each` takes (CSS, schema.org, a script's JSON, ADR 0048's request).

## Decision

**`ssoxy web catalog new <url> --query TEXT` drafts an entry, and writes it only after a yes.** The
person searches the site for `TEXT` in their browser and passes the address of the results page.
The command loads it as `fetch` and `probe` do: in their browser, through the extension, for a site
they allowed, waiting for the allow (ADR 0049), stopping at a captcha, a sign-in or a consent page
(`needs_user`, never answered). It needs the extension, like `probe`: the page the person would
see is what is read. The extension is not changed: the step is the probe's.

**The draft is generic, and read back before it is shown.** It looks, in this order, for the ways an
entry reads results, and keeps the one whose entry, run on the page that was read, has the most
results with every field of its case:

| Source | Found from | Entry |
|---|---|---|
| `schema` | schema.org `Product` or `Article` items in the page | `each: {"schema": …}`, no `fields`: the kind's usual ones |
| `markup` | siblings, or elements anywhere, that share a role attribute (`data-testid`…) or classes, each with a link of its own | `each` a selector, `title`, `url`, and a `price` (a `shop`) or a `snippet` |
| `script` | JSON that is all of a script's text (`__NEXT_DATA__`), by the shape of its lists: three or more objects with a title-like key | `each: {"script": "^\\s*", "pointer": …}` and a pointer for each field |
| `request` | only when none of the others reads a result, and a second page load for it: the largest API request of the page (probe's `requests`), called again once with `request` (ADR 0048) for the shape of its answer | `page_request`, with its list and fields |

The classes that a selector may use are those a person wrote: letters, `-` and `_`, no digits
(`css-1x2y3z` and `sg-col-4-of-12` are build output). A field's selector is the first, from most to
least specific, that a draft's items give a value in at least 70% of them, and mostly different
ones. Tried on the pages saved for the built-in sites with each site's own sample query
(`tests/draft_fixtures.rs`), 9 of the 12 results pages give a draft that reads its own saved page
back with at least its case's `min` results (Google, Bing, DuckDuckGo, Amazon, KaBuM and Magalu among
them; KaBuM's and Magalu's drafts have the same `each` and list pointer as the built-in entries);
Mercado Livre (its list is an inline call, not JSON), AliExpress and Google Shopping give none. That is the measure of
"a first draft": it is where a person starts, not an entry that ships. Each of the 12 took under a
second in a debug build.

**What it could not do is part of the answer.** `could_not` lists it: the parameters of the address
it left out, paging, a currency a bare `$` leaves open, a price a site writes in small units, a
list with no address in it, a page request whose values it never saw. A draft that finds nothing is
`not_found`, and says what to try (`web probe`, the docs).

**A saved page, so `web catalog check <id> --saved` runs with no browser.** It is not the page: it is
a page rebuilt from the page with only what the draft reads, which is what answers the privacy
question (below), and it is read back with the entry: a draft whose saved page doesn't give its
results back says so and keeps no saved page. `check --saved` runs each entry's case against
`fixtures/<id>.html` in the user's catalog, with the same judgment and the same report as a real run
(`method: saved page`), exit codes included. A contributor of a built-in entry moves the file to
`tests/fixtures/` and adds it to `FIXTURES`.

**What the saved page keeps.** The first ten results, and of each result only the elements the
draft's fields read (the field's own element with its text, and the elements above it up to the
result, with their tag, id and class), plus the attributes a field or the `each` reads. No script,
form, field, style, comment or other attribute; an address has no query and no fragment, a long
token-like segment of its path is `…`, and a `data:` or `javascript:` address is empty. For
`schema` it is the first ten items with only the leaves the kind's fields read, at their paths
(`/name`, `/offers/price`: not a seller's object, reviews or a description); for `script` the first
ten objects of the list with only the values the fields read, and nothing else of the script, not
the script's `id`. Every address in them (`url`, `@id`, an offer's) is written without its query
and fragment, as in `markup`, and tests plant a query and a token in each source and in a nested
offer to hold that. The review of the draft is a warning in every answer, `--yes` and `--json`
included, and `--dry-run` prints the saved page too. A page can
still show the user's own name or place in a result ("for you in São Paulo"), and a cookie or a
token can sit in a result's text: so the command shows the draft and the size of the saved page
before asking, and says to read it before sharing it. Cookie values are never in it: ssoxy reads
none for this, and the page's scripts and attributes where one could be are left out. The probe's
rules hold for what it reports (names, never values) and for the log: a `web catalog new` line
has the command, the host of the page and how it ended, never the address, the query, a selector
or the draft.

**It asks before it replaces a file, and `--yes` never replaces one.** The prompt is on a terminal (stderr), shows the
draft and `could_not`, and asks to save the entry and its saved page. A file that is already there
is a second question; with `--yes` (a script, no terminal) it is `invalid_input`, never a
replacement: the person removes the file first. Without a terminal and without `--yes` it is
`declined`. `--dry-run` prints the draft on stdout and writes nothing. An id that an entry of the
catalog has, built in or the user's, is refused: `--id` picks another.

**The address.** The sample query becomes `{query}` (or `{query:slug}` in a path); a parameter
stays when its value is a word, a number or an id of up to 24 characters and its name does not say
it is a person's (`id`, `uid`, `user`, `email`, `token`, `session`, `key`, `auth`…): `?page=1&sort=price`.
The rest are named in `could_not` and left out. What stays is listed there too, with the path
when it has more than the search's, for the person to read: a short value can still be theirs
(`?profile=felipe`). An address whose path holds a token-like segment is refused. When the site
sends the browser to another host, the entry is for that host and its address, if it holds the
query, and `could_not` says so. An id Windows reserves for a device (`con`, `nul`, `com1`) is
refused.

**Writing.** The checks that don't need the page (a terminal to ask at, or `--yes` and a file
that is there) come before it loads. The saved page is written first, each file created and never
opened over one that appeared meanwhile, and removed again if the entry can't be written: no entry
is left whose case has no page. A replaced file is not restored if the second write fails.

**The contract.** `web catalog new` is in `CONTRACTS` (`loads_pages`, `writes_files`, `asks_user`)
with a golden, `web catalog check --saved` loads no page. No new code: `invalid_input` (a query the
address doesn't hold, an id that is taken, a file that is there), `extension_required`, `not_found`
(no list in the page), `declined`. The log records `web catalog new` like `web probe`. The MCP
server has no tool for it: what it writes is for a person to confirm.

## Why not

| Option | Why not |
|---|---|
| A tool for agents that saves the entry | A file in the catalog loads hosts with the user's session, and the person confirms every one (ADR 0030). An agent can run `--dry-run` and edit the draft; the person adds it with `web catalog add` and its own prompt. |
| Keeping the page as the browser returned it | A page holds the session's scripts, tokens in inline state and the name of the user: ADR 0044's rule about values holds for a file as for a log. Rebuilding it from what the draft reads is the least that is enough to run the case. |
| A fixture of a `page_request`'s answer | ssoxy never has its values: the extension hands over only the shape (ADR 0052). The draft says so, and `check` runs it live. |
| A rule per site | The core stays generic (AGENTS.md): every source above works from what a page says of itself. `no_site_in_code.rs` holds. |
| A heuristic that ranks by a model | Slower, not repeatable, and a model's choice can't be run again by the next contributor. The ranking is by what the entry does on the page: its complete results. |

## Limits

- **A first draft, not an entry that ships.** 9 of 12 saved pages is the measure; a live site is
  heavier. The `check` and the person finish it.
- **One page.** It reads the page the person gave. A site whose results page differs for a
  signed-in user or another country drafts for the one it was shown.
- **`script` sources are JSON that begins the script's text.** A list in an inline call
  (`_n.ctx.s["nr"].q({…})`) or one a script builds is not found (Mercado Livre).
- **The probe's shapes reach 6 levels and 120 lines**: a list under a deeper path (KaBuM's is the
  ninth level) is out of their reach, so the draft reads the page's own JSON scripts too, to 10
  levels and 300 lines.
- **Not run against a live site.** The tests use saved pages and canned probe answers; the first
  real run is the maintainer's.
