# ADR 0086: Count visits to the docs site, and nothing of ssoxy's use

Status: accepted (2026-12-19). It adds to nothing and changes nothing: `PRIVACY.md` still says the
developer collects no data from the extension or the program.

## Context

Nothing says whether the docs reach anyone. GitHub's traffic API (`traffic/views`, `clones`,
`popular/referrers`, `popular/paths`) is the only record, and it keeps 14 days and lists at most the
top 10 paths and referrers: a run of it on 2026-12-19 returned 10 paths. The docs site is on GitHub
Pages, which keeps no logs a project can read.

ssoxy runs next to a person's signed-in browser, and the developer receives nothing from it. A
counter in the binary or the extension would end that, whatever it counted.

## Decision

- **ssoxy and the extension get no telemetry.** Not an opt-in one either. This was already so; it is
  written down so that a later contributor does not add a "how many people use it" ping.
- **The docs site may load Cloudflare Web Analytics**, and only when `cloudflareAnalyticsToken` in
  `site/astro.config.mjs` is set. Empty, nothing loads.
- **GitHub's own traffic is kept past its 14 days by `mise run traffic:snapshot`**: one JSON line
  per run, in a file outside the repository that `SSOXY_TRAFFIC_LOG` names. No CI job runs it, so
  the numbers never sit in the repository or in a workflow's logs. Each line holds the whole 14-day
  window, so lines written a week apart overlap: merge them by the day of each entry.

## What the beacon costs a visitor

Cloudflare's launch post says it uses no client-side state, such as cookies or localStorage, for
analytics, and does not track users over time by IP address or user agent
([Cloudflare](https://blog.cloudflare.com/privacy-first-web-analytics/)). Its
[About page](https://developers.cloudflare.com/web-analytics/about/) says it does not collect or use
visitors' personal data, and that the beacon reads the browser's Performance API. Cloudflare still
receives each visit's address, user agent and referrer, as any server a page loads a script from
does, and a visitor's blocker may stop the beacon, so the counts are a lower bound.

Not verified: that the beacon sets no cookie or storage today. The launch post is from 2020 and the
current docs don't repeat it. Once the token is in, open the site with the browser's storage panel
and the network tab open, and check what the beacon wrote and sent.

## Alternatives

- **Plausible**: also cookieless, but it costs money or a server to keep.
- **No counts**: nothing then says which pages or recipes are read.
- **GitHub's traffic alone**: 14 days and the top 10 paths do not show a page that gets a few
  visits a week.
