---
title: Check that sites work
description: "ssoxy web catalog check runs each site's test case in your own browser and says which sites work, which are broken and which need you."
sidebar:
  order: 6
---

A site changes its page, and its definition quietly stops reading it. `ssoxy web catalog check` is the
first thing to try when a search comes back empty: it runs each site's test case for real and says
which sites work, which are broken and why.

```sh
ssoxy web catalog check              # every site that has a test case
ssoxy web catalog check bing kabum   # these two
```

Each [site definition](/web/sites/) holds a `test`: a sample query, and what a good answer to
it looks like (at least `min` results that each have the `fields` it names, such as a title, a
URL and a price). `check` loads each site's results page for that query, once, the way the tools
do: in your own browser through the extension, or in ssoxy's own when your config says so. It checks one site at a time, with ssoxy's usual pause between two pages of
one host, and it waits for no one: a page that needs you (a captcha, a sign-in) is reported, not
shown on your screen, and it never looks for another way around it.

It prints a line per site as it goes, then a summary and what is left for you to do:

```text
works       bing           10 results, 10 with title, url (2.4 s)
sign_in     shopee         the site sent the browser to a sign-in page (1.9 s)
broken      kabum          the page loaded and listed no results; at least 3 expected (3.1 s)
3 sites: 1 works, 1 broken, 1 sign_in
shopee: sign in to the site (or answer its page) in your browser, then check it again.
```

## What each status means

| Status | What happened | What to do |
|--------|---------------|------------|
| `works` | The page loaded and the answer is as good as the case asks. | Nothing. |
| `broken` | The page loaded, or failed, in a way its definition answers for: no results, fields missing, a page that never showed its data, a page that showed no text at all (a script that never finished, or a bot check ssoxy doesn't know), an HTTP error such as a 404 or 410 (the search path moved) or a 5xx. | [Report it](#report-a-broken-site), or fix the file. |
| `sign_in` | The site sent the browser to a sign-in page (or answered 401), or asked for cookie consent. | Sign in, or answer its page, in your browser, then check again. |
| `allow` | You haven't allowed the site: in the extension, or in ssoxy's `allow` list when its own browser loads the pages. | The line says which: allow the site in the extension's popup, or run `ssoxy allow add <host>`. |
| `blocked` | A captcha, a rate limit (429) or a refusal (403): the site wouldn't show its page. | Open the site in your browser, answer what it asks, wait a few minutes. |
| `unreachable` | The page didn't load: ssoxy couldn't reach the extension in the browser (or the config has its own browser load the pages), the network failed, or the site's server answered with a 5xx. | Start the browser that runs the ssoxy extension, check your connection, or try again later. |

Only `works` and `broken` say something about the definition. The rest say a person has to act,
and nothing was learned about the site.

The exit code says the same: **0** every site works, **1** a site is broken, **3** none is broken
but some need you, **70** ssoxy itself failed (it reached no browser), **2** a name is not a site
with a test case, or a flag is mistyped, as for every ssoxy command, **130** you pressed Ctrl-C.
`3` and `4` are `web catalog check`'s own; [Exit codes](/reference/exit-codes/#web-catalog-check) has them with the
rest.

## Offline, against a saved page

`ssoxy web catalog new` saves, with the entry it drafts, the page it read it from. `--saved` runs
each case against that page, with no browser and no network: the same judgment, the same statuses
and exit codes, with `method: saved page` in the answer.

```sh
ssoxy web catalog check --saved          # every entry of yours that has a saved page
ssoxy web catalog check shop --saved
```

It checks that your entry still reads the page it was written for, not that the site still serves
it: after you edit the entry, it is the quick run, and the real one is the check. Only entries of
your catalog have a saved page (in its `fixtures` folder); see [Draft an entry for a new site](/web/new/).

## For scripts

`--json` prints the [envelope](/reference/for-agents/) every command shares, with `ok` true only when
every site works (exit code 0). Its `data`, and the statuses above, are stable:

```json
{
  "ok": false,
  "data": {
    "ssoxy": "0.10.0",
    "method": "extension",
    "started_by": "user",
    "browser": "chrome",
    "os": "windows",
    "checked": "2026-12-09",
    "sites": [
      {
        "site": "kabum", "name": "KaBuM!", "kind": "shop", "host": "www.kabum.com.br",
        "query": "ssd nvme 1tb", "status": "broken", "code": "no_results",
        "why": "the page loaded and listed no results; at least 3 expected",
        "results": 0, "complete": 0, "min": 3, "fields": ["title", "url", "price"],
        "took_ms": 3100
      }
    ],
    "counts": { "works": 0, "broken": 1 }
  },
  "warnings": []
}
```

`method` is where the session comes from, and `started_by` whose browser loaded the pages: `user`, your
own, or `ssoxy`, one it started, which `render` makes `extension` use too. The `allow` line and the report's
browser line follow `started_by`, not `method`. `checked` is the day of the run, in UTC. `code` names the cause: `no_results`, `no_match` (the
store found nothing and listed other products), `missing_fields` or `missing_page_fields`, or the
[error code](/web/errors/) a tool would give: with `needs_user`, a `reason` says which. `missing` counts, for each field, the results that lack it. The output never
holds what a page or a failure said, such as the address of a sign-in page, which can carry a
token: `why` is a fixed sentence for the cause. It is safe to paste into an issue or a CI log.

## Report a broken site

```sh
ssoxy web catalog check kabum --report
```

prints the body of a GitHub issue for one broken site, in the sections of the
[Broken site](https://github.com/felipecrs/ssoxy/issues/new?template=broken-site.yml) issue form:
the site, the sample query, what came back as counts and field names, and the versions of ssoxy and
the browser. It holds nothing from your session: no cookies, no page addresses, no page text, no
account. It can't name the browser's version, which the extension doesn't tell ssoxy: add it. To
file it from the shell:

```sh
ssoxy web catalog check kabum --report > report.md && gh issue create --repo felipecrs/ssoxy --title "Broken site: kabum" --body-file report.md
```

`--report` checks the site again, so the report is for what it finds now. When the site works or
needs you, there is nothing to report: it prints nothing on stdout, says why on stderr and exits
with **4** (it works) or **3** (it needs you), so the `&&` stops before `gh` files an empty issue.
It exits **0** only when it printed a report. A report is for the built-in sites, one at a time;
pipe it to `gh` only through a file, as above.

## Keep the catalog's status

`--write-status <file>` records, in a JSON file, the sites that work and the ones that are broken,
with the day of the run and ssoxy's version. A site that needs you keeps its last entry. The
[site catalog](/web/catalog/) is made from the built-in sites' files and from
`crates/webtools/catalog/status.json`:

```sh
ssoxy web catalog check --write-status crates/webtools/catalog/status.json
SSOXY_WRITE_CATALOG=1 cargo test -p ssoxy-webtools catalog
```

The status comes from runs on a real machine, in a real browser. Stores in Brazil turn away
GitHub's runners, so CI does not run `check`; it runs each case against the page saved from its
site. [ADR 0034](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0034-site-checks.md) has
the reasons.
