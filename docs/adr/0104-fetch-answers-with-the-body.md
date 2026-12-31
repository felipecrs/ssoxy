# ADR 0104: `fetch` answers a response that is no web page with its body

Status: accepted (2026-12-31).

## Context

[#465](https://github.com/felipecrs/ssoxy/issues/465): `fetch` of a JSON address returned what a
JSON viewer extension of the user's had drawn. A read takes the tab's DOM, which is what the
browser and the user's other extensions make of the response, not the response.

## Decision

- The browser's own view of a JSON or text response is one `pre`, so ssoxy takes its text, under
  every method.
- When something redrew the page, the ssoxy extension asks for the address once more with the
  page's `fetch`, and sends what comes back as `body`. It does so only for a read that says `body`,
  which only `fetch`'s page load sets (`search_website` shares it on a site with no definition).
- It asks only after a 2xx (or unknown) status, and the answer counts only with no redirect, the
  same status and the same MIME type. An answer too large to send with the page is left out.

Chrome's `webRequest` gives no response body, and the extension never gets `debugger`. A request
from ssoxy's own client with the user's cookies would not be the browser's.

## Evidence

Headless Chrome 159:

| Tried | Result |
|---|---|
| A JSON response, no extension | A `pre` with its text, then an empty `div.json-formatter-container` |
| An XML response | Chrome's tree view, not one `pre` |
| The page's `fetch` after `tabs.create({url})` | Served from the cache: one request at the server |
| The page's `fetch` after `tabs.update`, as the extension navigates | A second request at the server |
| The same with `cache: "force-cache"` | A later read got an earlier read's copy |

## Consequences

- A redrawn response is requested twice. An address that does something each time (a queue, a
  one-time link, a mark-as-read) does it twice, which `PRIVACY.md` and the docs say.
- ssoxy's own browser does not ask again, so XML comes as its body only under `extension`.
- An older extension drops `body`, so `MIN_EXTENSION` is 0.23.0 ([ADR 0079](0079-the-binary-tells-the-extension-when-to-update.md)).
