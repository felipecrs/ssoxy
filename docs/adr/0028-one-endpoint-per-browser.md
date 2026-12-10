# ADR 0028: One extension endpoint per browser

Status: accepted (2026-12-05). Amends ADR 0002's "One endpoint per user, not per browser" and
ADR 0027, which refused `--browser` with the extension method. [ADR 0036](0036-extension-protocol-v2.md)
replaces the first message below (it is `hello` now, with a `type` and a `protocol`) and the
shared endpoint of "Extensions that don't say": the host refuses an extension that says nothing.

## Context

The native host listened on one endpoint per user, and the first browser profile whose extension
connected served it. A user with the extension in Chrome and in Brave got whichever started first,
and the other one's popup said the endpoint was taken. `--browser` couldn't help: ADR 0002 found
that the host can't tell which browser started it (Edge falls back to Chrome's registry key, and
Brave on Windows found the host under Chromium's), so the extension method refused the flag.

The host can't tell, but the extension can. An extension's service worker has
`navigator.userAgentData` ([MDN](https://developer.mozilla.org/en-US/docs/Web/API/WorkerNavigator/userAgentData),
exposed to workers in secure contexts, which an extension's origin is), and its `brands` name the
browser:

| Browser | `brands` (besides a random "Not…Brand") |
| --- | --- |
| Chrome, also new headless | Google Chrome, Chromium |
| Edge | Microsoft Edge, Chromium |
| Brave | Brave, Chromium ([measured on 1.92](https://github.com/brave/brave-browser/issues/45608); [Brave's own page](https://github.com/brave/brave-browser/wiki/Detecting-Brave-(for-Websites)) also offers `navigator.brave`) |
| Chromium, Chrome for Testing | Chromium |

Headless Chrome keeps "Google Chrome" in its brands; only the old headless shell adds
"HeadlessChrome" ([measurements of Chrome 155 and 156](https://proxy.wiki/research/bot-detection-signals-measured/)).
Brave can swap its brand for "Google Chrome" on a list of websites, which doesn't include an
extension's own pages; `navigator.brave` covers that case anyway.

## Decision

- The extension's first message to the host is `{browser}`: `brave` when the brands list "Brave"
  or `navigator.brave` exists, else `edge`, `chrome` or `chromium` from the brands above, else
  `null`. Opera and Vivaldi read as `chromium`, the brand they share.
- The host waits up to two seconds for it, then listens on that browser's endpoint:
  `ssoxy-extension/<browser>.sock` on macOS and Linux (snaps and Flatpaks keep their own runtime
  directories, now looked in only for that browser), `\\.\pipe\ssoxy-extension-<SID>-<browser>`
  on Windows. Its `{ready}` answer names the browser, and the popup shows it.
- Two profiles of one browser still conflict: the second gets an error that names the browser.
- `--browser` (or `browser` in the config file, for all sites or one) picks the browser. When it
  isn't connected, ssoxy says which ones are. Without it, ssoxy uses the only one connected, and
  with several it stops and says how to pick: it never picks one by itself.
- `browser` is a key of every method now. For the extension it must be one the extension runs in
  (chrome, edge, brave, chromium). The top-level `browser` applies to an extension site only when
  it is one of those, since a user may set `firefox` there for their cookies-method sites.
- So a `--browser` with no `--method`, which ADR 0027 refused, now picks the extension's browser. A
  config or MCP entry written when `cookies` was the default on macOS and Linux keeps running, on
  the extension. With `firefox` or `vivaldi`, the error says `--method cookies --browser <it>`
  reads that browser's cookie store.
- The chosen browser is set once per process (`ssoxy_extension::use_browser`), so the calls that
  reach the extension (cookies, page reads, actions) don't each carry it.

### Extensions that don't say

The store's 0.4.0 lags behind the binary until the next version is approved, and it sends nothing
first. A host that hears nothing for two seconds, or `null`, serves the shared endpoint of before
(`host.sock`, the bare pipe name). ssoxy without `--browser` counts it as one more connected
extension, so a user on 0.4.0 with one browser keeps working; with `--browser` ssoxy says the
connected extension doesn't say which browser it is (a current extension in a browser with none of
the brands above lands there too). This is the whole of the compatibility:
two seconds before `{ready}` and one extra endpoint to look at. It can go once the stores carry a
version that says its browser.

## Consequences

- ssoxy looks at up to five endpoints per request when no browser is given. Each is a local
  connect that fails at once when nothing listens.
- A program other than the browser could still pose as any browser's host: the checks that the
  endpoint is the user's own (the socket's peer, the pipe's owner) are the same as before.
- `ssoxy install --browser` is unchanged: it registers the host, which serves whichever browser
  the extension says it is.
