---
title: Which browser loads the pages
description: Your running browser through the extension, or ssoxy's own headless browser, and which hosts get your session.
sidebar:
  order: 2
---

The `method` in [ssoxy's config file](/reference/configuration/) picks one of two, and ssoxy never
switches to the other ([ADR 0025](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0025-consolidate-the-methods.md#webtools-backends)):

- `extension` (the default): **your running browser**, through the
  [ssoxy browser extension](/getting-started/extension/), in background tabs that close once read. Sites work
  here as they do for you. When the extension doesn't answer, the error says why (the browser is
  closed, say), and nothing else loads the page. When it runs in more than one browser,
  `--browser` or the config file's `browser` picks one.
- `cookies` or `capture`: **ssoxy's own browser**,
  started without a window on the first request, on a new temporary profile that ssoxy deletes
  when it exits (Ctrl-C included; a run that was killed has its profile deleted by the next one),
  and closed after five idle minutes. Nothing shows on screen. Pages, their frames and their
  dedicated workers see no `navigator.webdriver`, no `HeadlessChrome` in its user agent, and a
  desktop's screen; shared and service workers still see `HeadlessChrome`
  ([ADR 0026](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0026-own-browser-looks-regular.md)). Until a live check shows it passes
  their bot checks, the sites marked `"browser": "user"` (Google, DuckDuckGo, Google Shopping,
  Magazine Luiza, Casas Bahia, Shopee, Booking.com) never load in it: searches leave them out and list each under
  `skipped`, and an agent that names one gets a `browser_unreachable` error that says how to
  switch to `extension`.

Only the sites in the catalog load with your session: each site's own host, or the hosts its
`session` key lists, and on those only the paths its `session_paths` key lists when it has one
(Google's, Bing's and Google Shopping's `/search`). Any other page loads without your session,
so a page an agent picks can't read what you see signed in: with `extension`, as a plain HTTP
request that never touches your browser; with ssoxy's own browser, in a private context with no
cookies, like a private window. The answer says which. Google Hotels is in the catalog, but
www.google.com shares your session only with `/search`, so `search_stays` loads it without
your session either way; Google answers a plain request with its results, and in ssoxy's own
browser a captcha, which comes at times, is reported as it is.

`session_paths` hold per host, across every site file: on a host where any site lists them, only
the union of the paths they list gets your session, and a site there without a list adds none. So a site
of your own on Google's host, such as Maps at `https://www.google.com/maps/search/{query}`, loads
without your session until its file says `"session_paths": ["/maps"]`.

A site's own redirect links, such as Google's `/goto` results and Bing's `/ck/a`, could forward
to any site, so they never load with your session: ssoxy goes straight to the target when the
link carries it, and otherwise loads the link without your session and lets the redirect follow
there. Any other redirect, script navigation or meta refresh that leaves the site's hosts is
stopped before the request goes out: a rule on the extension's reading tab blocks it, and the
target loads without your session. A hop to one of the site's hosts that you haven't allowed in
the extension does get the request (it is the site's), and the extension closes the tab as soon
as it starts; ssoxy then loads the page without your session. Requests other than the tab's
top-level loads (the page's images, scripts and frames) go out as on any visit.

To let more hosts use your session, list them in ssoxy's config file:

```jsonc
{
  "webtools": {
    // Hosts besides the catalog's that may load with your session: exact or *.example.org,
    // as a URL writes them, never a wildcard on a public suffix such as *.com.br.
    "allow": ["intranet.example.org", "*.example.com"],
    // The language ssoxy's own browser asks sites for. Default: the system's.
    "lang": "pt-BR"
  }
}
```

`"*"` lets every host load with your session: any page an agent opens could then read what you
see signed in. An agent can't change the list. When a host outside it sends ssoxy to a sign-in or
consent page and your MCP host can ask you questions (form elicitation), ssoxy asks you whether
that host may load with your session: **Allow once** (this tool call), **Always allow** (ssoxy
adds it to `allow` in your config file, keeping its comments and layout, and uses it at once) or
**No** (not asked again until `ssoxy web` restarts). Only your answer in the host counts, never
anything the agent passes. Other hosts tell the agent to ask you, and so does HTTP 401; a bare 403
from an API host doesn't.

## Signed-in sites

Some sites show their content only to a signed-in visitor: Mercado Livre sends every browser
without its session to a sign-in page. With `extension` your browser already has your session.
ssoxy's own browser starts with none: when a site in the catalog (or in `webtools.allow`) shows
it a sign-in page, ssoxy reads your cookies for that site's host from your browser, by your
config's method, copies them into its browser and loads the page once more. With `cookies`, an
HTTP 401 or 403 from such a site counts too. It reads them again each time it meets the wall, so
it never keeps a stale copy.

With `capture`, each read is a capture: ssoxy asks for your screen (in a dialog, or through your
MCP host), then opens a window of your browser with DevTools for a few seconds, as
the capture method does. So only a sign-in page starts one, never a bare 401 or 403, which a store
also sends to turn bots away. Your MCP host shows the call waiting meanwhile.

When the wall is still there, ssoxy opens no window: the answer tells you to sign in to the site
in your own browser, and the next call copies your session from there. When your cookies can't be
read (a locked keyring, a capture you declined), the answer says why instead. A host you let in
for one call has its cookies deleted from ssoxy's browser when the call ends; if they can't be,
ssoxy's browser quits and its whole profile goes, or else the call fails.

