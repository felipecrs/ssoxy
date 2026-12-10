# ADR 0034: Check the catalog against the real web

Status: accepted (2026-12-09). Builds on ADR 0017 (web tools), ADR 0025 (one browser loads every
page) and ADR 0029 (keep it cheap to maintain). Comes from
[#178](https://github.com/felipecrs/ssoxy/issues/178).

## Context

Every built-in site is a `.jsonc` file, and any of them breaks the day its site changes its page.
The tests read each site against a page saved from it, which says the definition still reads that
page, not that the site still serves it. The only record of the last time a site worked was a
comment such as "measured 2026-12-05". Nobody could tell a broken site from one that was merely
blocked, signed out or not allowed in the extension without reading logs.

## Decision

**The case lives in the site's file.** A site's `test` holds a sample query, `min` and the `fields`
a good answer has. It is data, in the format users write, so `ssoxy web add` ships it with the
site and a user's own site can be checked too, and no code names a site
(`no_site_in_code.rs`). A test fails when a built-in site has none, or has no page saved in
`tests/fixtures` for it (`tests/site_cases.rs`), and runs each case against that saved page, so a
case that its own site's page couldn't meet fails in CI.

**A good answer is `min` complete results, not all of them.** A result is complete when it has
every field of the case (a `url` is an http(s) address, a price an amount above 0). Run on the 14
saved pages, 13 give only complete results, and Google Hotels gives 7 results of which 4 are
complete: its 3 ads come without a price on purpose (an ad's price isn't for the trip). Asking for
every result to be complete would call that healthy page broken. `min` is under what the saved
page gave (the saved pages are trimmed), so a healthy site isn't flagged for listing a few fewer.

**`check` loads one page per site, by the path every tool uses.** It calls the same read as
`search` and `search_products`, so what it reports is what an agent gets, and the policy of #191
(under `extension` the user's browser loads every page, never a plain or stealth request) holds
for it wherever it holds for the tools, with no code of its own to keep in step. Sites run one at
a time, so no host has two requests open, and the browser's existing pause between two pages of
one host (1.5 s) paces them. It waits for no one to answer a page, and brings nothing to the
front: a page that needs the user is that site's result (ADR 0038 has `--show-challenges` gone,
and every tool wait for the user where somebody can be asked; a run of many sites asks no one).
The run's time against the real sites isn't measured
here: that is the owner's first run.

**Six statuses, two that speak for the definition.** `works` and `broken` say something about the
site's file. `sign_in` (a sign-in or consent page, or a 401), `allow` (the extension isn't allowed
on the domain), `blocked` (a captcha, a 403, a 429) and `unreachable` say a person has to act, or
try again, and learned nothing. `unreachable` is a browser or extension ssoxy can't reach, a page
that never loaded (no network, no DNS, a refused connection, a timeout: all of which come back
as a plain error, from ssoxy's own browser as from the extension) and a 5xx. A bad day for the
site's server or the user's network says nothing of its file: calling it `broken` would exit 1,
overwrite the site's last `works` in the results file and print an issue for a site that is
fine. Any other HTTP status is `broken`, a 404 or 410 included: a moved search path is the
file's to fix, and calling it `blocked` would tell the user to wait. The exit
code follows: 0 all work, 1 a site is broken, 3 none is broken but some need the user, 70 (ssoxy's
own failure code) when `check` can't run, 130 on Ctrl-C. Not 2, which clap gives a mistyped flag,
so a script can tell them apart. `--json` keeps those names.

**The results file keeps only `works` and `broken`, of built-in sites.** `--write-status` writes
`{site: {status, checked, ssoxy}}`. A captcha says nothing of a definition, so the site keeps its
last entry and its date: the catalog shows when it was last seen to work, not the last time someone
was blocked. A site in the user's own folder that replaces a built-in id is never recorded as that
site's status.

**Nothing a page said reaches the output.** A failure's own message quotes the page's address,
which on a sign-in page can carry a return address or a token, and `--json` lands in issues and CI
logs. So no result holds it: `why` is a fixed sentence per cause, and the JSON, the text and the
report are built from the site's id, name and host, the sample query, the status and code, counts
and field names, and the versions. A test feeds failures that quote a token and finds it nowhere.

**`--report` can't file an empty issue.** It checks the site again and exits 0 only when it printed
a report (3 when the site needs the user, 4 when it works), so
`check --report > report.md && gh issue create --body-file report.md` stops on a healthy site.
Piping it to `gh` can't be made safe: an empty stdin still runs `gh`. It refuses a site the user
defined, since the issue form is for the built-in ones. The browser's version isn't known to ssoxy
under the extension, and the extension answers only what it is asked (changing it waits for a store
review, ADR 0029), so the report names the browser and asks the filer to add the version.

**Status comes from real machines, not CI.** Stores in Brazil may block GitHub's runners, and ssoxy
may stop having its own browser (#162). The owner runs `ssoxy web check --write-status`, commits
`crates/webtools/catalog/status.json`, and regenerates the catalog page, which a test keeps in step
with the site files. A scheduled run for the sites that answer from a runner is left for later.

## Consequences

- A new built-in site that searches needs a `test` and a saved page; one with only actions needs
  neither, and `check` doesn't run actions. A `flight`'s case names its two airport codes as its
  query (`GRU LIS`) and a one way journey 30 days ahead, and a `promo` site takes no query.
- The catalog says "not checked yet" until the first `--write-status` run.
- `check` is no proof a site works for everyone: it runs one query, in one browser, signed in or
  not as the user is.
- Not done: `ssoxy web new <url>` to draft a definition (#178's idea 4), the extension reporting
  the browser's version, and a scheduled run.
