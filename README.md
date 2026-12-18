# ssoxy

Run CLIs, MCP servers and scrapers with the session you're already signed in to in your browser,
so they need no API token and you never copy a cookie.

**[Documentation](https://ssoxy.felipecrs.com)** · [Install](#install) · [Security model](SECURITY.md) · [Contributing](CONTRIBUTING.md)

## The problem

Your company's Grafana, Argo CD or Vault sits behind single sign-on: Google IAP, oauth2-proxy,
Cloudflare Access, or the app's own login page. You use it in your browser all day. Your agent's
MCP server can't, because there is no API token for it, or you aren't allowed one.

You can copy the session cookie into the tool, but then it sits in a config file and stops working
when the session ends. You can have the agent drive a browser instead, but page by page it is slow,
and the MCP server you wanted goes unused.

## How it works

ssoxy runs your command behind a proxy on `127.0.0.1`. Each request the command makes goes to the
real site with your browser session attached:

```sh
ssoxy run https://grafana.example.org --mcp --env 'GRAFANA_URL={url}' \
  --env 'GRAFANA_SERVICE_ACCOUNT_TOKEN={token}' -- mcp-grafana
```

<img src="site/src/assets/how-it-works.svg" width="640" alt="Claude Code asks about a Grafana dashboard. The Grafana MCP server sends its request to ssoxy on 127.0.0.1 with a random token. ssoxy takes the session from your browser, sends the request to Grafana with it, and the answer flows back. The cookie never reaches the MCP server or Claude Code.">

- `{url}` becomes the proxy's address, and `{token}` a random token the command must send.
- The ssoxy browser extension hands ssoxy the cookies of the sites you allowed, from your running
  browser, and only for sites in your `allow` list (`ssoxy allow add <host>`). ssoxy can also read the browser's cookie store directly, Firefox's included.
- When the session expires, ssoxy opens the site and waits for it to renew the session by itself
  (single sign-on sites do), and asks you to sign in only if it does not, then carries on with no
  restart.

## When to use it

Use ssoxy when a tool needs a web app you can open in your browser, and an API token is not an
option:

- MCP servers for internal apps behind SSO, run locally, or
  [remote ones behind IAP](https://ssoxy.felipecrs.com/guides/remote-mcp/).
- CLIs such as `teamcity`, `grafanactl` or `vault`, through a
  [shim](https://ssoxy.felipecrs.com/guides/cli-shims/) that keeps their own name.
- Scrapers in curl, Python, Node.js, Playwright or Crawlee that need your login.
- Web search for agents: `ssoxy web mcp` gives an agent web search, pages as Markdown, and
  product, hotel, flight and cashback search, loaded by your own browser, with no API key. It can
  also act for you, such as claiming a free game, once you confirm each run.

Prefer an API token when you can get a narrow one, or when the job runs with nobody signed in. Skip
ssoxy when the app refuses cookie-only API calls, or when you need WebSockets. ssoxy never solves a
captcha, and it is not a crawler. [Why ssoxy](https://ssoxy.felipecrs.com/why/) says when each fits,
and [Alternatives](https://ssoxy.felipecrs.com/why/alternatives/) compares it with the other tools.

## Compared with the workarounds

| | Copy the cookie (an exporter, `yt-dlp --cookies-from-browser`) | Agent drives a browser (Claude in Chrome, Playwright MCP, Chrome DevTools MCP) | ssoxy |
|-|-----------------------------|--------------------------------|-------|
| The tool sees your cookie | Yes, in a file or config | No | No |
| When the session ends | Copy it again by hand | The agent signs in again, or you do | ssoxy opens the site to renew it, asks you to sign in only if that fails, and goes on |
| Works with existing MCP servers and CLIs | Yes | No, the agent clicks through pages | Yes |
| Speed | API calls | Page loads | API calls |

[Alternatives](https://ssoxy.felipecrs.com/why/alternatives/) names the tools, says where each one
(API tokens and search APIs too) is the better pick, and has the measurements.

## Security

- ssoxy sends your cookies only to the site you name, and only from the browser you allowed.
- Cookie values never go to logs or error messages, and the command never sees them. ssoxy writes
  none to disk, except that reading Firefox's cookies copies Firefox's own database for a moment.
- Every request to the proxy needs the random token, so web pages and other programs on the machine
  can't use your session.
- The extension reads nothing until you allow a site in its popup. It runs no content scripts on
  its own and never asks for the `debugger` permission.

Infostealers read a browser's cookies too, then send them off the machine. ssoxy runs as your own
command, keeps the cookies in memory, and sends them only to the site you named.
[SECURITY.md](SECURITY.md) has the full threat model.

## Numbers

| What | Result | Source |
|------|--------|--------|
| Tested integrations | 8 MCP servers and 3 CLIs, with configs that worked against a running app | [Recipes](https://ssoxy.felipecrs.com/recipes/mcp-servers/) |
| End-to-end in CI | Grafana, Argo CD and Vault MCP servers behind a real SSO login (Dex), signed in with Chromium and Firefox | [SSO lab](docs/e2e-tests.md#the-sso-lab) |
| A new login counts | Extension: at the next request. Cookie store: 24 to 30 s (Chromium), 12 to 15 s (Firefox) | [How it works](https://ssoxy.felipecrs.com/concepts/how-it-works/#how-soon-a-new-login-counts) |
| Reading a public page, tokens (median of 6 pages) | `ssoxy web fetch` 4,681. Playwright MCP snapshot 22,260, Chrome DevTools MCP snapshot 14,789, the page text alone about 5,000. Reading a Grafana dashboard: 381 through its MCP server behind ssoxy, 3,253 to 4,105 as a snapshot | [Alternatives](https://ssoxy.felipecrs.com/why/alternatives/) |
| Google search, pages with results | Plain HTTP fetch 0 of 6. A browser that says it's headless 0 of 3. A browser that looks regular 3 of 3 | [ADR 0017](docs/adr/0017-web-tools.md) |
| DuckDuckGo, pages with results | Plain HTTP fetch 0 of 7. A browser that looks regular 5 of 5 | [ADR 0017](docs/adr/0017-web-tools.md) |
| Mercado Livre listings without your session | 0 of 21, whatever fetched them: the site wants a signed-in visitor | [ADR 0017](docs/adr/0017-web-tools.md) |

## Install

Install with [mise](https://mise.jdx.dev) (2026.9.16 or later), which checks the release's
signature before it installs:

```sh
mise use -g packslip:github.com/felipecrs/ssoxy
```

Then add the extension to your browser (`chrome`, `edge`, `brave`, `brave-origin` or `chromium`), and allow a site
in its popup:

```sh
ssoxy setup --browser chrome
```

Builds for Linux, macOS and Windows, on x86_64 and ARM64. No mise? The
[install page](https://ssoxy.felipecrs.com/getting-started/install/) has plain download commands,
and it covers company machines.

## Try it

Sign in at [en.wikipedia.org](https://en.wikipedia.org), allow the site in the extension, tell
ssoxy once that it may use your session (`ssoxy allow add en.wikipedia.org`), and ask the API who
you are:

```sh
ssoxy run https://en.wikipedia.org --env 'TOKEN={token}' -- curl -s --variable %TOKEN --expand-user "ssoxy:{{TOKEN}}" '{url}/w/api.php?action=query&meta=userinfo&format=json'
```

The answer has your user name. In an MCP host, put ssoxy in front of the server's command:

```json
{
  "mcpServers": {
    "app": {
      "command": "ssoxy",
      "args": [
        "run", "https://app.example.org", "--mcp", "--env", "APP_TOKEN={token}", "--",
        "mise", "x", "npm:some-mcp-server", "--",
        "some-mcp-server", "--url", "{url}"
      ]
    }
  }
}
```

## Learn more

- [Documentation](https://ssoxy.felipecrs.com): guides, recipes, and the CLI and config reference.
  Agents can read it whole at [llms-full.txt](https://ssoxy.felipecrs.com/llms-full.txt).
- [The dashboard](https://ssoxy.felipecrs.com/guides/dashboard/): `ssoxy` with no command, in a terminal,
  shows what is in use, the sites and the allow list, the log and the health checks.
- [Design decisions](docs/adr): why ssoxy works the way it does, with the measurements.
- [CONTRIBUTING.md](CONTRIBUTING.md): build, test and release.
- [PRIVACY.md](PRIVACY.md): what the extension reads and where it goes.

## Support

ssoxy is free. If it saves you time, you can [sponsor it](https://github.com/sponsors/felipecrs).

## License

MIT. The extension bundles Mozilla's [Public Suffix List](https://publicsuffix.org/list/), which is under the
[MPL-2.0](https://mozilla.org/MPL/2.0/), in `crates/extension/extension/suffixes.js`.
