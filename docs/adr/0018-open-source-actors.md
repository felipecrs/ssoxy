# ADR 0018: Run open-source Apify actors locally, with the session through ssoxy's proxy

Status: proposed (2026-12-04)

## Context

Agents reach for Apify's store to search Mercado Livre, Google or AliExpress. Each run costs money
and runs on Apify's machines without the user's session, so a site that wants a signed-in browser
(Mercado Livre sends one without a session to `/gz/account-verification`, ADR 0017) gives them less
than the user sees. The question: can ssoxy run those actors on the user's machine, with the
user's session for the site, and hand them to agents as MCP tools?

### What the store lets anyone run elsewhere

Apify's public API lists each actor's pricing and whether its source is visible
(`isSourceCodeHidden`). A survey on 2026-12-04 took the 500 most-used actors plus 380 from searches
for the sites the owner uses (mercado livre, mercadolibre, google search, google shopping,
aliexpress, amazon, shopee, magalu, price, ecommerce): 880 actors.

| | Actors |
| --- | --- |
| Source hidden | 861 (97.8%) |
| Source visible | 19 |
| Visible and under an OSI license | 6, all Apache-2.0 and all Apify's own |
| Priced per event (PAY_PER_EVENT) | 866 |
| Of the 380 for the owner's sites, open-licensed | 0 |

The six are Web Scraper, Cheerio Scraper, Playwright Scraper, Puppeteer Scraper and Camoufox
Scraper (one monorepo, [apify/actor-scraper](https://github.com/apify/actor-scraper)), and
[RAG Web Browser](https://github.com/apify/rag-web-browser). Most of the other 13 visible actors
show their files with no license, which grants nothing. Repositories that third-party actors name
(HarvestAPI's, `apify-store/*`) answer 404: private.

### What the terms allow

- The [Store Standard Actor Contract](https://docs.apify.com/legal/store-standard-actor-contract)
  1.1 grants a right "to use the Actor through the Apify platform", and 1.2 excludes the right to
  "copy, modify, reverse engineer, decompile" it. 4.1: its creator keeps the IP.
- The [General Terms](https://docs.apify.com/legal/general-terms-and-conditions) 5.2 forbid
  reproducing the services "except for open source software subject to any open-source license
  approved by the Open Source Initiative".
- The [Store Publishing Terms](https://docs.apify.com/legal/store-publishing-terms-and-conditions)
  3.1: an author keeps all rights in their actor's source.

So a store actor may run outside Apify only when its code is out under an OSI license, and then
its license sets the rules. Copying a hidden actor's code, or a visible one with no license, is not
allowed, and neither is anything that gets a paid actor's results without paying for it.

### How an actor runs outside Apify

- `apify run` runs the actor as a local process and keeps its storages in `./storage`: the input
  at `key_value_stores/default/INPUT.json`, the results at `datasets/default/000000001.json`, ...
  `CRAWLEE_STORAGE_DIR` and `APIFY_LOCAL_STORAGE_DIR` move it. Charging events are only logged
  there. `apify runtime` (CLI 1.14, experimental) runs a local copy of the platform in Docker.
- `.actor/actor.json` names the Dockerfile and its build context, both relative to `.actor/`
  (`"dockerContextDir": "../../../.."` in the scrapers' monorepo), and the input schema (`input`, a
  path or the schema; else `.actor/INPUT_SCHEMA.json`, else `INPUT_SCHEMA.json`).
- Apify fills the schema's `default`s into the input before a run; locally nobody does.
- Every one of the six takes `proxyConfiguration`; five take `initialCookies`. With
  `proxyUrls`, Crawlee sends every request, the browsers' included, through that proxy.

### How Apify's MCP server shows an actor to an agent

[apify-mcp-server](https://github.com/apify/apify-mcp-server) (MIT) names a tool `user--name`
(`.` becomes `-dot-`), takes the actor's input schema, drops `$schema` and `schemaVersion`, turns
`prefill` into examples, gives `requestListSources` arrays an item shape of `{url}`, and returns a
summary that points to a second tool for the dataset.

## Decision

`ssoxy-actors`, a new binary in `crates/actors`, runs open-source actors in a container and serves
them as MCP tools. It isn't a method: it runs under one, which gives it the session.

```sh
ssoxy-actors run apify/playwright-scraper --input @input.json --site https://www.mercadolivre.com.br -- --browser brave
ssoxy-actors mcp apify/cheerio-scraper apify/playwright-scraper --site ml
```

`--site` runs the same line again under `ssoxy-<method> run SITE --env SSOXY_PROXY={proxy} --env
SSOXY_CA={ca}`, `cookies` unless `--method` says another. Without `--site`, the actor gets no
session.

### Which actors

A catalog of the six, each pinned to a commit, or a Git URL (`https://...#ref:dir`, a ref resolved
to its commit by `git ls-remote`) whose root holds an OSI license. Anything else is refused, and the
error says why. A store name outside the catalog isn't looked up: the survey found no other actor
that could run.

### How the session gets in: ssoxy as the actor's HTTPS proxy

| Way | What the actor's code holds | Works for | Cost |
| --- | --- | --- | --- |
| ssoxy's proxy, HTTPS through a per-run CA | a per-run token and a CA that vouches only for the site's host | any actor, any HTTP client, the browsers' requests included | ssoxy answers `CONNECT` itself |
| `initialCookies` in the input | the cookie values | five of six, and only the browsers' first page | the session leaves ssoxy |
| A CDP endpoint to the user's browser | the user's whole browser | actors written for `connectOverCDP`, none of the six | every site's session |

Only the proxy keeps cookie values away from the actor's code. `{proxy}` was plain HTTP only; core now answers a `CONNECT` to the site's own host with a certificate from a
CA made at start, kept in memory, and limited by a name constraint to that host, then serves the
requests inside through the same handler as any other, with the session. A `CONNECT` elsewhere
passes through untouched. `{ca}` names the CA's certificate file. Inside a tunnel the request keeps
its own `Origin`, `Referer` and `Sec-Fetch-*`: a browser in the container made them, and ssoxy
doesn't fake them.

Clients have to trust the CA. Measured in Apify's images:

| Client | Trusts the CA through | Measured |
| --- | --- | --- |
| Playwright's headless shell (Chromium 159) | an NSS database at `$HOME/.pki/nssdb`, writable: a read-only one is ignored | Playwright Scraper reached the site; without it `ERR_CERT_AUTHORITY_INVALID` |
| Google Chrome 158 | the same NSS database, or the `CACertificates` policy in `/etc/opt/chrome/policies/managed/` | the policy alone works; without either `ERR_CERT_AUTHORITY_INVALID` |
| Node (got-scraping) | `NODE_EXTRA_CA_CERTS` | Cheerio Scraper reached the site |
| Firefox, with Apify's `system-cert-store` policy | `/etc/ssl/certs/ca-certificates.crt`, the roots plus the CA | RAG Web Browser reached the site |
| Python, curl | the same file, through `SSL_CERT_FILE` and `REQUESTS_CA_BUNDLE` | not measured |

### The container

- Nothing is mounted. Input, CA and NSS database go in with `docker cp`, and the dataset comes out
  the same way, so no directory of the user's is ever visible to the actor. A helper container
  makes those files writable by the actor's own user, which a copy from the host can't set.
- `--cap-drop ALL`, `no-new-privileges`, a PID and memory limit, and the image's own non-root user.
- With a session, its network is `docker network create --internal`: no route out. A relay, pinned
  BusyBox `tcpsvd` on the host network, listens on that network's gateway and connects to ssoxy on
  loopback. It listens on a port of its own: WSL's mirrored networking shares ports with Windows,
  where ssoxy already holds its port, and a relay on the same number was refused. The actor reaches
  other hosts only through ssoxy's `CONNECT` pass-through, and gets the session only for the site.
- The image is built from the pinned commit and tagged with it:
  `ssoxy-actor-apify-web-scraper:52dbdcf49f0c`. A small Debian helper image (pinned digest) makes
  the NSS database with `certutil`.

The build runs the actor's Dockerfile with network access, as `docker build` always does: it is
untrusted code too, kept to Docker's build sandbox.

### What it doesn't do

- Stealth. The scrapers ship Crawlee's browser fingerprinting, which ssoxy's own tools don't do
  (ADR 0017: no hiding automation). ssoxy leaves it as the actor ships it and adds nothing.
- Subdomains. The CA covers only the site's host: `www.mercadolivre.com.br` gets the session,
  `lista.mercadolivre.com.br` passes through without it. One host per run, as everywhere in ssoxy.
- Docker Desktop (not tested): its host network is a VM's, not the host's loopback, so the relay
  shouldn't reach ssoxy. Docker Engine in WSL works; on Linux it shares the host's loopback the
  same way.

## Consequences

- Agents get Apify's six open actors as tools, free, on the user's machine, with the session for one
  site.
- For the owner's sites, the generic scrapers need a `pageFunction` per site. `ssoxy-webtools`
  (ADR 0017), whose extractors already know Mercado Livre, Google and AliExpress, stays the better
  tool there. `ssoxy-actors` is for the long tail and for actors people write and open themselves.
- Every `{proxy}` user gets HTTPS: `curl --cacert '{ca}'`, `NODE_EXTRA_CA_CERTS='{ca}'`.

## Alternatives

- Run actors on Apify with the cookies in the input: the session leaves the machine and lands in
  Apify's storage; ruled out.
- Copy store actors' code: the terms forbid it, and 97.8% hide it anyway.
- Port each site's extraction into ssoxy-webtools: already done for the owner's sites (ADR 0017).

## Real-world results

Docker Engine 29 in WSL 2 (mirrored networking) on Windows 11, debug build. A seeded test cookie
(`--seed-cookie`) stands in for the session: reading the real Brave profile needs Brave closed on
Windows, and it was open.

| Actor | Page | Session | Result | Time |
| --- | --- | --- | --- | --- |
| Cheerio Scraper | example.com | none | `Example Domain` | 77 s, clone and build included |
| Cheerio Scraper | httpbin.org/cookies, example.com | seeded | httpbin got the seeded cookie; example.com passed through with none | 20 s |
| Playwright Scraper | httpbin.org/cookies | seeded | the same, from Chromium | 150 s, build included |
| Playwright Scraper | Mercado Livre search | none | sent to `/gz/account-verification` ("Para continuar, acesse sua conta") | 16 s |
| Playwright Scraper | Mercado Livre search | a cookie that isn't a session | Mercado Livre answered as signed out, and ssoxy's own `session_expired` came back through the tunnel | 21 s |
| Playwright Scraper | AliExpress search | none | the page loads with `waitUntil: domcontentloaded`; the default, `networkidle`, timed out four times | 16 s |
| RAG Web Browser | a Google search URL | a cookie that isn't a session | Firefox trusted the CA; Google answered with its "having trouble" page, as ADR 0017 found without a real browser | 17 s |
| RAG Web Browser | a search query | | searches only through Apify Proxy's `GOOGLE_SERP` group (`src/search.ts`), a paid platform feature, so locally only its URL mode works | |
| MCP | `tools/list`, then `tools/call` of Cheerio Scraper with `--site` | seeded | the tool's schema comes from the actor's; the call returned the items as `structuredContent` | 60 s |

From inside the actor network, `wget http://example.com`, a TCP connect to 1.1.1.1:443 and the
gateway's port 22 all failed. No container was left behind. The run's token never showed in the
actors' logs.
