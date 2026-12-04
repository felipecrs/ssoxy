# Scrapers with your session

A scraper you run under `ssoxy-<method> run` can reach the site with your session without ever
seeing a cookie. It uses ssoxy as its HTTPS proxy, `{proxy}`, and trusts the certificate ssoxy
makes for the site, whose CA's certificate is the file `{ca}`. It keeps the site's real URLs.

- Only the site's own host gets the session. Every other host passes through ssoxy untouched, with
  its real certificate: `https://shop.example.org` gets the session, `https://cdn.example.org` and
  `https://lista.shop.example.org` don't.
- The CA's key never leaves ssoxy's memory, and the CA can vouch for that one host only.
- Keep the token in `--env` values, as below. ssoxy refuses it in the command's arguments, which
  other users can read.
- ssoxy adds no stealth and gets around no captchas: the site sees whatever the scraper's
  framework sends.

The recipes use `https://shop.example.org` and `ssoxy-cookies --browser brave`; any method works.
Each was tested on Windows 11 on 2026-12-04, with httpbin.org standing in for the site. See
[ADR 0018](adr/0018-open-source-actors.md).

## curl

```sh
ssoxy-cookies run https://shop.example.org --browser brave --env 'HTTPS_PROXY={proxy}' -- curl -s --ssl-revoke-best-effort --cacert '{ca}' https://shop.example.org/account
```

`--ssl-revoke-best-effort` is for Windows' own curl, which checks revocation and can't for a CA made
for the run. Other builds ignore it.

## Node.js

Node 24 and later use `HTTPS_PROXY` for `fetch` once `NODE_USE_ENV_PROXY=1` is set, and add
`NODE_EXTRA_CA_CERTS` to their own roots:

```sh
ssoxy-cookies run https://shop.example.org --browser brave --env 'HTTPS_PROXY={proxy}' --env NODE_USE_ENV_PROXY=1 --env 'NODE_EXTRA_CA_CERTS={ca}' -- mise x node -- node scrape.mjs
```

## Python

Scrapy uses `HTTPS_PROXY` and doesn't check certificates unless told to, so it needs no `{ca}`:

```sh
ssoxy-cookies run https://shop.example.org --browser brave --env 'HTTPS_PROXY={proxy}' -- mise x pipx:scrapy -- scrapy runspider spider.py -o items.jsonl
```

`requests` takes the CA from `REQUESTS_CA_BUNDLE`, which replaces its roots: the site works and
every other HTTPS host fails. A script that needs both loads `{ca}` into its own SSL context.

```sh
ssoxy-cookies run https://shop.example.org --browser brave --env 'HTTPS_PROXY={proxy}' --env 'REQUESTS_CA_BUNDLE={ca}' -- mise x uv -- uv run --with requests scrape.py
```

## Playwright and other Chromium scrapers

Chromium trusts the CA on any OS when started with
`--ignore-certificate-errors-spki-list=<the SHA-256 of the CA's public key, base64>`, which leaves
every other certificate checked as usual. Give the browser ssoxy as its proxy with `{url}` and the
token as the password:

```python
# scrape.py: run with --env 'PROXY={url}' --env 'TOKEN={token}' --env 'CA={ca}'
import base64, hashlib, os
from cryptography import x509
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from playwright.sync_api import sync_playwright

key = x509.load_pem_x509_certificate(open(os.environ["CA"], "rb").read()).public_key()
spki = base64.b64encode(hashlib.sha256(key.public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)).digest()).decode()
with sync_playwright() as p:
    browser = p.chromium.launch(
        proxy={"server": os.environ["PROXY"], "username": "ssoxy", "password": os.environ["TOKEN"]},
        args=[f"--ignore-certificate-errors-spki-list={spki}"],
    )
    page = browser.new_page()
    page.goto("https://shop.example.org/orders")
    print(page.inner_text("main"))
```

```sh
ssoxy-cookies run https://shop.example.org --browser brave --env 'PROXY={url}' --env 'TOKEN={token}' --env 'CA={ca}' -- mise x uv -- uv run --with playwright --with cryptography scrape.py
```

## Other ways to trust `{ca}`

| Client | How |
| --- | --- |
| Chromium on Linux | add `{ca}` to the NSS database in `$HOME/.pki/nssdb` with `certutil` |
| Google Chrome | name `{ca}` in its `CACertificates` policy |
| Firefox | with the `system-cert-store` policy, append `{ca}` to `/etc/ssl/certs/ca-certificates.crt` |
| Go, OpenSSL-based tools | `SSL_CERT_FILE={ca}`, which replaces the roots: other HTTPS hosts fail |

The first three were tested in Apify's Linux images, in Docker. `SSL_CERT_FILE` was tested in
[ADR 0016](adr/0016-show-the-sites-own-urls.md).

## Crawlee

Crawlee's browser crawlers take ssoxy in `proxyUrls` and Chromium the flag above. Its HTTP crawlers'
default client, impit, takes no extra CA; `FetchHttpClient` uses Node's own `fetch`, proxy and CA:

```js
// crawl.mjs: run with --env 'SSOXY_PROXY={proxy}' --env 'SSOXY_CA={ca}'
//   --env 'HTTPS_PROXY={proxy}' --env NODE_USE_ENV_PROXY=1 --env 'NODE_EXTRA_CA_CERTS={ca}'
import { CheerioCrawler, PlaywrightCrawler, ProxyConfiguration } from 'crawlee';
import { FetchHttpClient } from '@crawlee/http-client';
import { X509Certificate, createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';

const key = new X509Certificate(readFileSync(process.env.SSOXY_CA)).publicKey;
const spki = createHash('sha256').update(key.export({ type: 'spki', format: 'der' })).digest('base64');

await new PlaywrightCrawler({
    proxyConfiguration: new ProxyConfiguration({ proxyUrls: [process.env.SSOXY_PROXY] }),
    launchContext: { launchOptions: { args: [`--ignore-certificate-errors-spki-list=${spki}`] } },
    async requestHandler({ page, pushData }) { await pushData({ title: await page.title() }); },
}).run(['https://shop.example.org/orders']);

await new CheerioCrawler({
    httpClient: new FetchHttpClient(),
    async requestHandler({ $, pushData }) { await pushData({ title: $('title').text() }); },
}).run(['https://shop.example.org/orders']);
```

Tested with Crawlee 4.0.0 and Playwright's headless shell.

<!-- TODO: once apify/impit has an issue for extra CA certificates, link it here, and drop
FetchHttpClient when impit takes a CA. -->


## An open-source Apify actor

An actor whose source is out under an open-source license runs from its own directory with the
Apify CLI's `apify run`. Its input takes ssoxy as `proxyConfiguration.proxyUrls`, and a launcher
builds that input from the environment, where the token is, and pipes it in:

```js
// run-actor.mjs
import { spawnSync } from 'node:child_process';
const input = {
    startUrls: [{ url: 'https://shop.example.org/orders' }],
    pageFunction: 'async function pageFunction({ $, request }) { return { url: request.url, title: $("title").text() }; }',
    proxyConfiguration: { useApifyProxy: false, proxyUrls: [process.env.SSOXY_PROXY] },
};
const run = spawnSync('apify', ['run', '--input-file', '-'], { input: JSON.stringify(input), stdio: ['pipe', 'inherit', 'inherit'], shell: true });
process.exit(run.status ?? 1);
```

```sh
cd actor-scraper/packages/actor-scraper/cheerio-scraper
ssoxy-cookies run https://shop.example.org --browser brave --env 'SSOXY_PROXY={proxy}' --env 'NODE_EXTRA_CA_CERTS={ca}' -- mise x npm:apify-cli npm:pnpm -- node run-actor.mjs
```

The items land in `storage/datasets/default/`. Tested with Cheerio Scraper from
[apify/actor-scraper](https://github.com/apify/actor-scraper) after `pnpm install` and a build of
`packages/scraper-tools`. Web, Playwright, Puppeteer and Camoufox Scraper live in the same
repository, and [RAG Web Browser](https://github.com/apify/actor-rag-web-browser) in its own; a
browser actor also needs the Chromium flag above, or Firefox's store from the table above. Only
Cheerio Scraper was run with `apify run`; Playwright Scraper and RAG Web Browser ran in Docker
through an earlier prototype (ADR 0018). RAG Web Browser's search mode needs Apify Proxy's paid
`GOOGLE_SERP` group, so only its URL mode works locally.

Most of Apify's store hides its code, and its terms allow running those actors only on Apify: run
them there, through [Apify's MCP server](https://github.com/apify/apify-mcp-server). They get no
session.

## Not covered

- [crw](https://github.com/fastcrw/crw) takes a proxy (`--proxy`, `CRW_CRAWLER__PROXY_LIST`), and
  its documentation names no way to add a CA. Not tested.
- [silkworm](https://github.com/BitingSnakes/silkworm) failed the CA check with wreq's
  `CertStore`, and its log printed the proxy URL, token included.
