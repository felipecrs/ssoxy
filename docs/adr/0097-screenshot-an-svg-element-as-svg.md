# ADR 0097: `screenshot` hands back an `<svg>` element as SVG

Status: accepted (2026-12-28), for [#335](https://github.com/felipecrs/ssoxy/issues/335). Replaces
the "SVG" alternative that [ADR 0069](0069-screenshot.md) left unbuilt.

## Context

#332 asked for SVG "where possible", to restyle a chart or put it in a document at any size. A
page's `<svg>` rarely stands alone: its colours come from style sheets, variables and
`currentColor`, its gradients and icons from elsewhere in the page, and its text from fonts the page
loads. A chart on a canvas has no SVG at all.

## Decision

`ssoxy web screenshot --selector <svg> --output chart.svg`, and `format: svg` in the MCP tool.

- **In ssoxy's own browser only, so the extension doesn't change.** `screenshot` already takes every
  picture there (ADR 0069), with the user's session copied in as for a PNG. `svg.js` runs in ssoxy's
  isolated world, which the page's scripts can't reach. No `MIN_EXTENSION` change, and an old
  extension gives the same answer as a new one.
- **The copy is built from allow lists, never cloned.** Each element is made anew from the SVG
  elements that draw and plain HTML inside a `foreignObject` (Mermaid puts its labels there): no
  script, style sheet or animation (`<set>` can set an `href`). Attributes are the SVG ones that
  draw, plus words (`class`, `id`, `aria-*`, `title`). `href` is only `#id` or a raster `data:`
  image.
- **A CSS value may use only functions that load nothing** (colours, transforms, filters, shapes,
  gradients, math), and `url()` only for a reference within the SVG. A search for `url(` is not
  enough: CSS escapes hide it (`u\72l(…)`), `var()` and `env()` keep such text as typed, and
  `image-set("x.png")` loads with no `url(` at all. The browser's computed value spells all of that
  out, so it is what gets checked wherever there is one. Where there is none (a sprite file, or an
  inline declaration kept so that `currentColor` still follows), the text may hold no escape and no
  string, or it is dropped.
- **Styles are what differs.** The copy is put in a shadow root, which the page's style sheets don't
  reach, so it draws as it will alone; every property of a fixed list whose computed value differs
  from the page's is written on it, parents first. This needs no table of default values, and writes
  almost nothing where the markup already says it: under 100 bytes of `style` in a 58 KB chart.
  The host is `color-scheme: light`, as a file alone is, or a dark page's text would match it and
  be lost.
- **What it names comes with it.** A `<use>`, gradient, clip path or marker outside the `<svg>` goes
  into its `<defs>`, found in attributes and computed styles alike, and so does a sprite file of the
  page's origin, which is fetched. Only SVG elements: a reference can name any id of the page, such
  as a `<div>` with the user's account on it.
- **Where the page put it stays behind.** The root's `x`, `y` and the translation of its `transform`
  are dropped, and a turn or a flip is kept; with the move, a centred chart would be drawn outside
  its own box.
- **The colour behind it** (the backgrounds of its ancestors over the page's canvas colour) becomes
  the root's `background-color`, unless it is white.
- **Fonts.** A saved file carries, as `data:`, the faces of the page's `@font-face` fonts that its
  text uses (by family, weight, style and `unicode-range`). An answer an agent reads doesn't: a face
  is about 45,000 characters of base64. There each text gets its width on the page (`textLength`)
  and a warning names the fonts.
- **The SVG is in the answer's JSON** (`svg`), not in a text block beside it: Claude Code shows the
  model `structuredContent` in place of the text blocks
  ([anthropics/claude-code#79944](https://github.com/anthropics/claude-code/issues/79944)).
- **Limits.** 64 KiB in an answer, as a list of an API tool takes (ADR 0076), 2 MiB in a file, 20,000
  elements. Over one is `unsupported`, as is an element that is no `<svg>`, after the checks for a
  captcha or a sign-in page, which stay `needs_user`.

## Evidence

Ten real pages, 2026-12-28, headless Chrome 159.0.8154.113 on Windows 11, a throwaway profile. Each
SVG was drawn as an `<img>` (which can load nothing) at the element's offset and compared with the
PNG of the element on its page, over the pixels the element covers whole. "Mean" is the average
difference of a colour channel out of 255, "far" the share of pixels off by more than 32.

| Page and element | Size on the page | SVG | Mean | Far | What differs |
|---|---|---|---|---|---|
| GitHub's mark and repository icon ([this repository](https://github.com/felipecrs/ssoxy)) | 32×32, 17×16 | 1.1 KB, 0.8 KB | 0 | 0 | |
| [Bootstrap sidebars](https://getbootstrap.com/docs/5.3/examples/sidebars/), icons drawn with `<use>` | 40×32, 16×16 | 1.2 KB, 0.6 KB | 0 | 0 | |
| [Lucide `activity`](https://lucide.dev/icons/activity) | 240×240 | 0.5 KB | 3.9 | 0 | the CSS grid behind the icon |
| [ApexCharts line](https://apexcharts.com/samples/vanilla-js/line/basic-line.html) | 650×350 | 11 KB | 0.03 | 0.05% | |
| [C3.js multiple lines](https://c3js.org/samples/simple_multiple.html) | 1152×281 | 13 KB | 0.01 | 0.01% | |
| [Our World in Data, life expectancy](https://ourworldindata.org/grapher/life-expectancy), file | 922×352 | 103 KB, with Lato | 0 | 0 | |
| The same, answer | | 59 KB | 0.73 | 1.1% | the viewer's font |
| [Recharts page](https://recharts.org/en-US/examples/SimpleLineChart), its logo, file | 201×60 | 20 KB, with Roboto Mono | 0.58 | 1.6% | colour fringes of the letters |
| The same, answer | | 2.7 KB | 1.4 | 2.8% | the viewer's font |
| [Mermaid flowchart](https://mermaid.js.org/syntax/flowchart.html), with `foreignObject` | 574×171 | 5.2 KB | 1.4 | 2.0% | the dotted CSS background behind it |

The script took 8 to 190 ms. None of the SVGs held a script, a handler, a `javascript:` address or
an address outside itself. Without `textLength`, the two answer rows were worse (Recharts 3.2 and
4.6%, Our World in Data 1.1 and 1.4%).

The lists against a search for `url(`: 1,350 declarations that hide an address (escapes, `var()`,
`env()`, `image-set()`, comments, quotes), as attributes and as inline styles, in a sprite file, in a
`<symbol>` brought along and in the chart itself. Opening the SVG that the search gave made 43
requests. Opening the one the lists give makes none.

## Alternatives

- **The extension path.** A step that returns the SVG from the user's tab would avoid copying the
  session, at the price of a store review, a `MIN_EXTENSION` for every user, and the script living in
  the extension, which AGENTS.md keeps small. Nothing needs it.
- **Cloning the element and removing what is dangerous.** A list of what to remove is one new SVG or
  HTML feature away from a hole.
- **A table of each property's initial value** to diff against, or an `<iframe>` to read defaults
  from. The table drifts with the browser, and neither handles inheritance as comparing the copy
  itself does.
- **Fonts in every answer**, or text turned into paths. The first costs tens of thousands of tokens
  for a chart's labels, the second needs a font parser and loses the text.

## Consequences

- A new SVG element, attribute, CSS property or CSS function is missing from the copy until it is
  added to the lists.
- What the page lays over a chart in HTML (a legend, a tooltip), a background picture behind it and
  pseudo-elements are not in the SVG. An element inside a frame or a shadow root is not found, as for
  a PNG.
- `Shoot` has a `format` in place of `jpeg`, and `file`, for a picture that is saved.
