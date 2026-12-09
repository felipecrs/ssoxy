# ADR 0018: Scrapers get the session through `{proxy}` over HTTPS; store actors stay on Apify

Status: accepted (2026-12-04).

## Context

Agents reach for Apify's store to search Mercado Livre, Google or AliExpress, with actors such as
[karamelo/mercadolivre-scraper-brasil-portugues](https://apify.com/karamelo/mercadolivre-scraper-brasil-portugues).
Each run costs money and runs on Apify's machines without the user's session, and a site that wants
a signed-in browser sends it to a sign-in page: Mercado Livre sends a browser without a session to
`/gz/account-verification` ([#89](https://github.com/felipecrs/ssoxy/pull/89), and again below). The question: can ssoxy run those actors on
the user's machine with the user's session, or give any scraper that session?

### Which store actors are open source

Apify's public API says whether an actor's source is visible (`isSourceCodeHidden`). On 2026-12-04
I took the 500 most-used actors and 380 more from store searches for the owner's sites:

| Actors | Source hidden | Visible | Visible under an OSI license |
| --- | --- | --- | --- |
| Top 30 by users | 28 | 2: `apify/web-scraper`, `apify/rag-web-browser` | 2 |
| All 880 | 861 | 19 | 6, all Apache-2.0 and all Apify's own |
| Top 10 by users for Mercado Livre, AliExpress, Amazon, Google Search, Google Shopping | 50 of 50 | 0 | 0 |
| All 380 from the searches (Mercado Livre, Mercado Libre, Google Search and Shopping, AliExpress, Amazon, Shopee, Magalu, price, ecommerce) | 379 | 1, no license | 0 |
| karamelo's four Mercado Livre actors (2,371 users for the Brazilian one) | 4 | 0 | 0 |

The six are Web Scraper, Cheerio Scraper, Playwright Scraper, Puppeteer Scraper and Camoufox Scraper
([apify/actor-scraper](https://github.com/apify/actor-scraper)), and
[RAG Web Browser](https://github.com/apify/actor-rag-web-browser). 866 of the 880 charge per event.

### What the terms allow

- The [Store Standard Actor Contract](https://docs.apify.com/legal/store-standard-actor-contract)
  1.1 grants a right "to use the Actor through the Apify platform", and 1.2 excludes the right to
  "copy, modify, reverse engineer, decompile" it. 4.1: its creator keeps the IP.
- The [General Terms](https://docs.apify.com/legal/general-terms-and-conditions) 5.2 forbid
  reproducing the services "except for open source software subject to any open-source license
  approved by the Open Source Initiative".
- The [Store Publishing Terms](https://docs.apify.com/legal/store-publishing-terms-and-conditions)
  3.1: an author keeps all rights in their actor's source.

A closed actor may run only on Apify. An open-source one may run anywhere its license allows.

### Closed actors with the user's own session

- On Apify, under the user's own account: allowed, and it needs nothing from ssoxy. The Free plan
  includes $5 of usage a month and the MCP server ([pricing](https://apify.com/pricing)), and
  [Apify's MCP server](https://github.com/apify/apify-mcp-server) already serves store actors as
  tools. Those runs have no session.
- Sending a remote actor's traffic back through the user, with ssoxy as its `proxyUrls`: no.
  Apify allows custom proxies, but ssoxy can add the session to HTTPS only by terminating TLS, and
  the actor would have to trust ssoxy's CA. The input schemas of the five most-used closed actors
  for the owner's sites (karamelo's, `junglee/Amazon-crawler`,
  `piotrv1001/aliexpress-product-details-scraper`, `apify/google-search-scraper`,
  `epctex/google-shopping-scraper`) have no field for a CA, for ignoring TLS errors or for cookies,
  and three have no proxy field. Even where it worked, code the user can't read would act as the
  user on the site from Apify's machines, keep what it saw in Apify's storage, and need ssoxy
  reachable from the internet.

### Open scrapers that could do the job instead

| Project | License | Stars | Last push | Fit |
| --- | --- | --- | --- | --- |
| [Crawlee](https://github.com/apify/crawlee) (and [Python](https://github.com/apify/crawlee-python)) | Apache-2.0 | 26.7k (9.7k) | 2026-12-04 | the framework under Apify's actors; takes `proxyUrls` |
| [Scrapy](https://github.com/scrapy/scrapy) | BSD-3-Clause | 65.8k | 2026-12-03 | spiders per site; honors `HTTPS_PROXY` |
| [Scrapling](https://github.com/D4Vinci/Scrapling) | BSD-3-Clause | 107.9k | 2026-12-04 | adaptive selectors; stealth by design |
| [crawl4ai](https://github.com/unclecode/crawl4ai) | Apache-2.0 | 88.5k | 2026-11-30 | page to Markdown for LLMs |
| [Firecrawl](https://github.com/firecrawl/firecrawl) | AGPL-3.0 | 216k | 2026-12-04 | page to Markdown or JSON, as a service |
| [crw](https://github.com/fastcrw/crw) | AGPL-3.0 | 1.3k | 2026-12-04 | Firecrawl-compatible, one Rust binary |
| [ScrapeGraphAI](https://github.com/ScrapeGraphAI/Scrapegraph-ai) | MIT | 33k | 2026-10-06 | an LLM writes the extraction |
| [trafilatura](https://github.com/adbar/trafilatura) | Apache-2.0 | 7.3k | 2026-12-02 | main text from a page |
| [extruct](https://github.com/scrapinghub/extruct), [price-parser](https://github.com/scrapinghub/price-parser), [zyte-common-items](https://github.com/zytedata/zyte-common-items) | BSD-3-Clause | 1k, 0.4k, 10 | 2026-10 to 11 | JSON-LD, microdata and Open Graph; prices; a product schema |
| [yt-dlp](https://github.com/yt-dlp/yt-dlp) | Unlicense | 213k | 2026-12-03 | the one large per-site extractor collection, for media |

None ships extractors for the owner's shops. The generic tools read what a page already carries.
Fetched signed out with a browser's `User-Agent`:

| Page | What came back |
| --- | --- |
| KaBuM product | JSON-LD `Product` and `__NEXT_DATA__` |
| AliExpress search | `_init_data_`, the page's embedded state |
| Shopee search | a shell page with no data |
| Mercado Livre search and product | the sign-in wall |
| Magalu, Casas Bahia | 403 |

So generic extraction (embedded state, JSON-LD, the JSON the page's own scripts fetch) works once a
real browser with the session has the page. That is ssoxy-webtools' ground
([#89](https://github.com/felipecrs/ssoxy/pull/89)), and is proposed there separately.

## Decision

1. `{proxy}` carries HTTPS. ssoxy answers a `CONNECT` to the site's own host and port with a
   certificate from a CA it makes at start, and drops the CA's key once it has signed it. A name
   constraint limits the CA to that host and, by RFC 5280, its subdomains, or to the site's address.
   The requests inside go through the same handler as any other; a `CONNECT` to another host, and
   `http://` to any host but ssoxy's own names (`{url}` and `ssoxy.invalid`), go through without the
   session. Inside a tunnel, Fetch Metadata decides: a command's and the site's own pages' requests
   get the session, another site's page never does, not even by a link. A redirect reaches the
   client, and only one to the login page's host counts as expiry. Only a command's request, or a
   page the user opened, opens the login page or notifies: another site's page's request never does,
   in the tunnel or at `http://ssoxy.invalid`, where a request with `Sec-Fetch-Site` gets `403` and
   one with a `User-Agent` that names a browser or engine counts as a page's (PowerShell's names
   none). The site's own pages served at `http://ssoxy.invalid` to a Firefox-based browser that
   doesn't bypass that name can send another `User-Agent` and act as a command; the required
   `bypass` prevents it, except where it can't be set: Apify's browser actors can't bypass it, and
   three of them can run Firefox: Playwright Scraper (`launcher: firefox`), Camoufox Scraper, and
   RAG Web Browser in its image. The Playwright `route` hook in [Scrapers](https://ssoxy.felipecrs.com/guides/scrapers/) was
   tested with Crawlee's `PlaywrightCrawler` in Chromium, as Playwright Scraper runs by default; it
   is expected to cover Playwright Scraper on Firefox and Camoufox Scraper, but wasn't run there.
   RAG Web Browser takes no hooks. `{ca}` names the CA's certificate file, written for the user
   alone (0600 on Unix) only when a `run` asks for it, and removed after. Chromium's SPKI flag
   trusts any chain that holds that certificate, so it must stay private. This is the per-run CA
   that ADR 0016 set aside for later.
2. ssoxy runs no actors. Six generic actors, which need a `pageFunction` per site and overlap
   ssoxy-webtools, don't justify a binary. [Scrapers](https://ssoxy.felipecrs.com/guides/scrapers/) has recipes for Crawlee,
   Playwright, Scrapy, Python and Node scripts and open-source actors under `ssoxy-<method> run`.
   A browser crawler takes ssoxy in Playwright's `launchOptions.proxy`, never in Crawlee's
   `proxyConfiguration`, which proxy-chain serves again on a local port with no password. The
   browser actors take it only that way, so they run in a container with its own network
   namespace; Cheerio Scraper fetches with got-scraping and can run with `apify run`.

### Who trusts the CA, and how

ADR 0016 found that runtimes disagree on trusting a CA. `{ca}` is opt-in and per command, so a
scraper that talks only to the site can trust it in whatever way its runtime offers:

| Client | How | Measured |
| --- | --- | --- |
| curl | `--cacert {ca}`; Windows' Schannel build also `--ssl-revoke-best-effort` | Windows 11 (Schannel): the site only; other hosts fail, as `--cacert` replaces Schannel's roots and `--ca-native` doesn't add them back. ADR 0016 tried `CURL_CA_BUNDLE`, which Schannel ignores |
| Node.js 24+ `fetch` | `NODE_EXTRA_CA_CERTS={ca}`, `NODE_USE_ENV_PROXY=1`, `HTTPS_PROXY={proxy}` | Windows 11, Node 26: both |
| Python `requests` | `REQUESTS_CA_BUNDLE={ca}` | the site only: other hosts fail, as the file replaces the roots |
| Python `ssl` | `create_default_context(cafile=...)` | needs the leaf's Authority Key Identifier (Python 3.13 checks strictly); ssoxy adds it |
| Scrapy | `HTTPS_PROXY={proxy}`: it doesn't check certificates by default | both |
| Chromium, any OS (Playwright, Puppeteer, Crawlee) | `--ignore-certificate-errors-spki-list=` the CA key's SHA-256 | Windows 11, Playwright's headless shell: both; without it `ERR_CERT_AUTHORITY_INVALID` |
| Chromium on Linux | an NSS database at `$HOME/.pki/nssdb`, writable | in Apify's Playwright image |
| Google Chrome | the `CACertificates` policy | Chrome 158 in Apify's image |
| Firefox with Apify's `system-cert-store` policy | `/etc/ssl/certs/ca-certificates.crt` with the CA added | RAG Web Browser in its image |
| Crawlee 4 `CheerioCrawler` | its default client, impit, takes no CA; `FetchHttpClient` with Node's own proxy does | both, with `FetchHttpClient` |
| Go 1.27 | `SSL_CERT_FILE={ca}` replaces the platform store (ADR 0016) | the site only |

## Consequences

- Any scraper the user trusts gets the session for one site without seeing a cookie, and can use
  the site's real URL.
- ssoxy answers for one host, so `www.mercadolivre.com.br` gets the session and
  `lista.mercadolivre.com.br` passes through without it. One host per run, as elsewhere in ssoxy.
- Trusting `{ca}` in a desktop profile or the system's store would outlive the run: the recipes
  trust it per process, and leave profile-wide ways to throwaway containers.
- For the owner's sites, ssoxy-webtools stays the tool. Closed store actors stay on Apify, through
  Apify's MCP server.

## Alternatives

- `ssoxy-actors`: a binary that fetched open-licensed actors at pinned commits, built them, ran
  them in Docker on an internal network whose only way out was ssoxy, and served them as MCP tools
  with their own input schemas. It worked: Cheerio, Playwright and RAG Web Browser got the session
  through the tunnel, and Mercado Livre without a session went to its sign-in wall. Dropped for
  what it covers, six generic actors, against what it costs, a container toolchain and a binary.
- `initialCookies` in an actor's input: the cookie values leave ssoxy, and only the browsers' first
  page gets them.
- A CDP endpoint to the user's browser: every site's session, for any code.
- Copying store actors' code: the terms forbid it, and 98% hide it.

## Real-world results

Windows 11, with a test cookie seeded in place of a session (`--seed-cookie`); httpbin.org echoes the
cookies it gets, and example.com stands for every other host.

| Client | httpbin.org/cookies | example.com |
| --- | --- | --- |
| curl 8 (Schannel), `--cacert {ca}` | the seeded cookie | TLS error, as `--cacert` replaces the roots; untouched without it |
| Node 26 `fetch` | the seeded cookie | untouched |
| Python `requests` | the seeded cookie | TLS error, as expected |
| Scrapy | the seeded cookie | untouched |
| Playwright (Python), headless shell | the seeded cookie | untouched |
| Crawlee 4 `PlaywrightCrawler`, `CheerioCrawler` with `FetchHttpClient` | the seeded cookie | untouched |
| silkworm | TLS error with wreq's `CertStore`, and its log printed the proxy URL with the token | untouched |

In Docker in WSL, Apify's own images, through the `ssoxy-actors` prototype: Cheerio and Playwright
Scraper got the seeded cookie; Mercado Livre without a session went to
`/gz/account-verification`; AliExpress loaded with `waitUntil: domcontentloaded`; RAG Web Browser's
Firefox trusted the CA, and Google answered with its "having trouble" page. RAG Web Browser
searches only through Apify Proxy's `GOOGLE_SERP` group, a paid platform feature.
