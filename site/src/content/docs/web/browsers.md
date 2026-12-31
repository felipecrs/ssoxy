---
title: Which browser loads the pages
description: Your running browser through the extension, or ssoxy's own headless browser (and which one), and which hosts get your session.
sidebar:
  order: 2
---

Two settings decide it, and they are about different things:

- **Where your session is.** `method` and `browser` in
  [ssoxy's config file](/reference/configuration/) (`--method` and `--browser`). `extension` asks the
  ssoxy extension in your running browser, `cookies` reads a browser's cookie store and `capture`
  copies the session from a browser's DevTools ([the methods](/concepts/methods/)).
- **Which browser loads the pages.** One of two, and ssoxy never switches to the other
  ([ADR 0025](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0025-consolidate-the-methods.md#webtools-backends)):
  your running browser, which `extension` picks, or ssoxy's own, which `cookies` and `capture` pick
  and `extension` picks when `render` is set. `render` names it
  ([below](#read-the-session-in-one-browser-and-load-the-pages-in-another)).

| `method` | The session is in | The pages load in |
|---|---|---|
| `extension` (the default) | The browser that runs the extension: `browser` picks it when it runs in several | The same browser, in background tabs; with `render`, ssoxy's own browser, which the extension's session is copied into |
| `cookies` | The cookie store of `browser` | ssoxy's own browser: `render`, else `browser`, else the first installed |
| `capture` | `browser`, copied from its DevTools | The same |

- `extension` (the default): **your running browser**, through the
  [ssoxy browser extension](/getting-started/extension/), in background tabs that close once read. Sites work
  here as they do for you. Every page of a site you allowed in the extension loads there, with
  your session, the sites outside the catalog too
  ([ADR 0030](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0030-extension-loads-every-page.md)).
  A site you **haven't** allowed loads [with no session at all](#sites-you-havent-allowed-in-the-extension),
  without asking you, when nothing about the answer is in doubt
  ([ADR 0066](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0066-anonymous-first-under-the-extension.md),
  [ADR 0094](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0094-pages-that-need-no-session-never-ask.md)).
  Anything else about such a site fails with `site_not_allowed`, which names the host, the
  click ("Allow") and why it couldn't be read without your session. When ssoxy can't reach the
  extension, it fails with `extension_not_connected`, with what ssoxy can see: the browsers it is
  connected in and their extension versions. While your browser isn't running,
  [public pages still load](#with-your-browser-closed). When the extension runs in more than one browser, `--browser`, the config
  file's `web.browser` or its `browser` picks one.
  A browser runs background tabs at the lowest priority, so on a busy computer a read could time
  out. On Windows 11 22H2 or later, ssoxy raises your browser's background tabs to normal priority
  while it reads a page, and puts them back after (not if the helper is killed mid-read)
  ([ADR 0100](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0100-raise-background-tabs-while-reading.md)).
- `cookies` or `capture`: **ssoxy's own browser**, behind [a quiet fetch](#the-quiet-fetch),
  with your session copied in for the sites you allowed, started without a window on the first
  request that needs it, on a new temporary profile that ssoxy deletes
  when it exits (Ctrl-C included; a run that was killed has its profile deleted by the next one),
  and closed after five idle minutes. Nothing shows on screen, and a page's `alert`, `confirm` or
  `prompt` is dismissed there, so it can't hold the load. Pages, their frames, the windows they open and their
  dedicated workers see no `navigator.webdriver`, no `HeadlessChrome` in its user agent, and a
  desktop's screen, and ssoxy reads a page in a JavaScript world of its own, which the page's
  scripts can't see into. Shared and service workers still see `HeadlessChrome` in
  `navigator.userAgent`, it sends no mouse or key events, and the graphics card, voices and devices a page
  reads are the machine's own
  ([ADR 0026](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0026-own-browser-looks-regular.md),
  [ADR 0056](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0056-own-browser-lab-and-leaks.md): the checks
  of open-source bot detectors, run against pages ssoxy serves to itself, never against a real site). Google, DuckDuckGo and
  Booking.com load in it
  ([ADR 0081](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0081-own-browser-loads-google-duckduckgo-and-booking.md)).
  The sites still marked `"browser": "user"` load only in your own browser, through the extension,
  whether their host is in `allow` or not ([ADR 0085](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0085-a-site-of-the-users-browser-loads-there-whatever-allow-says.md)):
  a search under `cookies` and `capture` leaves them out and lists them under `skipped`, and an
  agent that names one, or that reads or takes a picture of one of its pages (`fetch`,
  `screenshot`, `search_website`), gets an `extension_required` error that says how to switch to
  `extension`. They are Google Shopping, which showed ssoxy's browser a captcha when it was tried;
  Magazine Luiza and Casas Bahia, which turned ssoxy's quiet fetch away, so its browser was not
  tried; Shopee and Facebook Marketplace, whose lists only your own browser reads; and Méliuz,
  whose actions need your own tab, and whose hosts are its own. A page is of the entry whose
  address it fits, not of the first entry on its host: Google Shopping shares `www.google.com` with
  Google, which has no mark, and its address is Google's with `udm=28`, so `fetch` of
  `https://www.google.com/search?q=x&udm=28` is refused and `https://www.google.com/search?q=x` is
  not. A page that fits no entry's `url` is the first entry's on its host.

`ssoxy web` takes its own method, browser and render: `web.method`, `web.browser` and `web.render`
in the config file, else the top-level `method` and `browser`, with `--method`, `--browser` and
`--render` over both. That keeps `ssoxy run` and `ssoxy mcp <url>` on another method and browser without
a line on each site, as in
`{"method": "cookies", "browser": "chrome", "web": {"method": "extension", "browser": "brave"}}`.

## What a site can tell in your browser

With the `extension` method, ssoxy works in background tabs of your running browser. It doesn't use
the DevTools debugger
([ADR 0022](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0022-extension-actions.md)),
but a site's scripts can still notice it. This is what a test page saw in headless Chrome 159 (a
browser with a window wasn't measured):

| What the page can check | A page ssoxy reads or clicks on | A tab you're looking at |
|---|---|---|
| `navigator.webdriver`, the mark of an automated browser | `false` | `false` |
| The tab is visible and has focus | No | Yes |
| A 100 ms timer fires after | about 1 second | about 100 ms |
| Animation frames run | No | Yes |

When ssoxy clicks, running an [action](/web/actions/):

- In a tab you're looking at, ssoxy outlines what it clicks for 1.5 seconds, so you can follow it.
  That is an animation: no element or attribute is added, but the page's scripts can list it
  (`document.getAnimations()`), with no name. A background tab gets none
  ([ADR 0101](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0101-outline-what-is-clicked.md)).
- The events come from a script: their `isTrusted` is `false`, and the page gets no user
  activation, so what Chrome allows only after a real click (the clipboard, full screen, a payment
  sheet) doesn't work. A popup the action expects still opens, because ssoxy opens it itself.
- No pointer moves before the click, and the button goes down and up within a few milliseconds.
- While the click runs, `window.open` isn't the browser's own and the page has a global variable
  with a random name, so a page that looks for it can tell that something drives the click. The
  name doesn't say what.
- Before a click inside a frame, ssoxy posts that frame a message of random text.

ssoxy never types into a page. Reading one changes nothing in it, but a [site's entry](/web/sites/)
can have ssoxy scroll, which moved the test page without giving it a `scroll` event, or ask for the
page's data once more, and `search_website` can fetch the search description the page links. When
`fetch`, or `search_website` on a site with no definition, gets a JSON, XML or text response that a
viewer redrew (an extension of yours, or Chrome's XML tree), the extension asks for it once more:
that address is requested twice. The site's server sees those requests. ssoxy doesn't move a pointer like a person
would, or work around a check
([ADR 0026](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0026-own-browser-looks-regular.md)).

## Read the session in one browser and load the pages in another

`render` is for a machine where the browser your session is in can't be the one ssoxy starts: one
ssoxy can't drive (Firefox), or one your organization's policy stops. Say Chrome has
`RemoteDebuggingAllowed` set to `false` and Brave isn't managed: read the cookies from Chrome, and
let Brave load the pages.

```jsonc
{
  "web": {
    "method": "cookies",
    "browser": "chrome", // where the session is
    "render": "brave"    // which browser loads the pages
  }
}
```

The same as `ssoxy mcp --method cookies --browser chrome --render brave`.
[The policy check](/guides/company-machines/#devtools) runs on the browser that loads the pages, so
Chrome's policy no longer stops the call, and the answer's `via.browser` says `brave`.

- That example is for macOS and Linux. On Windows, `cookies` can't read Chrome or Edge 127 and later
  ([why](/reference/browsers/)): read the session through the extension instead,
  `{"web": {"method": "extension", "browser": "chrome", "render": "brave"}}`, or from a browser
  `cookies` can read, such as Firefox (`"browser": "firefox"`).
- `render` takes the Chromium-based names `--browser` takes: `chrome`, `edge`, `brave`,
  `brave-origin`, `chromium` and `vivaldi`. Not set, it is the browser the session is in when that is
  Chromium-based, else the first of them that is installed. `browser` not set is the first
  installed too, whatever `render` says.
- Under `extension`, `render` makes ssoxy start a browser of its own instead of your browser
  loading the pages, and read the session through the extension, which hands over the cookies of a
  site you allowed in its popup. The pages load in that browser, and a site you haven't allowed
  there loads with no session: if it shows a sign-in page, the answer tells you to allow it. Sites
  marked `"browser": "user"` still load only in your own browser, so with `render` they fail with
  `extension_required`, as they do under `cookies`.
- `screenshot` is the one tool that starts ssoxy's own browser without `render`: a picture needs
  one ([Take a screenshot](/web/screenshot/)).
- ssoxy copies your session into the browser that loads the pages, only for the hosts in `allow`,
  as it does when that browser is also the one you read it from. Under `extension` the site must
  be allowed in the extension too.
- `capture` still drives `browser`'s DevTools to copy the session, so a policy that stops DevTools
  there stops it.
- `SSOXY_BROWSER_PATH`, when it is set, is the executable of the browser ssoxy starts, whichever
  one `render` or `browser` names, and the one that opens a sign-in page for the browser the session
  is read from.
- A catalog entry's `"render": true` is another thing: it says a site's pages need their scripts
  run ([the catalog format](/web/sites/)).

([ADR 0068](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0068-the-browser-that-loads-the-pages-is-not-the-one-the-session-is-in.md).)

## Extensions in ssoxy's own browser

`web.extensions` lists folders of unpacked browser extensions that ssoxy loads into its own browser
whenever it starts it, before the first page: an ad blocker, or a handler for cookie banners, so
that fewer of them reach what the agent reads. It is a list in the config file and has no flag.

```jsonc
{
  "web": {
    "extensions": [
      "~/ssoxy/extensions/ublock-origin-lite",
      "~/ssoxy/extensions/consent-o-matic"
    ]
  }
}
```

An extension can read everything ssoxy's own browser holds: each page it loads, and the session
ssoxy copies into it for the hosts in `allow`. List only extensions you trust, and update them
yourself. ssoxy loads nothing you didn't list, and downloads nothing: you put the folder there. It
only checks that a `manifest.json` is in the folder, and never reads it or the permissions the
extension asks for.
([ADR 0078](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0078-extensions-in-ssoxys-own-browser.md).)

- Each entry is the full path of a folder with a `manifest.json` in it, or a path under `~/`, so
  that one file serves every machine. A relative path is not loaded: it would name another folder
  wherever ssoxy runs from.
- They load in ssoxy's own browser and nowhere else. Under `extension` with no `render`, your own
  browser loads the pages with the extensions it already has, and ssoxy touches none of them. The
  one exception is `screenshot`: it starts a browser of ssoxy's own there
  ([Take a screenshot](/web/screenshot/)), and the listed extensions run in it, with the session
  ssoxy copies in for the sites you allowed. In ssoxy's own browser, a page that loads in a private
  context (a host outside `allow`) has them too, and so does one that loads with your session.
- "Before the first page" means the browser has accepted the extension, not that it has finished
  starting up: one with large rule sets may not have acted on the first page yet.
- A page the [quiet fetch](#the-quiet-fetch) serves never reaches the browser, so no extension
  acts on it. `"web": {"quiet": false}` sends every page through the browser.
- A folder that is missing, has no `manifest.json` or that the browser refuses doesn't fail the
  page. It loads without that extension, and the answer's `warnings` name the entry as you wrote
  it, once for each time ssoxy starts the browser. They never say what is inside it. A browser that
  stops answering ends the loading, and the warning says how many folders were not tried.
- Chrome 139 and later does not load Manifest V2 extensions
  ([Chrome's timeline](https://developer.chrome.com/docs/extensions/develop/migrate/mv2-deprecation-timeline)),
  and ssoxy has not checked each of the other browsers, so the full uBlock Origin (Manifest V2)
  can't be counted on here. Brave has Shields built in, which block ads and trackers with no
  extension at all (`"render": "brave"`); how well they hold up in ssoxy's own browser is not
  measured.
- ssoxy's own extension is loaded with the same DevTools command in Chrome, Edge, Brave and
  Chromium by the weekly browser job, and in Brave Origin (headless, on a throwaway profile) by hand. `web.extensions` itself has been run in Chrome only, and not
  in Vivaldi. A browser that doesn't take an extension this way gets a warning.
- ssoxy's own browser has no window, so an extension runs with its defaults: there is no popup or
  settings page to open.

### uBlock Origin Lite

uBlock Origin Lite is the Manifest V3 ad blocker of uBlock Origin's author. It blocks ads,
trackers and malware domains from the lists it ships with.

1. Download the `chromium.zip` of the latest
   [release](https://github.com/uBlockOrigin/uBOL-home/releases)
   (`uBOLite_<version>.chromium.zip`).
2. Unzip it into a folder you keep, such as `~/ssoxy/extensions/ublock-origin-lite`, so that
   `manifest.json` is directly in it.
3. List the folder in `web.extensions`. To update it, delete the folder while no `ssoxy web` runs
   (its browser may hold the files open, and Windows then refuses to delete them), and unzip the
   next release in its place. Unzipping over the old one keeps the files the new release dropped.

### Cookie banners

Consent-O-Matic answers cookie banners by its own settings. Its releases have an unpacked,
Manifest V3 build for Chromium browsers
([releases](https://github.com/cavi-au/Consent-O-Matic/releases): the asset ending in
`chromium.zip`): unzip it into a folder with `manifest.json` in it, and list the folder as above.
ssoxy doesn't answer a consent page itself: without an extension that does, one stays
`needs_user`.

ssoxy's tests load a small extension of their own through `web.extensions`. Neither of these two
has been run: they are named because they ship as unpacked Manifest V3 folders.

## The quiet fetch

Under `cookies` and `capture`, a page whose content is in the first response needs no browser to
render it. ssoxy fetches it with a plain HTTP request that has the TLS and HTTP/2 fingerprint and
the headers of a Chrome (the version nearest your installed browser's, at most Chrome 149), and
reads the response as it reads a browser's DOM. ssoxy's own browser starts only for a page that
says in its markup that its scripts draw it (a `<noscript>` that asks for JavaScript, or an empty
app root with scripts to fill it, and next to no text of its own), and for a site whose file says
`"render": true` ([the catalog format](/web/sites/)). On a page with under 2,000 characters of
text, a footer doesn't count against a `<noscript>` in `main` that asks for JavaScript, or an empty
custom element there with a module script. A short page, a page of no results and a
blank page load once, in the quiet fetch. Each answer's `via.tiers` says which loaded
its pages: `quiet`, `browser`, or both.
([ADR 0058](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0058-quiet-fetch.md).)

- It is never a way around a check. A captcha, a bot check, a sign-in, a consent page, a rate
  limit or any HTTP error is judged as a browser's page is, and stays `needs_user` or the error it
  is: ssoxy doesn't load it again another way. Neither is a bot-management product's header or
  cookie on a response that is an error or shows no text: that is a check too, and a blank page
  with no sign of scripts may be one, so it is the answer, with a warning.
- It goes at the pace of the browser (one page load per host every 1.5 seconds, four at a time),
  sends the cookies your session holds for the hosts that may see it (and none elsewhere), reads
  at most 8 MiB of a page (as it unpacks), and uses no proxy. When a proxy is set on your machine,
  the quiet fetch doesn't start: under `cookies` and `capture`, and under `extension` with
  `render`, a line says so and ssoxy's own browser loads the pages, and under `extension` with no
  `render` nothing is said and every site you haven't allowed waits for your click.
- Under `extension` with no `render` it is for
  [keeping files out of your downloads](#files-never-open-in-your-browser) and for sites you haven't
  allowed there, below. When the extension can't be reached the call fails, as above, instead of
  loading the page another way.
- It trusts the certificates your system trusts, besides the Mozilla roots it carries, so a network
  that inspects TLS works when the company's root is installed where the system keeps them
  ([company machines](/guides/company-machines/#proxies-and-tls-inspection)); `SSL_CERT_FILE` and
  `SSL_CERT_DIR` replace the system's store. It never skips the check.
- `"web": {"quiet": false}` in the config file turns it off. Do that where only a browser gets
  through to a site: a firewall that lets only the browser out, or a TLS inspection whose root
  isn't in the system's store, makes the quiet fetch fail with a message that says so. Under
  `extension` with no `render` it then waits for your click on every site you haven't allowed.

### Files never open in your browser

A tab that reaches a PDF or another download saves it, and a download manager pops up over what
you are doing. So before a tab of your browser opens an address that you or your agent gave
(`fetch`, `probe`, `site draft`, the home page `search_site` reads), ssoxy asks where it leads with
[the quiet fetch](#the-quiet-fetch): no cookie, the response's headers only, public addresses only,
and only the redirects the tab may follow.

- A PDF opens no tab: ssoxy downloads it itself and gives its text ([PDFs](#pdfs)).
- An attachment, a sound, a video or any other type a tab shows no page of opens no tab. The call
  fails as `unsupported`: [`download`](/web/download/) saves it.
- An address that ends in `.pdf` opens a tab only when there is an HTML page at it, as for a
  Wikipedia `File:` page. A redirect to a sign-in, an error page or no answer opens none.

The addresses a site's file builds or reads off its results, such as a search's or a hotel's page,
are not asked about. Where one redirects on to a site the tab may not follow it to, that address is
asked about. The question is a request of its own, so a link that works only once is used up by it.

A file can still reach your downloads when:

- only your signed-in visit gets it, at an address that doesn't end in `.pdf`;
- a page starts it itself, with a script, a `<meta>` or `Refresh` redirect, or an embedded frame;
- its server sends no `Content-Type`, or one a browser has to guess from, such as `*/*`;
- ssoxy can't ask: `web.quiet` is `false`, a proxy is set, the site is `"browser": "user"`, the
  address is on your machine or network, or no answer came within 5 seconds. An address that ends
  in `.pdf` opens no tab then.

([ADR 0096](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0096-no-tab-for-a-file.md).)

### PDFs

`fetch` gives a PDF's text. ssoxy downloads the file with [the quiet fetch](#the-quiet-fetch), never
in a tab, and reads it in a process of its own, so that a broken or hostile file can't take ssoxy
down. The answer starts with the number of pages, and each page with text is under `## Page N`;
`max_length` and `start_index` page through it as through any page.

- **Behind a sign-in:** under `extension`, ssoxy downloads a PDF with no session, so one that only
  your signed-in visit gets is not read. Under `cookies` and `capture`, a site in `allow` gives its
  PDFs with your session, as it does its pages. [`download`](/web/download/) saves a PDF with your
  session under every method but `capture`.
- **Limits:** 64 MiB of file, downloaded within the quiet fetch's 25 seconds, then 8 MiB of text,
  20 seconds of reading and, on Windows and Linux, 1 GiB of memory. When a limit stops the reading,
  the first line says at which page.
- **Not read:** a file that needs a password, one whose pages are only pictures (a scan, as there
  is no OCR), one served as another type, such as `application/octet-stream`, and any PDF with
  `"web": {"quiet": false}` or behind a proxy.

([ADR 0098](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0098-pdf-text.md).)

### Sites you haven't allowed in the extension

Your extension's per-site permission exists because a tab in your browser carries your session: a
page an agent picked could otherwise read what you see signed in. A request with **no session** has
nothing to protect, so ssoxy reads a page of a site you haven't allowed that way first, and asks you
nothing:

- It tries [the quiet fetch](#the-quiet-fetch). When the page needs its scripts (a `<noscript>` that
  asks for JavaScript, an empty app root or custom element, as above, or a site whose file says
  `"render": true` or `scroll`),
  ssoxy's own headless browser loads it in a private context with no cookies. The catalog's sites
  are read this way too until you allow them.
- It sends no cookie, to any host, and reaches only public addresses: the loopback, private ranges,
  link-local (where cloud metadata services listen) and carrier-grade NAT are refused, whether
  written as an address, resolved from a name or reached by a redirect. That browser connects
  through a proxy inside ssoxy that resolves names itself, so a name that changes its answer gets
  nowhere ([ADR 0094](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0094-pages-that-need-no-session-never-ask.md)).
  The proxy only tunnels HTTPS, so a plain `http` page that needs scripts isn't read this way. The
  guard is by range, so a service on this machine's own global IPv6 address is not covered.
- It is the answer only when nothing questions it: the site served it (a 2xx status), it shows text
  of its own and asks for no password, and no mark takes it for a captcha, a bot check, a sign-in, a
  consent page or a block. A check is never loaded another way. The same page may look different with
  your session, so the answer carries a warning, with the way to your version, and ssoxy doesn't keep
  the page for ten minutes as it does others.
- A 404 or 410 is an answer too: the call (`fetch`, a search, a stay's page) fails as
  `http_status`, saying it was read without your session, and nothing is asked of you to learn that a
  page isn't there. Some sites, such as GitHub
  for a private repository, answer a 404 to anyone signed out, so the answer says to ask you to
  allow the site if the page should exist.
- Otherwise the call asks you to allow the site in the extension, and says why the page couldn't be
  read without your session. [`ssoxy log`](/reference/log/) lists those as `unread`, and the
  popup's "Requested by ssoxy" lists only them.
- Never read this way: sites that turn automated clients away (`"browser": "user"`), sites whose
  file says `"sign_in": true`, an action's pages, a picture and a probe.
- `via` says how, under `"method": "extension"`: `"tiers": ["quiet"]` is the quiet fetch with no
  session, and `"started_by": "ssoxy"` with `["browser"]` is ssoxy's own headless browser with none.

`"web": {"quiet": false}` in the config file turns all of this off, as does a proxy set on your
machine: then every site you haven't allowed waits for your click, and
[a file may reach your downloads](#files-never-open-in-your-browser).

### With your browser closed

While your browser isn't running (or the extension in it is off), a `fetch` or a search reads the
page as above, with no session, for every site, the ones you allowed too
([ADR 0106](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0106-public-pages-load-without-the-browser.md)).
It does the same when the extension gives a read no answer. The answer says so in its `warnings`
and in `via` (`"started_by": "ssoxy"`), and isn't kept.

[`download`](/web/download/) does the same for a file on a public address: saved with no session,
with a warning. It asks the server itself, so `web.quiet` and a proxy change nothing for it. The [`fetch` hook](/guides/agent-plugin/#what-the-hook-does) still sends an agent to
ssoxy for a catalog page that loads this way, and `status` says that such pages still load.

A page that needs you fails as before, with why it couldn't be read without your session: a sign-in,
a check, a `404` or `410` (a private page answers a stranger so), or a site file with
`"sign_in": true` or `"browser": "user"`. Actions and probes fail as before too. The code is
`extension_not_connected`, or for a read that got no answer `timed_out` (the extension hangs) or
`other` (the browser closed during it).

Two cases are never read this way. A tab that stalls: the browser is there, so call again. Something
that has to be fixed first, such as `ssoxy setup` never run, several browsers connected with none
chosen, or a browser policy that blocks the extension in every browser ssoxy is set up in: the error
says what to change. Where a closed browser may be the cause all the same (one of two registrations
is broken, say), the page is read and the warning says what ssoxy found.

With ssoxy's own browser, only the hosts in your `allow` list load with your session, and a catalog
entry doesn't change that: its `session` key lists the hosts it uses (by default its `url`'s), and
`session_paths` the paths of those hosts that may carry a session (Google's, Bing's and Google
Shopping's `/search`), but ssoxy copies your cookies for a host only when you allowed it
([ADR 0040](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0040-one-allow-list.md)). Any
other page loads in a private context with no cookies, like a private window, so a page an agent
picks can't read what you see signed in; the catalog's sites still search, without your session,
until you allow them (`ssoxy allow add www.mercadolivre.com.br`, or **Always allow** when a page
asks for it). Google Hotels and Google Flights are in the catalog, but www.google.com shares your
session only with `/search`, so `search_stays` and `search_flights` load them in a private context; a captcha, which comes at times, is
reported as it is. An [action](/web/actions/)'s `origins` are the same kind of claim:
its list reads your session only for a host in `allow`, while the run you confirm copies it for the
sites its plan names, for that run only.

That browser also loads an address of your machine or your network, such as `localhost` or your
router's page, only for a host in `allow`. It checks each page, redirect and frame before asking
for it. It saves no download.

With `extension`, the extension's own permission is the gate for your session. Your browser is yours,
so a page loads there with the session it holds, and only on a site you allowed in the extension: for a site outside the
catalog, the tab may roam that site's own domain and its subdomains and nothing else, and a redirect
to another site loads as a page of its own, which needs its own permission. A link shortener or a
tracker in front of a page works that way, through up to five other sites; past that, or when the
chain has gone on for five minutes (each page may wait that long for a check or for you), the call
fails. `allow` changes nothing there but where a tab may go.

Your browser doesn't say where the tab went when that is a site you haven't allowed, so ssoxy asks
[the quiet fetch](#sites-you-havent-allowed-in-the-extension) where the address goes: it follows only
the redirects, with no session, and reads no page. The target then loads as a page of its own, like a
redirect your browser does show (so you are asked for that site, and a public page may load with no
session). A page that may have your session, such as one of a host in `allow` or a catalog site's
results, goes on only to a target among the sites its tab may roam, such as `www` for the bare
domain. For any other, the call fails as `site_not_allowed` and names the target. It names none
when the redirect is one a script or a `<meta>` makes, when the address answers a visitor with no
session with an error, when `web.quiet` is `false`, or when a proxy is set. If it finds a download or an empty answer instead, the call fails as `unsupported`. ssoxy
asks none of this for an action's page or a site with `"browser": "user"`, and never follows a
redirect into such a site.

When the address answers a visitor with no session with a web page of its own, your browser reads
it once more, since on a busy machine the extension can take a loading tab for a redirect. A
redirect is then loaded twice when only your signed-in visit gets it, when only the first visit does
(a one-time link), or when the page makes it with a script or a `<meta>`.

`session_paths` hold per host, across every site file: on a host where any site lists them, only
the union of the paths they list gets your session, and a site there without a list adds none. So a site
of your own on Google's host, such as Maps at `https://www.google.com/maps/search/{query}`, loads
without your session until its file says `"session_paths": ["/maps"]`.

A site's own redirect links, such as Google's `/goto` results and Bing's `/ck/a`, could forward
to any site, so they never load with your session in ssoxy's own browser: ssoxy goes straight to the
target when the link carries it, and otherwise loads the link in a private context and lets the
redirect follow there. Any other redirect, script navigation or meta refresh that leaves the site's
hosts is stopped before the request goes out: under the extension a rule on the reading tab blocks it,
and the target loads as a page of its own, if you allowed it in the extension (else
`site_not_allowed`, naming that site). A hop to one of the site's hosts that you haven't allowed in
the extension does get the request (it is the site's), and the extension closes the tab unread
after about a second, unless the page has moved on by then to an address it can see. Requests other
than the tab's top-level loads (the page's images, scripts and frames) go out as on any visit.

To let more hosts use your session, list them in `allow` in ssoxy's config file, the one list
`run`, `mcp`, `request` and `cookies` read too ([Allowed sites](/reference/configuration/#allowed-sites)), or add
one with `ssoxy allow add intranet.example.org`:

```jsonc
{
  // Hosts that may load with your session: exact or *.example.org,
  // as a URL writes them, never a wildcard on a public suffix such as *.com.br.
  "allow": ["intranet.example.org", "*.example.com"],
  // The language ssoxy's own browser asks sites for. Default: the system's.
  "lang": "pt-BR"
}
```

`"*"` lets every host load with your session: any page an agent opens could then read what you
see signed in. An agent can't change the list. Here the list is for ssoxy's own browser; under
`extension` your permission in the extension decides, and `allow` is not read, unless `render` is set:
then both must allow a host. An agent with a shell can
run `ssoxy allow add`, as it can edit any of your files; the MCP tools can't. When a host outside it sends ssoxy's own browser to a
sign-in or consent page and your MCP host can ask you questions (form elicitation), ssoxy asks you whether
that host may load with your session: **Allow once** (this tool call), **Always allow** (ssoxy
adds it to `allow` in your config file, keeping its comments and layout, and uses it at once; that also lets `ssoxy run`,
`mcp`, `request` and `cookies` read that host's cookies) or
**No** (not asked again until `ssoxy web` restarts). Only your answer in the host counts, never
anything the agent passes. Other hosts tell the agent to ask you, and so does HTTP 401; a bare 403
from an API host doesn't.

Where that question doesn't come (the host can't
[ask you during the call](/web/errors/#when-a-check-shows-up), the page is a bot check or a 401, or
you run `ssoxy web` yourself), ssoxy's [card](/reference/dialogs-and-notifications/#notifications) has an
**Allow** button that adds the host to `allow`, and the waiting call loads the page again. It shows
when somebody can be asked and notifications are on. ssoxy copies your cookies when a page asks you
to sign in or answers 401 or 403, so a bot check or consent page may show again after **Allow**.
Under `extension` with `render`, a bot check brings no card and no hint to allow the host, which
would copy nothing there: ssoxy says to drop `render`.

## Signed-in sites

Some sites show their content only to a signed-in visitor: Mercado Livre sends every browser
without its session to a sign-in page. With `extension` your browser already has your session.
ssoxy's own browser starts with none: when a site in `allow` shows
it a sign-in page, ssoxy reads your cookies for that site's host from your browser, by your
config's method, copies them into its browser and loads the page once more. With `cookies` and
`extension`, an HTTP 401 or 403 from such a site counts too. It reads them again each time it meets the wall, so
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

