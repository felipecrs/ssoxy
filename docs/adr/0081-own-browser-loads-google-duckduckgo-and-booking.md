# ADR 0081: ssoxy's own browser loads Google, DuckDuckGo and Booking.com

Status: accepted (2026-12-17, the owner's request: Google search without the extension). Ends the
`"browser": "user"` mark on three entries that [ADR 0017](0017-web-tools.md) set and
[ADR 0026](0026-own-browser-looks-regular.md) left for a live check. Builds on
[ADR 0056](0056-own-browser-lab-and-leaks.md) (the marks of automation hidden),
[ADR 0058](0058-quiet-fetch.md) (the quiet fetch before the browser) and
[ADR 0068](0068-the-browser-that-loads-the-pages-is-not-the-one-the-session-is-in.md).

## Context

`"browser": "user"` in a catalog entry means the site loads only in the user's own browser, through
the extension. Under `cookies` and `capture` a search leaves the site out (`skipped`), and a call
that names it fails with `extension_required`. The mark was set when the browser sent
`navigator.webdriver` (ADR 0017, measured 2026-12-03: Google answered with its `/sorry/` captcha).
ADR 0026 and ADR 0056 removed the marks of automation, and ADR 0026 left the live check to the owner.
Nothing had been run against these sites since.

The mark also does less than it says. The guard that refuses a user-only site
(`crates/webtools/src/tools.rs`, `if via == Via::Own && backend == Backend::User && !isolated`)
applies only to a page that may get the session: the host is in `allow`, on a path of the entry's
`session_paths`. Any other page is `isolated`, loads in the quiet fetch and, when the answer says it
needs scripts, in a private context of ssoxy's own browser. So with the host out of `allow`, a
user-only site loaded anyway, and the same site started to fail with `extension_required` the
moment its host was allowed. On 2026-12-17, with the entries as shipped:

- DuckDuckGo: 10 results with `html.duckduckgo.com` out of `allow`, `extension_required` with it in.
- Booking.com: 10 results through the quiet fetch and then the browser, `extension_required` with
  `www.booking.com` in `allow`.
- Google: `ok` with 0 results and no warning, `extension_required` with `www.google.com` in `allow`.
  Google's first response is a page of scripts. It has a `<noscript>` that redirects and no
  "needs JavaScript" text, so ADR 0058's check doesn't take it for a page to render, and the quiet
  fetch's empty answer is final.

## What was measured

ssoxy built from this branch (master at `35cafb8a`) on Windows 11, `--method cookies --browser brave`,
an empty `allow` and a throwaway `SSOXY_HOME` and config (so signed out), from one home connection,
2026-12-17, between 14:15 and 14:30. A search is `ssoxy web search --engine`, Booking.com's is
`ssoxy web website booking`, a store's is `ssoxy web products --source`. The entries tried as shipped
and with the mark removed are the shipped files, put in the throwaway config's `catalog` folder.

| Site | Entry as shipped | Mark removed |
|---|---|---|
| Google | 0 results, `ok`, no warning (1 run, quiet fetch) | 0 results, `ok`, no warning without `"render": true` (1 run); with it 10, 10, 9 and 6 results in four runs, loaded in the browser, no captcha |
| DuckDuckGo (html) | 10 results (1 run) | 10 results in 4 of 4 runs, and with the host in `allow` (1 run), all in the quiet fetch |
| Booking.com (`website`) | 10 results of 20 (1 run) | 10 results of 20 in 3 of 3 runs; the quiet fetch got the AWS WAF script page and the browser passed it, with no captcha |
| Google Shopping | | captcha (`/sorry/`) at the first run, in the browser, after the Google runs above |
| Casas Bahia | | bot check (`_abck`, Akamai) at the first run, in the quiet fetch |
| Magazine Luiza | | HTTP 403, no page, at the first run, in the quiet fetch |
| Shopee | | `unfinished` at the first run: the quiet fetch got a page that drew nothing. Its entry reads the list from a request the page makes, which only the extension replays |

Each cell is the count of results ssoxy returned. A site that showed a check was not loaded again:
ssoxy solves none and looks for no other way past one.

The owner's own config, with `www.google.com` in its `allow`, answered one Google search with 9
results, loaded in the browser, with no warning. The entries as shipped refuse a host that is in
`allow` with `extension_required`: the throwaway config with the three hosts allowed did, with no
page loaded. Google's results page asks for no sign-in, so ssoxy copied no cookie: it copies the
session only at a page that meets a sign-in wall.

Two things the counts hide:

- Every Google result's link came as `https://www.google.com/goto?url=<token>`, not as the page it
  leads to, none had a `site` (the `cite` text), and 3 of the first query's 10 titles were a URL.
  Fetching one link follows Google's redirect, with no session (the one tried reached a host that
  answered HTTP 403 itself). The entry already lists `/goto` in `"redirects"` for this: a result is
  its title and snippet with a link that `fetch` can follow, not the destination's address.
- The third query gave 9 results and the fourth 6. The count follows what the page carries, and a
  count under 10 here is not a failure.

Epic and Méliuz are actions that need the user's own tab, signed in (a claim, a cashback tab), so a
headless browser can't do them whatever it passes. Their `ready_via` check refuses them under
`cookies` whether or not their host is in `allow`.

## Decision

- Google, DuckDuckGo and Booking.com lose `"browser": "user"`. Google gets `"render": true`, since
  its first response has no text to read and nothing in it that ADR 0058's check could name; the
  others read as they are.
- Google Shopping, Casas Bahia, Magazine Luiza and Shopee keep the mark: each turned ssoxy away, or,
  for Shopee, needs a read that only the extension makes. Epic and Méliuz keep it for their actions,
  and Facebook Marketplace ([ADR 0080](0080-facebook-marketplace-is-read-from-its-first-screen.md))
  for its signed-in page, which no other browser gets.
- ssoxy still never solves a captcha or looks for another way past one: a site that shows one
  answers `needs_user`, as before. Google does show one: the run above met it on Google Shopping,
  within ten minutes of the first Google load from the same address.

## Consequences

- `search` under `cookies` and `capture` includes Google and DuckDuckGo, and `website booking`
  works, with no extension. With no `engine`, `search` answers with the first default engine, which
  is Google (the catalog's order, as under `extension`), where it answered with Bing before. When
  Google shows its captcha, that is the answer, and the agent names another engine.
- Allowing one of the three hosts no longer turns it from working to `extension_required`.
- Under `extension`, a DuckDuckGo or Booking.com page the user hasn't allowed in the extension may
  now load in the quiet fetch with no session (ADR 0066), where it was left to the user's click. Google
  still waits for the click: its `"render": true` keeps the quiet fetch from loading it.
- The guard's hole stays for the marks that remain (Google Shopping, Casas Bahia, Magazine Luiza,
  Shopee and Facebook Marketplace): with the host out of `allow` they load, and refuse once it is
  in. A search page that
  comes back with no text and no results also still answers `ok` with none, which an agent can't
  tell from a query with no matches (`fetch` says `empty_page` for the same page). Left for another
  change.
- A site can stop passing: Google may captcha ssoxy's browser at a lower rate than four searches in
  two minutes, and the sites' bot checks change. The check is `ssoxy web catalog check`, which the
  owner runs, and the fix is putting `"browser": "user"` back.

## Not verified

- A longer run: four Google searches 30 seconds apart is a few minutes from one address, not a day
  of traffic, and Google's `/sorry/` page came on the next kind of query, Google Shopping's.
- Casas Bahia and Magazine Luiza in ssoxy's own browser: the quiet fetch was turned away first, and
  ssoxy doesn't load a page again in a browser after a check.
- DuckDuckGo and Booking.com under `extension` with the host out of the extension's list: that path
  was read in the code, not run, since a default build reaches the user's real extension.
- Booking.com with a session (the host in `allow`, signed in), and prices (`search_stays`).
