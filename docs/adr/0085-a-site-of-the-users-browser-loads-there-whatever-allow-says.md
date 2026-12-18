# ADR 0085: A site of the user's own browser loads there, whatever `allow` says

Status: accepted (2026-12-17, issue #375). Settles what [ADR 0081](0081-own-browser-loads-google-duckduckgo-and-booking.md)
left open: the guard of `"browser": "user"` that ran only for a host in `allow`, and the lookup of a
page's mark by host. Builds on [ADR 0017](0017-web-tools.md) (the mark),
[ADR 0030](0030-extension-loads-every-page.md), [ADR 0040](0040-one-allow-list.md) (`allow`),
[ADR 0066](0066-anonymous-first-under-the-extension.md),
[ADR 0068](0068-the-browser-that-loads-the-pages-is-not-the-one-the-session-is-in.md) (`render`) and
[ADR 0069](0069-screenshot.md).

## Context

`"browser": "user"` on a catalog entry does two jobs in the texts that describe it:

1. The site loads only in the user's own browser, through the extension: ADR 0017 ("ssoxy never asks
   Google only to get its captcha"), the catalog docs ("they load only through the extension"), the
   `extension_required` row of the errors page, and the comments of the entries that carry it
   (Casas Bahia and Magazine Luiza: "ssoxy's own profile gets HTTP 403 with an empty page; the
   user's browser gets the results", measured 2026-12-05; Shopee: a bot check; Google Shopping:
   captcha, 2026-12-17).
2. The session never goes to a browser that isn't the user's. That is `allow` and `session_paths`
   (ADR 0040), which hold for every site, marked or not.

The guard in `Web::visit_as` (`crates/webtools/src/tools.rs`) did the first job only for a page that
could get the session: `via == Via::Own && backend == Backend::User && !isolated`, with
`isolated = redirect || !permitted || !session_path`. Under `cookies` and `capture` the session
scope is the user's `allow` list alone (`Web::new`), so with the default config, an empty `allow`,
every page is isolated and the guard never ran: a marked site loaded in the quiet fetch, or in a
private context of ssoxy's own browser. Putting its host in `allow` made the guard run, and the same
site failed with `extension_required`. ADR 0081 measured it on 2026-12-17 (DuckDuckGo: 10 results
out of `allow`, refused in it) and left the marks that remain exposed. Issue #375 asks for one
meaning.

Two more holes came from the same lookup of the mark:

- `Sites::backend(host)` took the first entry on a host. Google, Google Shopping, Google Hotels and
  Google Flights share `www.google.com`: since ADR 0081 took Google's mark off, a `fetch`,
  `screenshot` or `search_website` of a Shopping address (`/search?q=…&udm=28`) was Google's, with no
  mark.
- An entry of actions only has no `url`, so no host mapped to it: a `fetch` of Epic's or Méliuz's
  host had no mark, and under the extension, outside the user's `allow` and the catalog's hosts, it
  was a page that ssoxy's quiet client may read with no session (ADR 0066).

## Decision

**The mark means the site's pages load only in the user's own browser, through the extension,
whatever `allow` says.** The second job needs no mark and keeps its own gate.

Why this meaning and not the other: the second job is what `allow` and `session_paths` already do
for every site, so the mark would add nothing to it; the first is what every text above says and
what each entry's comment measured (a headless browser or ssoxy's quiet fetch is turned away). With
the mark meaning only "no session in a headless browser", a marked site would load there with none,
which is what the measurements show failing (a captcha, a 403, a bot check), and `allow` would stay
the switch that flips a site's behavior, which is the bug. `Web::chosen` and an action's `ready_via`
already read the mark the first way, whatever `allow` says; only the guard of a page load did not.

- The guard is `via == Via::Own && backend == Backend::User`. Under `cookies`, `capture` and
  `extension` with `render`, a call that loads a page of a marked site fails with
  `extension_required`, in `allow` or out of it, on a path of its `session_paths` or off them, and
  with no quiet fetch first. A search with no site named leaves it out and lists it in `skipped` (it
  already did, whatever `allow` says: `Web::chosen`), and `ready_via` already refused its actions the
  same way.
- **A page is of the site whose address it fits.** `Sites::owner(url)` takes the sites on the
  page's host, and of them the one whose `url` the page fits best (`Site::fit`); `Sites::backend`
  is that site's `browser`: the number of the
  template's fixed parts, a path with no placeholder and each query parameter with a fixed value,
  that the page has too, and 0 when it lacks one. The first site on the host wins a tie, so a page
  that fits none is the first site's, as before. Google's `url` has `/search`, Google Shopping's
  `/search` and `udm=28`, so `/search?q=x&udm=28` is Shopping's and `/search?q=x` is Google's. No new
  key: the address the entry already has says it, and nothing in Rust names a site
  (`no_site_in_code`).
- **An entry of actions only has its actions' origins.** `Site::covers(host)` is the hosts of its
  `session` and of its actions' `origins`, so Epic's and Méliuz's hosts are theirs, and marked.
- **A hop is a page of its own site.** When the user's browser is sent on to another site, `visit_on`
  looks the target's mark up again, as `visit_as` does for a link it unwraps; the first page's mark
  no longer stands for it. It goes both ways: a hop to a marked site is never read with no session,
  and a hop from a marked site to an unmarked host the extension refuses may be (see Consequences).
- **The refusal names the site**, and its host when that differs: `Google Shopping turns automated
  browsers away (on www.google.com)`, where it named the host, `www.google.com`, which a Google search
  loads from without trouble. The code (`extension_required`) and the advice are the same, and
  `screenshot`'s `unsupported` says it the same way.
- **`screenshot`** takes its picture in ssoxy's own browser, also under `extension`
  ([ADR 0069](0069-screenshot.md)): a marked site has none, in `allow` or out of it. It is
  `extension_required` under `cookies`, and `unsupported` under `extension`, with the advice to
  `fetch`; a host out of `allow` used to be pictured in ssoxy's own browser.

### Under the extension

`extension` with no `render` loads every page in the user's own browser (ADR 0030), by design:
`Browse::open` there is the extension's tab, and `visit_as` has nothing to refuse. A marked site
differs from another only in that ssoxy's quiet client never reads it with no session while the
extension refuses it (`may_load_without_session`, ADR 0066): the call waits for the user to allow
the site in the extension, as for any page of a site the user must allow. A page of a catalog host
that may carry the session (its path is in `session_paths`, or the entry lists none) is not
`isolated` under `extension`, so it never had a quiet read. The two that did, for want of a mark,
were a `fetch` of an action-only site's host (it is no catalog host: Epic's, Méliuz's) and the page
a hop led to, whose mark was the first page's. Both are marked now. The one place a marked site still loaded in ssoxy's own browser under `extension` was
`screenshot`, above. Every other tool loads through the user's browser there, and `probe` and
`draft` refuse any other.

### What it changes

The cases of a marked site, before and after (`E` is `extension_required`):

| Page of a marked site | Host in `allow` | `cookies`, `capture`, `render`: before | after | `extension`: before | after |
|---|---|---|---|---|---|
| its search, a page on its `session_paths` | yes | E | E | the user's browser | same |
| the same | no | quiet fetch, then a private context if the page needs scripts | E | the user's browser | same |
| a page off its `session_paths`, a redirect | yes | quiet fetch or a private context | E | the user's browser (a redirect: no session) | same |
| the same | no | the same | E | the user's browser | same |
| a Google Shopping address | yes or no | Google's page (no mark) | E | the user's browser | same |
| the host of Epic or Méliuz | yes or no | no mark: loaded | E | quiet client, no session | the user's browser, once allowed there |
| a hop to such a host | yes or no | no mark: loaded | E | the first page's mark | its own |
| `screenshot` | yes | E | E | `unsupported` | same |
| `screenshot` | no | a picture, in a private context of ssoxy's own browser | E | a picture, in ssoxy's own browser | `unsupported` |

### What was measured

By the tests, over the fakes, never a live site. Each new test fails with its part of the change
taken out, one part at a time, the rest in place:

| Taken out | Tests that fail | Count |
|---|---|---|
| the guard runs again only when `!isolated` | the marked site loads nowhere else, whatever `allow` says; no picture in `allow` or out of it; Shopping address refused; Epic's host refused | 4 |
| `backend` looks the host up, first site, as before | the `backend` table of addresses; Shopping address; Epic's host refused; the extension's quiet read of Epic's host; the hop | 5 |
| the hop keeps the first page's mark | the hop to a marked site; the hop from one to an unmarked host | 2 |
| the refusal names the host, as it did | the Shopping address, the Casas Bahia picture, Epic's host and the `unsupported` picture message, which assert the site's name (not run: the old text names the host) | 4 |

The whole suite of `ssoxy-webtools` passed with the change, and none of its older tests held the old
behavior, so nothing that was tested loaded a marked site in ssoxy's own browser.

What each flow was worth, from the measurements already in the repository (2026-12-17, ADR 0081,
empty `allow`, throwaway config): Google Shopping showed a captcha, Casas Bahia a bot check, Magazine
Luiza answered HTTP 403, and Shopee answered `unfinished`. None of the four marked searches worked
with the host out of `allow`, so none of them is lost; Facebook Marketplace reads a signed-in page,
which ssoxy's own browser never has. A page that is not a search (a product page, a login page) of
those hosts was not measured: it may have loaded in the quiet fetch and now doesn't.

## Consequences

- Breaking, before 1.0 (nothing is migrated): under `cookies`, `capture` and `extension` with
  `render`, `fetch`, `screenshot`, `search_website` and a named `search_products` source of Casas
  Bahia, Magazine Luiza, Shopee, Facebook Marketplace and Google Shopping fail with
  `extension_required` where the host is out of `allow`, as they did with it in. `fetch` of a Google
  Shopping address no longer goes to Google's quiet fetch. `fetch` of the hosts of Epic and Méliuz
  (`store.epicgames.com`, `www.epicgames.com`, `www.meliuz.com.br`) fails the same way, where it
  loaded. Under `extension`, those hosts wait for the user to allow them in the extension where the
  quiet client read them with no session, and `screenshot` of a marked site is `unsupported` where
  the host was out of `allow`.
- A hop from a marked site to a host with no mark takes that host's mark: under the extension, a
  page the extension refuses (the user hasn't allowed its site) may now be read by ssoxy's quiet
  client with no session, as a link to that host is (ADR 0066), where the first page's mark kept it
  from. The answer says it loaded without the user's session, as it does for any such page. A hop to
  a marked host is the other way: never read with no session.
- Méliuz's mark was set for its action (cashback counts only for a purchase in the tab it opened,
  in the user's own browser), not for a bot check measured on its pages. Its host is marked with the
  entry anyway, because the origins of its actions are its hosts, so a plain `fetch` of
  `www.meliuz.com.br` is refused under `cookies` and `capture`, and under `extension` waits for the
  user to allow the host. If a plain read there should work, the entry needs a way to say that its
  mark is for its actions only: a follow-up, not done here (its file says so).
- Putting a host in `allow` no longer changes where a marked site loads. The mark is the one switch,
  and the fix for a site that no longer needs it is to take `"browser": "user"` off (ADR 0081 did for
  three).
- The answer a marked site gives is one: `extension_required`, with the advice to use the
  `extension` method with no `render`. A page that comes back with no text still answers `ok` with no
  results where the site is not marked (ADR 0081): unchanged, and left for another change.
- A page that fits no entry's `url` is the first entry's on its host. A page on `www.google.com` that
  is no search address (a product page of Google Shopping, if it has one at another path) is
  Google's, with no mark, as are Google Hotels' and Flights' pages (`/travel/`, both unmarked). An
  entry can't mark a page its `url` does not describe; a field for that waits for a case that needs
  it.
- A user's catalog entry on a marked host is looked up the same way: a `url` with a fixed query
  parameter or path is more specific than one without.

## Not verified

- No site was loaded: the tests read saved pages. That each marked site still turns ssoxy's own
  browser away is the measurement of 2026-12-05 and 2026-12-17 above, not a new one. The live check
  (`ssoxy web catalog check`) is the owner's.
- Pages other than a search on the marked hosts under `cookies`, as above.
- Whether a plain read of a Méliuz page works in ssoxy's own browser: not tried, and now refused.
