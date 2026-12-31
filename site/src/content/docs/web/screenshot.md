---
title: Take a screenshot
description: "ssoxy web screenshot saves a picture of a page or of one element of it, or an <svg> chart or icon as SVG, taken in a browser ssoxy starts without a window, with your session only where a page asks you to sign in or answers 401 or 403."
sidebar:
  order: 10
---

Text is what an agent should read first: `fetch` costs a few hundred tokens a page where a picture
costs about 1,400 (a 1280×800 image, [ADR 0019](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0019-agent-actions.md)
measured it). A picture is for what text can't say: how a page looks to a person, a chart a page
draws, or a panel you want to put in a document.

```sh
ssoxy web screenshot "https://grafana.example/d/ops" --selector ".panel-container" --output ops.png
```

The MCP tool `screenshot` does the same and sends the picture as image content, so the agent sees it
as an image, with the page's address, title and size in the answer's JSON. A chart or an icon that is
an `<svg>` can also come back [as SVG](#a-chart-or-an-icon-as-svg).

| Option | What it does |
|---|---|
| `--selector` (`selector`) | Takes the first element a CSS selector matches (a chart, a panel, a form), at its own size. ssoxy waits for it to show, as it waits for a site's results. Without it, the picture is of the page. |
| `--full-page` (`full_page`) | The whole page from its top, up to 6,000 pixels, in place of the part a window shows. With `--selector`, the element, in a window grown by what it hides. See [Full pages](#full-pages). |
| `--width`, `--height` | The window the page lays out in, in pixels, 200 to 3,840: 1280×800 by default, 375 wide for a phone. |
| `--theme` (`theme`) | `light` or `dark`: the colour scheme the page is asked for, before it loads, so the page's own `prefers-color-scheme` style, and a script that reads it, answer as for someone whose system is set that way. A page with no style for it looks as it always does: `dark` asks the page for its dark style, it doesn't darken a page that has none. Without it, the browser's own scheme, which usually follows your system's setting. |
| `--output` | The file to save, which ends in `.png`, `.jpg` or `.svg`: the ending says the format. The MCP tool takes `format` (`png`, `jpeg`, about half the size, or `svg`) instead and saves nothing. |

```sh
ssoxy web screenshot "https://grafana.example/d/ops" --theme dark --output ops-dark.png
```

A page or an element larger than 6,000 pixels either way is cut at its top left, and the answer
says so in `warnings`. A selector that matches nothing, or only an element with no size (a hidden one), fails as
`not_found`, and one that isn't a CSS selector as `invalid_input`.

## Full pages

A page that is taller than the window is scrolled through once before the picture, one window at a
time and 6,000 pixels at most, so that images and sections that load only when seen are in it. A
list that never ends stops there. A page whose scrolling is locked with `overflow: hidden`, as under
a dialog, is scrolled through too.

Many apps, such as dashboards and mail, are only as tall as the window, and an element inside them
scrolls instead. When one such element takes up more than half of the window, and no other takes a
quarter or more, the window grows by what that element hides. The picture then has the app around it
and more of its content: all of it, when the element's height follows the window's. When there is no
such element, as with a list and a reader side by side, the picture is of what the window shows, and
`warnings` says so if an element takes a quarter or more. Name one with `--selector` and add
`--full-page`:

```sh
ssoxy web screenshot "https://mail.example/inbox" --selector "#messages" --full-page --output list.png
```

The window grows once, and goes back to its size when the element doesn't grow with it (a fixed or
capped height), so that the picture has no blank stretch. `warnings` says when the chosen element still scrolls after that: a list that
loads more as it is seen, a box of a fixed height (`max-height: 400px`) or of a share of the
window's (`70vh`), or more than 6,000 pixels. Only that element is looked at again. An element that
scrolls inside it can be cut with no warning, and so can one that takes less than a quarter of the
window. If the element you name only wraps the one that scrolls, name the one that scrolls. Lengths a
page sets from the window's height grow with it.

## A chart or an icon as SVG

Pixels can't be restyled and blur when enlarged. When the element is an `<svg>`, ssoxy can hand back
the drawing itself: name it with `--selector` and end `--output` in `.svg`, or pass `format: svg` to
the MCP tool, which returns the markup in the answer's `svg` field.

```sh
ssoxy web screenshot "https://grafana.example/d/ops" --selector "#requests svg" --output requests.svg
```

The SVG looks as it did on the page, on its own:

- The page's styles are written on its elements, with CSS variables resolved. `currentColor` stays,
  with the colour set on the `<svg>`, so changing `color` still recolours it.
- The symbols and gradients it takes from elsewhere in the page come with it, and so do those of a
  sprite file on the page's own origin (`<use href="/icons.svg#star">`).
- The colour behind it on the page is its background.
- A saved file carries the fonts the page loads for its text, so it is larger. An MCP answer doesn't:
  its text keeps the page's widths in whatever font the viewer has, and `warnings` names the fonts.

The page's content is untrusted, so nothing that runs or loads comes with it: no script, event
handler, animation, link or outside file. The elements, attributes and style values are those of
lists of what draws, so anything else is left out, and `warnings` says so. Its text is the page's, as
what `fetch` returns is.

Only an `<svg>` has SVG. A chart drawn on a canvas is pixels, and HTML has no drawing: both fail as
`unsupported`, so take the PNG. An SVG is at most 64 KB in an MCP answer and 2 MB in a file, and has
at most 20,000 elements; past that it is `unsupported` too.

Not carried over: a picture or gradient behind the element, `::before` and `::after`, hover states
and animations, whatever the page lays over the chart with HTML, such as a legend or a tooltip
outside the `<svg>`, and where the page moved the `<svg>` with a `transform` (a turn or a flip
stays).

## Where the page loads

Always in a browser that ssoxy starts, without a window, on a throwaway profile: the browser you
use gives no picture without the `debugger` permission, which the extension never asks for
([ADR 0069](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0069-screenshot.md)). It takes a
Chromium-based browser installed (Chrome, Edge, Brave, Brave Origin, Chromium or Vivaldi).

- With `cookies` or `capture`, or `extension` with [`render`](/web/browsers/#read-the-session-in-one-browser-and-load-the-pages-in-another),
  nothing changes: the page loads in the browser `fetch` would use, the same checks apply, and your
  session is copied in where `fetch` would copy it (a host in `allow`, at a sign-in page or, except
  with `capture`, after an HTTP 401 or 403).
- With `extension` and no `render`, only this tool starts a browser of its own: the one
  `--browser` or the config names when it is Chromium-based, else the first installed. As above, your
  session is copied in only at a sign-in page or after a 401 or 403: it comes through the extension,
  for a site you allowed in its popup and have in `allow`. Every other tool still loads its pages in your browser.

So under `extension` with no `render`, a picture can differ from what `fetch` reads: `fetch` loads the
page in your browser, signed in, and a page that shows a signed-out visitor another price asks nobody
to sign in. A picture with no copy of your session says so in `warnings`, with why. Take a price, a
tax or an account detail from `fetch` then. ssoxy doesn't copy your cookies before a page loads: a
site that rotates its session token, such as
[Grafana](/recipes/mcp-servers/grafana/#session-token-rotation), can sign your browser out when a
second one uses the same session.

An address of this machine or your network, such as a development server on `localhost` or your
router's page, is pictured only when its host is in [`allow`](/reference/configuration/#allowed-sites):
`ssoxy allow add localhost`. Without that, a link an agent was handed could show it what only your
machine can reach.

A site that turns automated browsers away and loads only in your own browser (a catalog entry marked
`"browser": "user"`) has no picture, whether its host is in `allow` or not: it fails as `unsupported`
(under `cookies` and `capture`, as `extension_required`), and `fetch` reads it. A page is matched to its
entry by its address: a Google Shopping address (`/search` with `udm=28`) is Shopping's and has none,
and a Google search address is Google's, which has no mark.

A captcha, a sign-in page or a consent page is `needs_user`, as for `fetch`: ssoxy never answers one,
and takes no picture of it. A captcha met with `extension` and no `render` is in the browser ssoxy
started, which has no tab to answer it in, so there is no picture: `fetch` reads the page in your
browser, where you can answer one. As for `fetch`, a page with a long body of text (over 1,500 characters) is
not taken for one that only asks, so a long consent notice over an article is pictured as it shows. A page that answers an error (a 404, a 500) is pictured, with a warning:
what it shows is what a person would see.

## How long it takes

The page is taken once it is quiet: no request finished, no element added and no change of height for
1.2 seconds, and 12 seconds at most. A page that never stops (a dashboard that refreshes) costs the
12. With `--full-page`, a page that had to be scrolled or grown is waited for a second time. In the author's browser: `example.com` 5 seconds, a selector that matches nothing 18 (it waits for
one), a Grafana dashboard 12, and one panel of it 25.

## What it leaves out

- On Amazon.com.br, AliExpress, Mercado Livre, Google and sites whose file says
  [`private`](/web/sites/), the account menu and the delivery address are blank, so your name and
  city don't reach the agent. `--show-private` (`show_private`) shows them. This reaches open
  shadow roots, not frames. Other sites show as they are.
- It doesn't click or type. It scrolls only to bring an element of `--selector` into view, and
  through a page for `--full-page`, both of which the page sees.
- A selector finds elements of the page itself, not those inside a frame or a shadow root. Neither
  does `--full-page` find a scrolling element there.
- A chart drawn on a canvas stays pixels. An `<svg>` comes back [as SVG](#a-chart-or-an-icon-as-svg)
  when you ask.
- `--theme` reaches a page's styles and scripts. A site that picks its colours on the server from
  the `Sec-CH-Prefers-Color-Scheme` header is told your system's scheme on the page's own request,
  not the one you asked for (Chrome 159); few sites ask for it.
- The page sees a window of the size you asked for, and a desktop's screen as it always does, but
  with no scrollbar.
