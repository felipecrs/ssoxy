# ADR 0096: A tab of the user's browser never opens on a file

Status: accepted (2026-12-28). Gives the client with no session of
[ADR 0066](0066-anonymous-first-under-the-extension.md) one more use: before a tab, not only after
a refusal or a hidden redirect.

## Context

While the owner used their computer, their download manager popped up a "Download File Info"
dialog: an agent's call had opened a file in a tab of their browser. Traced: `fetch` of
`https://www.ti.com/lit/gpn/TPS22919` under the `extension` method. TI answers `302` to a `.pdf` on
the same host, then `200 application/pdf`, with no session needed. The tab saved the file, and the
call failed as `site_not_allowed` with `hop: true`, which was wrong too. ssoxy can't read a PDF, so
the tab had nothing to give.

## Decision

**Before a tab of the user's browser opens an address a caller gave, the quiet client asks where it
leads, with no session (`Anonymous::landing`), and no tab opens for a file.** The call fails as
`unsupported`:

- a PDF, with the message a PDF loaded any other way gets;
- an attachment, a type a tab shows no page of, or a 204 or 205. The types are Chromium's
  ([`mime_util.cc`](https://chromium.googlesource.com/chromium/src/+/main/third_party/blink/common/mime_util/mime_util.cc)):
  anything but the text it doesn't save, the images it decodes, JSON, XML and JavaScript. Sound
  and video count too: a tab plays them, and a download manager takes them;
- an address whose path ends in `.pdf` with no HTML page at such a path: a sign-in in front of the
  file, an error, a response of no known type, or no look at all. A redirect to another host the tab
  may go to, such as `www` for the bare domain, keeps its page.

A response with no `Content-Type`, one with no `/`, or `*/*` is taken for a page: Chromium sniffs
those
([`IsUnknownMimeType`](https://chromium.googlesource.com/chromium/src/+/main/net/base/mime_sniffer.cc))
and shows what looks like one.

The client's limits stay: public addresses only, redirects only inside the load's scope, and no
request to a `"browser": "user"` site (ADR 0085) or for an action's page. Addresses a site file
builds, or reads off its results, are not asked about (`Load::vetted`), so that searches pay
nothing. The look reads headers only and has 5 s for all its redirects. It waits for no pace of its
own, since it is part of the load the host was just paced for. A tab the extension then closes
without saying where it went still gets 25 s for that answer when the look found nothing.

It is all in the binary: the installed extension is old, and a new one waits for a store review
(ADR 0029).

## Evidence

2026-12-28, Windows 11, one run.

The look alone, four calls for each address on one client:

| Address | First | Next three | Finding |
|---|---|---|---|
| `www.ti.com/lit/gpn/TPS22919` | 171 ms | 52 to 76 ms | PDF |
| `arxiv.org/pdf/1706.03762` | 57 ms | 11 to 13 ms | PDF |
| `www.ti.com/product/TPS22919` | 785 ms | 28 to 53 ms | page |
| `en.wikipedia.org/wiki/PDF` | 310 ms | 8 ms | page |
| `github.com/rust-lang/rust` | 565 ms | 12 ms | page |
| `github.com/mozilla/pdf.js/blob/…/helloworld.pdf` | 1076 ms | 10 to 11 ms | page |
| `docs.python.org`, `www.bbc.com/news`, `www.amazon.com.br` | 64 to 161 ms | 7 to 30 ms | page |
| `www.mouser.com`, `stackoverflow.com` (turn it away) | 79 to 266 ms | 20 to 235 ms | unknown |

End to end, `ssoxy web fetch` built with `test-hooks` against a fake extension. For the TI and
arXiv files, the extension is asked for no tab and the answer says the address is a PDF. With
`web.quiet: false`, which asks nothing, as before, it is asked to open both. From the start of the
process until the extension is asked for an ordinary page, the median of five went from 97–123 ms
to 178–202 ms with the look (`example.com`, Wikipedia, TI's product page, GitHub): 72 to 89 ms
more, on a new connection each time.

## What is left, said plainly

A file can still reach the user's downloads when:

- only the signed-in visit gets it, at a path that doesn't end in `.pdf`: the look sees a sign-in
  page or an error, and the tab gets the file;
- the page starts it: a script, a `<meta>` or `Refresh` redirect, or a frame that holds a PDF;
- the server names no type a browser knows, and the body is a file;
- there is no look: `web.quiet: false`, a proxy, a `"browser": "user"` site, an address on the
  user's machine or network, or no answer in 5 s. A `.pdf` path is refused then, HTML or not.

The look is a request, so a link that works once is used up by it. A `.pdf` address that shows its
page only to a signed-in visitor, or moves to a host its tab may not go to, is now refused.

The extension could close most of the first two cases: a rule on the tab that blocks a response
whose headers say PDF or attachment (`declarativeNetRequest`'s `responseHeaders` condition, Chrome
128). It needs a store review, and was not tried.
