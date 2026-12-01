# ADR 0007: Copy the session on screen through the browser's own DevTools

Status: proposed (2026-12-01). Ships as the experimental `ssoxy-capture` binary, Windows only.

## Context

`ssoxy-ui` (ADR 0006) proves that ssoxy can work through the browser's visible UI: it types into the
address bar and reads the body back off the clipboard. But it hands back a response body, not
cookies, so it can only GET, one request at a time. The cookie-store method (`ssoxy-cookies`) proxies
everything, but it gets there by decrypting the browser's cookie database in the background, which
the owner calls "stealing cookies without consent".

The goal here is a method in between: obtain the session cookies through a browser action the user
can see on screen, then replay them through core's normal `CookieReplayUpstream`, so every method,
header and body is proxied.

Two measured facts constrain the design:

- Chrome does not expose rendered content to UI Automation. ADR 0006 measured it: under the browser
  window, UIA shows the frame and the window title, no page document and no page text. Whatever this
  method reads has to come through the window title or the clipboard.
- Session cookies are `HttpOnly` almost everywhere, and `HttpOnly` cookies are invisible to page
  script: `document.cookie` and the Cookie Store API leave them out by design (MDN). A method that
  reads cookies from inside the page silently loses the one cookie that matters.

## The candidates

Each candidate is judged on three questions: does it get `HttpOnly` cookies, is it robust, and is it
genuinely a visible, user-driven action?

| Candidate | HttpOnly cookies | Robust | Visible, in the user's browser |
|---|---|---|---|
| Page script: `document.cookie`, Cookie Store API, a `javascript:` URL or bookmarklet | no, excluded by design | yes | yes |
| Browser settings or Page Info cookie viewer | no longer exists | n/a | n/a |
| DevTools Application panel, cookie table | yes | no: per-cell copy, and DevTools content is not on UIA | yes |
| A. DevTools Network panel, export as HAR | no by default: the HAR is sanitized | n/a | yes |
| B. DevTools Network panel, "Copy as cURL" | yes | yes, with the guards below | yes |
| B'. DevTools "Copy as fetch" | no: it writes `credentials: "include"` instead of the header | n/a | yes |
| C. Reflect the Cookie header off a loopback endpoint | no: the browser never sends the site's cookies to `127.0.0.1` | n/a | n/a |
| `chrome://net-export` with "Include cookies and credentials" | yes | writes every site's cookies to a file on disk | yes |
| Run the browser through a local HTTP proxy | only by installing a root CA and intercepting TLS | n/a | no |

Notes on the rows that fail:

- Page script. `HttpOnly` blocks script access, not the cookie being sent. That is why ADR 0006 can
  fetch a body through the address bar, and also why no page-side trick can read the session cookie.
- Settings. Chrome removed the per-cookie viewer from `chrome://settings` in M97 and said the next
  step was removing it from Page Info, "to keep all granular cookie controls in DevTools" (Chromium
  blog, 2021). DevTools is the only browser UI left that shows cookie values.
- HAR. The Network panel's "Copy all as HAR" is sanitized and leaves out `Cookie`, `Set-Cookie` and
  `Authorization`. The unsanitized variant only appears after turning on a separate "Allow to
  generate HAR with sensitive data" setting (DevTools source, `network-meta.ts`).
- Copy as fetch. DevTools' browser-flavoured `fetch` drops the cookie header and sets
  `credentials: "include"`, relying on the browser to add cookies when the snippet runs. It carries
  no cookie values (`NetworkLogView.ts`, `generateFetchCall`).
- Loopback reflection (C). A browser sends a cookie only to the host or domain it was set for
  (RFC 6265, section 5.4). Session cookies are usually host-only, often `__Host-` prefixed, and
  `Secure`. Reaching them from a local endpoint would take a hosts-file entry for the site's own name
  plus a certificate for that name the browser trusts, which is interception. Not built.
- `chrome://net-export` logs all of the browser's traffic, for every site, and with the cookie
  option on it writes those cookies to a log file. That breaks ssoxy's rule that cookie values never
  reach disk, and captures far more than one site. Not built.

## Decision

Use candidate B: DevTools' "Copy as cURL" on the request the browser just made to the site, driven
on screen, read off the clipboard, and replayed by core.

DevTools builds that command from the request headers the network stack actually sent
(`NetworkLogView.generateCurlCommand` walks `request.requestHeaders()`), and current DevTools puts
the `Cookie` header in a `-b` argument. Those are the real headers, so `HttpOnly` cookies are in
it: the page could never read them, but the request carries them and DevTools shows the request.
People already rely on this by hand for exactly this reason. The one known way it misses cookies is
when DevTools shows only provisional headers, for a request served from cache or started before
DevTools was attached; reloading with DevTools open avoids that.

It is still DevTools underneath, as `ssoxy-devtools` is, but it reaches DevTools a different way:
the browser's own F12 window, in process, which the user watches. That matters on Chrome 136 and
later, where an external DevTools-protocol client cannot attach to the default profile at all (ADR
0006 covers the change). F12 is not affected. Both are blocked when an administrator sets
`DeveloperToolsAvailability` to 2, and this method then stops with a clear error.

## How it drives the browser

<!-- filled in from the VM measurements below -->

## What it captures, and what it does not

<!-- filled in -->

## Verification

<!-- filled in -->

## Sources

- MDN, "Using HTTP cookies", restrict access to cookies (`HttpOnly` cookies are inaccessible to
  `Document.cookie`): <https://developer.mozilla.org/en-US/docs/Web/HTTP/Guides/Cookies>
- Chromium blog, "Simplified Storage Controls", 18 November 2021 (cookie viewer removed from
  settings in M97; granular controls kept in DevTools):
  <https://blog.chromium.org/2021/11/simplified-storage-controls.html>
- DevTools frontend, `front_end/panels/network/NetworkLogView.ts`: `generateCurlCommand` (headers
  from `request.requestHeaders()`, cookie into `-b`), `generateFetchCall` (`credentials: "include"`),
  the request context menu (Copy, "Copy as cURL (bash)" on Windows, sanitized HAR by default):
  <https://github.com/ChromeDevTools/devtools-frontend/blob/main/front_end/panels/network/NetworkLogView.ts>
- DevTools frontend, `front_end/panels/network/network-meta.ts` ("Allow to generate HAR with
  sensitive data" setting; `Ctrl+L` clears the network log inside DevTools):
  <https://github.com/ChromeDevTools/devtools-frontend/blob/main/front_end/panels/network/network-meta.ts>
- DevTools frontend, `front_end/ui/legacy/components/data_grid/DataGrid.ts` (arrow keys select rows;
  the context-menu key opens the selected row's menu) and `front_end/ui/legacy/ContextMenu.ts`
  (outside hosted mode DevTools shows native menus through `showContextMenuAtPoint`):
  <https://github.com/ChromeDevTools/devtools-frontend>
- DevTools frontend, `front_end/entrypoints/inspector_main/inspector_main-meta.ts` (`F5` and
  `Ctrl+R` in DevTools reload the inspected page).
- Super User, "Google Chrome DevTools Copy as cURL no longer includes cookies" (provisional headers
  for cached requests; reload to get the real ones):
  <https://superuser.com/questions/1883870>
- RFC 6265, HTTP State Management Mechanism, section 5.4 (which cookies a request carries):
  <https://www.rfc-editor.org/rfc/rfc6265#section-5.4>
- Chrome Enterprise policy `DeveloperToolsAvailability` (value 2 blocks DevTools, its shortcuts and
  CDP access): <https://chromeenterprise.google/policies/developer-tools-availability/>
