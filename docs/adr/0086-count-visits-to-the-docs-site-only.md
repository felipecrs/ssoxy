# ADR 0086: Count visits to the docs site, and nothing of ssoxy's use

Status: accepted (2026-12-19). It adds to nothing and changes nothing: `PRIVACY.md` still says the
developer collects no data from the extension or the program.

## Context

Nothing says whether the docs reach anyone. GitHub's traffic API (`traffic/views`, `clones`,
`popular/referrers`, `popular/paths`) is the only record, and it keeps 14 days and lists at most the
top 10 paths and referrers: a run of it on 2026-12-19 returned 10 paths. The docs site is on GitHub
Pages, which keeps no logs a project can read.

ssoxy runs next to a person's signed-in browser, and its pitch is that nothing leaves the machine.
A counter in the binary or the extension would break that, whatever it counted.

## Decision

- **ssoxy and the extension get no telemetry.** Not an opt-in one either. This was already so; it is
  written down so that a later contributor does not add a "how many people use it" ping.
- **The docs site may load Cloudflare Web Analytics**, and only when `cloudflareAnalyticsToken` in
  `site/astro.config.mjs` is set. Empty, nothing loads. The beacon sets no cookie and stores nothing
  in the browser, so a visit leaves nothing on the visitor's machine. Cloudflare still receives the
  visit's address, user agent and referrer, and a visitor's blocker may stop the beacon, so the
  counts are a lower bound.
- **GitHub's own traffic is kept past its 14 days by `mise run traffic:snapshot`**: one JSON line
  per run, in a file outside the repository that `SSOXY_TRAFFIC_LOG` names. No CI job runs it, so
  the numbers never sit in the repository or in a workflow's logs.

## Alternatives

- **Plausible**: also cookieless, but it costs money or a server to keep.
- **No counts**: nothing then says which pages or recipes are read.
- **GitHub's traffic alone**: 14 days and the top 10 paths do not show a page that gets a few
  visits a week.
