# ADR 0017: Web tools for agents load pages in a real browser and don't hide that it is automated

Status: proposed (2026-12-04)

## Context

Agents need four things from the web: search, a page's text, product prices across stores, and the
cashback each rewards program pays at a store. The usual tools fetch over plain HTTP from the
agent's machine or call a paid API, and the sites that matter most here (Google, Mercado Livre,
AliExpress, Google Shopping, CompareMania) either need JavaScript or answer such requests with a
captcha.

ssoxy already drives the user's browser over the DevTools protocol (ADR 0003): its own profile,
started without a window over `--remote-debugging-pipe` (`dedicated`), or the user's running
browser over the debugging port its `DevToolsActivePort` file names, after one click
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
protocol and reads the rendered DOM.

**ssoxy does not hide that its browser is automated.** No renamed user agent, no
`navigator.webdriver` cleared, no stealth flags or fingerprint changes, no proxy or identity
rotation, and it never solves or works around a captcha. A site that turns the automated browser
away gets a refusal the agent can act on: what happened, to leave the site alone for a few
minutes, and the other engines or stores to try.

**Two browsers, chosen per site.** ssoxy's own profile, started over the pipe without a window,
needs nothing from the user. The user's running browser is a person's browser and not marked as
automated; that is the way to Google. ssoxy reaches it two ways, in this order:

- The ssoxy extension (ADR 0002), for sites the user allowed in it. Over the same owner-checked
  native host pipe as cookies, ssoxy-webtools asks for a page; the extension opens it in a
  background tab (`active: false`), waits for it as ssoxy's own browser would, reads the HTML
  with `chrome.scripting` (and the page's app state, when a definition asks, in the page's world),
  and closes the tab. Nothing is clicked or typed. It needs the `scripting` permission and nothing
  else new: `tabs.create` and `tabs.remove` need no `tabs` permission, and the optional host
  permission the user grants per site already bounds which pages it can read. No dialog, no
  remote debugging. Measured in headless Chrome on a local page: 2.2 s, tab closed after, a site
  not allowed refused with how to allow it.
- DevTools over the browser's debugging port, after the user turns remote debugging on and clicks
  Allow once per run. It covers every site, allowed or not. `--devtools auto`, the default, uses both:

- A site marked `"browser": "user"` (Google, DuckDuckGo, Google Shopping, from the measurement
  above) loads in the user's browser only. ssoxy never asks Google only to get its captcha.
- Any other site loads in ssoxy's profile first. On a captcha, a sign-in or a consent page there,
  the same page loads in the user's browser, and ssoxy notes the site in
  `<data>/webtools/browsers.json` so the next request skips the profile that failed. A later
  success in ssoxy's profile removes the note. A rate limit moves nowhere: the user's browser
  would hit the same limit.
- When the user's browser isn't reachable, the error says why and how to turn remote debugging
  on (`chrome://inspect/#remote-debugging`), and searches leave its sites out unless named.

`--devtools dedicated` and `--devtools running` keep one browser each.

**The user's session, copied on a wall.** When a site sends ssoxy's profile to a sign-in page (or
answers 401/403) and the user's ssoxy config uses the `extension` method, ssoxy reads their
cookies for that site through the extension, sets them in its profile with
`Storage.setCookies` (partitioned cookies left out), and loads the page again, once per site and
run. The other methods don't copy. `devtools` reaches the same running browser the fallback above
already uses. `cookies` reads the browser's cookie store, which only `ssoxy-cookies` links, and
that binary prints cookie names, never values, on purpose: no command hands the values to another
program. Copying them for that method would mean running ssoxy's browser through
`ssoxy-cookies`' own proxy (the `{proxy}` and `{ca}` placeholders), a follow-up. Cookie values go
only to the browser; they are never logged.

**Sites are data.** Every engine, store and cashback source is a JSON definition, kept in a
catalog of one file per site: built-ins in `crates/webtools/sites/`, compiled in, and the user's
own in the `sites` folder next to ssoxy's config file, same format, replacing a built-in by `id`.
`ssoxy-webtools add <path or https URL>` checks a shared file and saves it there, and says which
hosts it loads. A definition gives the results
URL, what to wait for, how far to scroll, what a result is (a CSS selector, schema.org items, or a
path into the page's app state such as `__NEXT_DATA__`) and how to read each field (selector,
attribute, regular expression, template, URL clean-ups). ssoxy checks every selector, regular
expression and path when it loads the file; a state path is only a path, never code run in the
page. The format is in [docs/webtools.md](../webtools.md#add-a-site). Three generic readers need
no definition at all: Markdown of any page, schema.org `Product` and `ItemList` on any page
(KaBuM, with only `"items": {"schema": "Product"}`, returned priced products on the first try),
and any site's own search through the OpenSearch description its home page links (Wikipedia,
GitHub).

**A definition is a capability.** Its `kind` says what it lets an agent do with the site:
`search`, `shop`, `cashback` or `site`, all read-only. A site's file can hold several (Google
Shopping could sit next to Google). Acting for the user, such as claiming a free game or turning
on cashback, is another kind: declarative steps (go to, wait, click, fill), an MCP tool with
`destructiveHint`, and the user's confirmation through elicitation before each run. It goes in
the same catalog files, parsed by `kind`, without reshaping the kinds above; its design is the
agent-actions work (ADR 0019, in progress).

**The user is told when a page needs them.** A captcha, sign-in or consent page that ends a
request is a tool error, and also a line on stderr and a desktop notification, once per site and
run. When such a page showed in the user's own browser, the MCP server asks its host to open
it for them with a URL elicitation
([MCP 2025-11-25, Elicitation](https://modelcontextprotocol.io/specification/2025-11-25/client/elicitation)),
if the host declared that it can, and runs the tool once more when the user accepts. A host
without it, and the shell, get `--show-challenges`, which opens the page in a foreground tab of the
user's browser. Nothing opens otherwise, and never for a page that answered.

The rest:

- **Tools.** Five MCP tools over stdio, `search`, `fetch`, `search_site`, `search_products` and
  `cashback`, and the same five as commands. Each returns `structuredContent` with an
  `outputSchema`, the same JSON as its text content, and annotations: `readOnlyHint`,
  `idempotentHint`, `openWorldHint`, not destructive, and a `title`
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
- **Small answers.** Agents pay for every token. Each tool returns the fewest characters that
  answer: rows of named fields rather than pages, no hidden elements, no URLs on links within the
  page, products `brief` (title, price, store, URL, rating, reviews) unless the agent asks for
  `detail: full`, five products per store and 10,000 characters of a page by default, paged on
  request. Never a screenshot. Measured against the same page as plain Markdown: a Bing search
  2,965 characters against 8,942, ten Amazon products 3,528 against 143,515, CompareMania 1,074
  against 38,272.
- **Pace.** At most one page load per site every 1.5 seconds, and four tabs at a time, a person's
  pace for one person's use. A product search loads its stores side by side.
- **Name.** `ssoxy-webtools`, not `ssoxy-web`: mise's github backend picks a release asset by
  substring (`matching=`), and `ssoxy-web` is a substring of `ssoxy-web-store.zip`, the extension
  package each release already ships.

## Consequences

- With no setup, Bing, Amazon, AliExpress, CompareMania, schema.org shops, OpenSearch sites and
  ordinary pages work. Google, Google Shopping and DuckDuckGo need the user's browser: the extension
  with the site allowed, or remote debugging on. Mercado Livre needs a signed-in profile: the `extension` method copies it, else the
  user's browser loads it, else `ssoxy-webtools login`.
- Bing answers the automated browser, but not always well: of seven live searches, one came back
  with results for only its first word and one empty.
- The user's browser opens and closes background tabs in their window. Through the extension
  that takes nothing more than allowing the site in it; through DevTools they click Allow once each
  time the MCP server starts.
- Site layouts change. Definitions read stable hooks (`data-*` attributes, ARIA labels, the stable
  part of a hashed class name), and a broken one fails as "found nothing", which the agent sees
  per store; fixing it is an edit to a JSON file, not a release.
- A user's definition is trusted like their config file: it chooses which URLs ssoxy loads, but
  it can't run code in a page.

## Deferred

- **JSON the page fetches.** Many shops render from an API response that a definition could read
  through `Network.getResponseBody`, sturdier than the DOM. Not now: app state and schema.org
  cover the built-ins, and capturing responses means holding every body a page fetches until it
  is read. A definition key (`"items": {"response": "/api/search"}`) can add it without changing
  the others.

## Alternatives

- **Hide the automation** (renamed user agent, `navigator.webdriver` off, a port in place of the
  pipe). The measurement shows it gets Google and DuckDuckGo to answer the dedicated browser. It is
  also evading bot detection, which these sites use to decide who they serve; ssoxy acts for one
  person in their own browser, and says so when it is a robot.
- **A stealth browser stack** (Camoufox, Botasaurus). The same evasion, packaged, plus a second
  browser to install and keep up to date.
- **TLS impersonation** (wreq and similar): an HTTP client that copies a browser's TLS and HTTP/2
  fingerprint. It disguises an automated client as a browser, which is what this ADR declines to
  do with `navigator.webdriver`; the user's real browser already has the real fingerprint.
- **Servo as the renderer.** The Servo nightly of 2026-12-03 (0.9.0-20389232f), headless and
  signed out, rendered usable results on Google, Bing, Mercado Livre, AliExpress, Amazon Brazil,
  CompareMania and Wikipedia. Part of that is because Servo has no `navigator.webdriver` at all
  and its user agent reads as Firefox, so using it would drop the automation mark this ADR keeps.
  The smallest headless embedder (servo 0.8.0, `bundled` and `js_jit`, thin LTO, stripped) is
  113.6 MB (43 MB gzipped), against ssoxy's 1.4 to 3.1 MB archives: 645 crates, 83 of them
  MPL-2.0, and about six minutes to build clean. There is no Windows ARM64 build, the monthly
  releases break the API before 1.0, Servo's
  [download page](https://servo.org/download/) warns against signing in to a bank with it (no
  place for a backend that holds the user's cookies), and it speaks classic WebDriver, not CDP
  ([LTS](https://book.servo.org/embedding/lts-release.html),
  [0.1.0](https://servo.org/blog/2026/04/13/servo-0.1.0-release/)). Worth another look when
  `navigator.webdriver` exists or embedders can turn it on, at 1.0 with the sandbox on by default,
  with a stable or LTS API, a Windows ARM64 build and a much smaller binary.
- **crw or silkworm.** [crw](https://github.com/fastcrw/crw) is a Rust Firecrawl alternative with
  its own MCP server, under AGPL-3.0, which an MIT binary can't link. Its extraction uses the same
  crates ssoxy does (htmd, scraper-style selectors), its fetches use wreq's impersonation (above),
  and its hosted tier sells proxies. [silkworm](https://github.com/BitingSnakes/silkworm) (Python,
  MIT) builds on wreq too. Neither has a piece that beats ssoxy's for this job; both can run next
  to ssoxy as external tools. One gap they show: PDFs and office files, which crw converts with
  [anydoc](https://crates.io/crates/anydoc) (MIT) and ssoxy-webtools refuses today.
- **Plain HTTP or in-page fetch.** Faster (0.1 to 1.5 s a page against 2 to 15 s for a render), but
  never reads Google or DuckDuckGo, and misses AliExpress's lazy cards.
- **Search APIs** (Google Programmable Search, Bing Web Search, Brave): keys, quotas and sign-up,
  where ssoxy's point is none of those.
- **One Rust extractor per site.** The first version had them. Adding a site meant a release, and
  each extractor repeated the same select-and-clean steps that a definition now names.
- **The user's browser for every site.** Every site works as in their own browser, but each start
  needs a click and remote debugging on: not zero-config, and their window fills with tabs.
