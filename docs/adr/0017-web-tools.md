# ADR 0017: Web tools for agents load pages in a real browser and don't hide that it is automated

Status: proposed (2026-12-04)

## Context

Agents need four things from the web: search, a page's text, product prices across stores, and the
cashback each rewards program pays at a store. The usual tools fetch over plain HTTP from the
agent's machine or call a paid API, and the sites that matter most here (Google, Mercado Livre,
AliExpress, Google Shopping, CompareMania) either need JavaScript or answer such requests with a
captcha.

ssoxy already drives the user's browser over the DevTools protocol (ADR 0003): its own profile,
started without a window (`dedicated`), or the user's running browser after one click
(`running`). The question was which way of getting a page returns the real page most often, and
what ssoxy may do to get there.

### Measurement

Three ways of getting a page, on the owner's sites plus three references, from one machine in
Brazil on 2026-12-04, with Chrome 158 headless on throwaway profiles (`--user-data-dir` in a temp
folder), DevTools over a port:

- plain: an HTTP GET from Node with Chrome's headers;
- in-page: `fetch()` run in a tab already on the site's origin;
- render: navigate a tab, wait for the content, read the DOM.

Each cell is pages with the real content / pages tried, over two runs per user agent: headless
Chrome's own user agent ("HeadlessChrome") and the same with "Chrome" in its place.

| Site | Plain | In-page | Render, "HeadlessChrome" | Render, "Chrome" |
|------|------:|--------:|-------------------------:|-----------------:|
| google.com search | 0/6 | 0/6 | 0/3 | 3/3 |
| shopping.google.com (`udm=28`) | 0/4 | 2/4 | 0/2 | 2/2 |
| bing.com | 4/4 | 4/4 | 1/2 | 2/2 |
| html.duckduckgo.com | 0/7 | 0/7 | 0/2 | 5/5 |
| mercadolivre.com.br listings | 0/8 | 0/7 | 0/4 | 0/2 |
| aliexpress.com search | 6/6 | 6/6 | 4/4 | 2/2 |
| amazon.com.br search | 4/6 | 4/6 | 4/4 | 2/2 |
| comparemania.com.br | 7/8 | 7/8 | 5/5 | 3/3 |
| en.wikipedia.org, docs.rs | 5/5 | 3/5 | 3/3 | 2/2 |

What failed, and how:

- Google answers plain and in-page requests with a page that needs JavaScript, and a headless
  browser that calls itself "HeadlessChrome" with `/sorry/`, its captcha.
- Mercado Livre sends every browser without its session cookie to `/gz/account-verification`, a
  sign-in page, in every approach: listings need a signed-in profile.
- AliExpress serves its first cards to any approach, and the rest only as a rendered page scrolls.

Rendering is the only way that ever reads Google, DuckDuckGo and the lazy AliExpress cards, so
ssoxy renders.

### What tells the dedicated browser apart

ssoxy starts its dedicated browser with `--remote-debugging-pipe`, so that no other local process
can reach a browser that holds the user's sessions (ADR 0003). Measured in the same setup, one
search each:

| DevTools channel | User agent | `navigator.webdriver` | Google |
|------------------|------------|-----------------------|--------|
| port | `--user-agent` flag, "Chrome" | false | results |
| port | `Network.setUserAgentOverride`, "Chrome" | false | results (4 of 4) |
| pipe | `Network.setUserAgentOverride`, "Chrome" | true | captcha (2 of 2, and every try from ssoxy-webtools) |

Chrome marks a browser driven over the pipe as automated (`navigator.webdriver`), and Google, and
DuckDuckGo with its own challenge, turn it away. Getting past that would take hiding the mark:
the `AutomationControlled` blink feature turned off, a renamed user agent, a debugging port in
place of the pipe.

## Decision

ssoxy-webtools, a binary of its own, loads every page in a real browser tab over the DevTools
protocol and reads the rendered DOM. It reaches the browser as ssoxy-devtools does: `dedicated` by
default, so nothing shows on screen and nobody clicks, or `running` with `--devtools running`.

**ssoxy does not hide that its browser is automated.** No renamed user agent, no
`navigator.webdriver` cleared, no stealth flags, and it never solves or works around a captcha. A
site that turns the automated browser away gets a refusal the agent can act on: what happened, to
leave the site alone for a few minutes, and the other engines or stores to try. In `dedicated`
mode, searches and product searches leave out Google and Google Shopping unless the agent names
them, rather than asking Google only to get its captcha. `--devtools running` loads pages in the
user's own browser, which is a person's browser and not marked as automated; that is the way to
Google.

The rest:

- **Tools.** Four MCP tools over stdio, `search`, `fetch`, `search_products` and `cashback`, and
  the same four as commands. Each returns `structuredContent` with an `outputSchema`, the same
  JSON as its text content, and annotations: `readOnlyHint`, `idempotentHint`, `openWorldHint`,
  not destructive, and a `title`
  ([MCP 2025-11-25, Tools](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)).
  Markdown text in place of the JSON would have broken the spec's SHOULD for little: it measured
  8% shorter than compact JSON for a search (2,746 against 2,981 characters), and a page's
  Markdown escaped into a JSON string grows 1 to 4%. The commands print Markdown, for people. A
  refusal is a tool result with `isError`, so the model reads it.
- **fetch** pages through long pages by character, `start_index` and `max_length`, the shape of
  the reference [fetch server](https://github.com/modelcontextprotocol/servers/tree/main/src/fetch),
  and keeps a page for ten minutes so the next part needs no new load. `extract: auto` keeps the
  main content when [dom_smoothie](https://crates.io/crates/dom_smoothie) (Readability.js, ported)
  finds an article holding at least a quarter of the page's text, else the whole page without
  menus; [htmd](https://crates.io/crates/htmd) (Turndown's rules) writes the Markdown.
- **Extractors.** One file per search engine, store and cashback source, behind the `Engine`,
  `Store` and `Source` traits, each with a saved page as its test fixture. Adding a store is one
  file and one line in `STORES`.
- **Pace.** At most one page load per site every 1.5 seconds, and four tabs at a time, a person's
  pace for one person's use. A product search loads its stores side by side.
- **Name.** `ssoxy-webtools`, not `ssoxy-web`: mise's github backend picks a release asset by
  substring (`matching=`), and `ssoxy-web` is a substring of `ssoxy-web-store.zip`, the extension
  package each release already ships.

## Consequences

- With no setup, Bing, Amazon, AliExpress, CompareMania and ordinary pages work. Google, Google
  Shopping and DuckDuckGo need `--devtools running`; Mercado Livre needs a signed-in profile
  (`ssoxy-webtools login`).
- Bing answers the automated browser, but not always well: of seven live searches, one came back
  with results for only its first word and one empty.
- `running` mode opens and closes background tabs in the user's window, and the user clicks Allow
  once each time the MCP server starts.
- Site layouts change. Each extractor reads stable hooks (`data-*` attributes, ARIA labels, the
  stable part of a hashed class name) and fails as "found nothing", which the agent sees per store.

## Alternatives

- **Hide the automation** (renamed user agent, `navigator.webdriver` off, a port in place of the
  pipe). The measurement shows it gets Google and DuckDuckGo to answer the dedicated browser. It is
  also evading bot detection, which these sites use to decide who they serve; ssoxy acts for one
  person in their own browser, and says so when it is a robot.
- **Plain HTTP or in-page fetch.** Faster (0.1 to 1.5 s a page against 2 to 15 s for a render), but
  never reads Google or DuckDuckGo, and misses AliExpress's lazy cards.
- **Search APIs** (Google Programmable Search, Bing Web Search, Brave): keys, quotas and sign-up,
  where ssoxy's point is none of those.
- **`running` by default.** Every site works as in the user's own browser, but each start needs a
  click and the user must turn on remote debugging first: not zero-config.
