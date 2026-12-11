---
title: "Scrapers with your session"
description: "Tested recipes for curl, Python, Node.js, Playwright, Crawlee and open-source Apify actors through ssoxy."
sidebar:
  order: 5
  label: "Scrapers"
---

A scraper you run under `ssoxy run` can reach the site with your session without ever
seeing a cookie. It uses ssoxy as its HTTPS proxy, `{proxy}`, and trusts the certificate ssoxy
makes for the site, whose CA's certificate is the file `{ca}`. It keeps the site's real URLs.

- Only the site's own host and port get the session. A `CONNECT` to any other host passes through
  ssoxy untouched, with its real certificate, and so does `http://` to any host: with
  `https://shop.example.org` as the site, `https://cdn.example.org`,
  `https://lista.shop.example.org` and `http://shop.example.org` get no session.
- In a browser, another site's page never gets the session: not its fetches or forms, and not a link
  that opens the site. A frame of the site inside another site gets `403`. When the session expires,
  only a command's request (no `Sec-Fetch-Site`, and at `http://ssoxy.invalid` a `User-Agent` that
  names no browser or engine, as PowerShell's) or a page you open yourself (`Sec-Fetch-Site: none`)
  opens the login page or reads the session as usual. Other requests read it again only where that
  shows nothing (Firefox's cookies, the extension), at most once every 10 seconds: sign in and
  retry. With any other method, sign in and run the command again, or switch to one of those. Give the browser `bypass: "ssoxy.invalid"`, as the
  recipes do, so no page can reach ssoxy's own `http://` name. See
  [SECURITY.md](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#https-through-the-proxy).
- ssoxy passes nothing on to a loopback, private or other special-use address. Put an internal host
  the command needs in `NO_PROXY`. ssoxy dials other hosts' `CONNECT` directly, past a company proxy
  ([company machines](/guides/company-machines/#proxies-and-tls-inspection)): where only that proxy
  reaches the internet, they fail with `502`.
- WebSockets get `501`, through the tunnel as at `{url}`.
- ssoxy drops the CA's key once it has signed the site's certificate. A name constraint limits the
  CA to the site's host and its subdomains, so a client that trusts `{ca}` as a root still checks
  every other site's certificate as usual. Chromium's SPKI flag, below, is looser: keep `{ca}` to
  yourself.
- Keep the token in `--env` values, as below. ssoxy refuses it in the command's arguments, which
  other users can read.
- The proxy adds no stealth and gets around no captchas: the site sees whatever the scraper's
  framework sends. (Only `ssoxy web`'s own browser hides its automation marks, ADR 0026, and its quiet fetch sends Chrome's TLS fingerprint, ADR 0058.)

The recipes use `https://shop.example.org` and the default extension method; any method works,
though after the session expires, a page's requests read it again only with Firefox's cookies or the
extension. In the tunnel, `Sec-Fetch-Site` decides which requests are a page's;
at `http://ssoxy.invalid`, a request with `Sec-Fetch-Site` gets `403`, and a `User-Agent` that names
a browser makes a request a page's. Tools that imitate a browser (got-scraping, impit, yt-dlp,
curl_cffi) can land in any of these, depending on the fingerprint they pick, so check what yours
sends.
Each was tested on Windows 11 on 2026-12-04, with httpbin.org standing in for the site. See
[ADR 0018](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0018-open-source-actors.md). `NO_PROXY=` and `no_proxy=` keep an inherited list
from sending the command around ssoxy; ssoxy sets `https_proxy` and `HTTPS_PROXY` alike.

The commands call each tool by name and assume it is installed, as
[Install the tools ssoxy runs](/guides/install-tools/) describes: `mise use -g node` for the Node.js
recipes, `mise use -g uv` for `uv run`, `mise use -g uv pypi:scrapy` for Scrapy, and
`mise use -g node npm:apify-cli npm:pnpm` for the Apify actor. They also assume the site is in your
`allow` list: `ssoxy allow add shop.example.org`, once ([why](/guides/connect-a-tool/)).

## curl

```sh
ssoxy run https://shop.example.org --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= -- curl -s --cacert '{ca}' https://shop.example.org/account
```

Windows' own curl checks revocation: the site's certificate names a CRL that ssoxy serves on its
own address, so that check passes. Windows fetches that CRL with its own proxy settings, not the
command's: a company proxy there must leave out `127.0.0.1`, or curl can fail with "the revocation
server was offline". On Windows, `--cacert` replaces the system's roots, so a curl
that needs other HTTPS hosts too reaches them in a second run without it. Debian's and Ubuntu's
curl still check `/etc/ssl/certs` as well.

## Node.js

Node 24 and later use `HTTPS_PROXY` for `fetch` once `NODE_USE_ENV_PROXY=1` is set, and add
`NODE_EXTRA_CA_CERTS` to their own roots:

```sh
ssoxy run https://shop.example.org --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= --env NODE_USE_ENV_PROXY=1 --env 'NODE_EXTRA_CA_CERTS={ca}' -- node scrape.mjs
```

## Python

Scrapy uses `HTTPS_PROXY` and doesn't check certificates unless told to, so it needs no `{ca}`:

```sh
ssoxy run https://shop.example.org --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= -- scrapy runspider spider.py -o items.jsonl
```

`requests` takes the CA from `REQUESTS_CA_BUNDLE`, which replaces its roots: the site works and
every other HTTPS host fails. A script that needs both loads `{ca}` into its own SSL context.

```sh
ssoxy run https://shop.example.org --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= --env 'REQUESTS_CA_BUNDLE={ca}' -- uv run --with requests scrape.py
```

## Playwright and other Chromium scrapers

Chromium trusts the CA on any OS when started with
`--ignore-certificate-errors-spki-list=<the SHA-256 of the CA's public key, base64>`. The flag
accepts any chain that holds the CA's certificate, for any host, so it is safe only while that
certificate stays private: ssoxy writes `{ca}` for you alone (mode 0600 on Linux and macOS), and
the recipe hands it to nothing else. Give the browser ssoxy as its proxy with `{url}`, the token as
the password, and `ssoxy.invalid` in `bypass`, so that no page the browser opens can reach ssoxy's
`http://` name:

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
        proxy={"server": os.environ["PROXY"], "username": "ssoxy", "password": os.environ["TOKEN"], "bypass": "ssoxy.invalid"},
        args=[f"--ignore-certificate-errors-spki-list={spki}"],
    )
    page = browser.new_page()
    page.goto("https://shop.example.org/orders")
    print(page.inner_text("main"))
```

```sh
ssoxy run https://shop.example.org --env 'PROXY={url}' --env 'TOKEN={token}' --env 'CA={ca}' -- uv run --with playwright --with cryptography scrape.py
```

## Other ways to trust `{ca}`

Prefer a way that lasts one process, as in the recipes above: `--cacert`, `NODE_EXTRA_CA_CERTS`,
`REQUESTS_CA_BUNDLE` or Chromium's SPKI flag. OpenSSL-based tools take `SSL_CERT_FILE={ca}`
for one process too, which replaces their roots, so other HTTPS hosts fail (tested in
[ADR 0016](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0016-show-the-sites-own-urls.md)). Go on Linux adds it to the system's roots. Go on
Windows and macOS reads it, alone, from Go 1.27 on, and in a tool whose `go.mod` is older only
with `GODEBUG=x509sslcertoverrideplatform=1`
([crypto/x509](https://pkg.go.dev/crypto/x509#SystemCertPool)).

The ways below change trust for a whole profile or machine. Use them only inside a throwaway
container that goes with the run, never in your desktop browser's profile or your system's store:
the file changes with every run, and a CA left trusted there outlives it.

| Client | How, inside a throwaway container only |
| --- | --- |
| Chromium on Linux | add `{ca}` to the NSS database in `$HOME/.pki/nssdb` with `certutil` |
| Google Chrome | name `{ca}` in its `CACertificates` policy |
| Firefox | with the `system-cert-store` policy, append `{ca}` to `/etc/ssl/certs/ca-certificates.crt` |

These three were tested in Apify's Linux images, in Docker.

## Crawlee

Give a browser crawler ssoxy in Playwright's own `launchOptions.proxy`, as above, never in
`proxyConfiguration`: for a browser, Crawlee hands a proxy URL with a password to proxy-chain, which
serves it again on a local port with no password, open to anything on the machine. Its HTTP
crawlers' default client, impit, takes no extra CA; `FetchHttpClient` uses Node's own `fetch`, proxy
and CA:

```js
// crawl.mjs: run with --env 'SSOXY_URL={url}' --env 'SSOXY_TOKEN={token}' --env 'SSOXY_CA={ca}'
//   --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= --env NODE_USE_ENV_PROXY=1
//   --env 'NODE_EXTRA_CA_CERTS={ca}'
import { CheerioCrawler, PlaywrightCrawler } from 'crawlee';
import { FetchHttpClient } from '@crawlee/http-client';
import { X509Certificate, createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';

const key = new X509Certificate(readFileSync(process.env.SSOXY_CA)).publicKey;
const spki = createHash('sha256').update(key.export({ type: 'spki', format: 'der' })).digest('base64');

await new PlaywrightCrawler({
    launchContext: { launchOptions: {
        proxy: { server: process.env.SSOXY_URL, username: 'ssoxy', password: process.env.SSOXY_TOKEN, bypass: 'ssoxy.invalid' },
        args: [`--ignore-certificate-errors-spki-list=${spki}`],
    } },
    async requestHandler({ page, pushData }) { await pushData({ title: await page.title() }); },
}).run(['https://shop.example.org/orders']);

await new CheerioCrawler({
    httpClient: new FetchHttpClient(),
    async requestHandler({ $, pushData }) { await pushData({ title: $('title').text() }); },
}).run(['https://shop.example.org/orders']);
```

Tested with Crawlee 4.0.0 and Playwright's headless shell. Crawlee 4 still starts a local
proxy-chain server for each browser, with no password and no upstream; it never reaches ssoxy, so it
carries no session.

<!-- TODO: drop FetchHttpClient and its note above once https://github.com/apify/impit/issues/649 is fixed and released in Crawlee's impit. -->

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
ssoxy run https://shop.example.org --env 'SSOXY_PROXY={proxy}' --env 'NODE_EXTRA_CA_CERTS={ca}' -- node run-actor.mjs
```

The items land in `storage/datasets/default/`. `apify run` also writes its input, the token in
`proxyUrls` included, to `storage/key_value_stores/default/INPUT.json`, readable by other users on
Linux and macOS (mode 0644), where it stays if the run is killed. The token is good only for that
run and only on `127.0.0.1`, but run the actor in a throwaway container or a working directory only
you can read, and delete `storage/` after. Tested with Cheerio Scraper from
[apify/actor-scraper](https://github.com/apify/actor-scraper) after `pnpm install` and a build of
`packages/scraper-tools`. It fetches with got-scraping, which talks to ssoxy itself with the headers
of the browser fingerprint it picks, and ssoxy takes them at their word. With
`Sec-Fetch-Site: same-site`, as a browser on a sibling subdomain would send, its reads get the
session, its writes go without it, and an expired session never opens the login page, so sign in and
run it again.

Run a browser actor only in a container with its own network namespace, never with
`--network host` and never with `apify run` on your machine. Web, Playwright, Puppeteer and Camoufox
Scraper (in the same repository) and [RAG Web Browser](https://github.com/apify/actor-rag-web-browser)
take the proxy from their input's `proxyConfiguration`, which Crawlee serves again on a local port
with no password, as above: inside the container, only the actor can reach it. They also need the
Chromium flag above or, in that container, Firefox's store from the table above.

Their input takes no Chromium arguments, so they can't leave `ssoxy.invalid` out of the proxy. Any
page such an actor loads can then send a blind `GET` to `http://ssoxy.invalid/<path>`, and it
reaches the site with your session: an `https://` page by navigating there or opening a window (its
fetches are mixed content, which the browser blocks), an `http://` page with a fetch too. The page
can't read the answer, but a `GET` that changes something still runs. Playwright and Camoufox
Scraper block it with this `preNavigationHooks` in their input:

```js
preNavigationHooks: `[async ({ page }) => {
    await page.context().route((url) => url.hostname === 'ssoxy.invalid', (route) => route.abort());
}]`,
```

Web and Puppeteer Scraper block most of it with request interception, which this hook also sets on
every window a page opens (`window.open`, a form or link with `target="_blank"`). What a new window
sends while it first loads still goes out, at any depth:

```js
preNavigationHooks: `[async ({ page }) => {
    const guard = async (p) => {
        if (!p || p.ssoxyGuarded) return;
        p.ssoxyGuarded = true;
        p.on('request', (r) => new URL(r.url()).hostname === 'ssoxy.invalid' ? r.abort() : r.continue());
        await p.setRequestInterception(true);
    };
    const browser = page.browser();
    if (!browser.ssoxyGuarded) {
        browser.ssoxyGuarded = true;
        browser.on('targetcreated', async (t) => guard(await t.page()));
    }
    await guard(page);
}]`,
```

RAG Web Browser takes no hooks. For what the hooks leave open, run these actors only on sites whose
`GET`s change nothing, or accept that risk ([SECURITY.md](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#https-through-the-proxy)).
What the browser sends on its own carries its `User-Agent`, which names a browser or engine, so it
can't open the login page or notify. Script on the site's own page, in an actor that runs Firefox
such as RAG Web Browser, can still send another `User-Agent` and act as a command
([SECURITY.md](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#https-through-the-proxy)). The hooks were tested with Crawlee 4's
`PlaywrightCrawler` and `PuppeteerCrawler` in Apify's `actor-node-playwright-chrome:22` and
`actor-node-puppeteer-chrome:22` images, with no network, against an `http://` page that sends 11
requests to `ssoxy.invalid`: a fetch, an image, a frame, a beacon, a Worker's fetch, a window, a
form to a new window and a navigation, the fetch of a window it opens, and two fetches of the window
that one opens, one as it loads and one 1.5 seconds later. Playwright's hook let none through.
Puppeteer's let through four, in both of two runs, all sent as a new window first loads: the window,
the form, and the first fetch of each opened window; the browser also fetched `/favicon.ico` for the
window it opened at `ssoxy.invalid`. Camoufox Scraper's was not run. Playwright Scraper and RAG Web
Browser ran in Docker through an earlier prototype (ADR 0018). RAG Web Browser's search mode needs
Apify Proxy's paid `GOOGLE_SERP` group, so only its URL mode works locally.

Most of Apify's store hides its code, and its terms allow running those actors only on Apify: run
them there, through [Apify's MCP server](https://github.com/apify/apify-mcp-server). They get no
session.

## Not covered

- [crw](https://github.com/fastcrw/crw) takes a proxy (`--proxy`, `CRW_CRAWLER__PROXY_LIST`), and
  its documentation names no way to add a CA. Not tested.
- [silkworm](https://github.com/BitingSnakes/silkworm) failed the CA check with wreq's
  `CertStore`, and its log printed the proxy URL, token included.
