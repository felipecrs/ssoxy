# ADR 0030: Under the extension, every page loads in the user's browser

Status: accepted (2026-12-09), narrowed by [ADR 0066](0066-anonymous-first-under-the-extension.md) (2026-12-14): under `extension`, a page of a site the user hasn't allowed in the extension loads first in the quiet client with no session at all, and the user's browser and the click are for the rest. Nothing else loads a page there, and `crates/webtools/tests/no_fallback.rs` keeps it so. [ADR 0058](0058-quiet-fetch.md) (2026-12-11) adds a quiet HTTP tier to ssoxy's own browser and kept this rule as it stood then: under `extension` no quiet client existed, and a test (`crates/webtools/tests/no_fallback.rs`) read the source to keep it so. Supersedes the plain request of ADR 0025's "Webtools backends" for
pages outside the catalog. Limits ADR 0026 to the methods that use ssoxy's own browser. Its `webtools.allow` is the top-level `allow` of [ADR 0040](0040-one-allow-list.md) (2026-12-09), which `ssoxy web` with the extension does not read: the extension's permission stays the only check there. The request for Epic's public JSON list of free games, mentioned below, is gone: [#413](https://github.com/felipecrs/ssoxy/pull/413) removed free-game claiming.

## Context

ADR 0025 let `ssoxy web` load a page outside the catalog and `webtools.allow` with a plain HTTP
request when the method is `extension`, because the extension had no private tab to give such a
page. The request sent a fixed Chrome user agent (`PLAIN_AGENT`). Three things came out of that:

- **An unrecognized bot check read as success.** `fetch` on a KDE Bugzilla page (#165) came back
  with nothing. bugs.kde.org is in neither list, so ssoxy sent a plain request, and the site
  answered it with an Anubis check that `challenges.jsonc` didn't know. The page counted as read,
  so ssoxy never offered to load it in the user's browser, which opens it without trouble.
- **The answer never said how the page loaded.** The user asked why ssoxy "uses its own browser"
  (#155), and nothing in a result said whether the extension, ssoxy's own browser or a plain
  request had served it.
- **Which request ran depended on a list the user didn't see.** The same agent call used the
  user's browser for one host and an HTTP client for the next.

On 2026-12-08 the owner decided (#191): with the extension, the user's own browser loads every
page, and ssoxy never falls back to a plain or stealth request, because predictable behavior is the
point. Without the extension (`cookies` and `capture`), the stealth path of ADR 0026 stays, and may
get better.

## Decision

**Under `extension`, every page loads in a background tab of the user's browser.** No plain
request, no other browser, no other method. A page that can't load there fails, and the failure
says why. This replaces the plain request of ADR 0025.

**The extension's per-site permission decides which sites ssoxy may read.** A host outside the
catalog and `webtools.allow` loads like any other, if the user clicked "Allow" for it in the
extension. If not, the call fails with `site_not_allowed`, which names the host and the click. The
asking flow that turns this failure into one question is #164 and #173, and this ADR doesn't build
it.

**A tab for such a host stays on its own site.** The extension already blocks a tab's top-level
loads to hosts outside a scope, and closes the tab at the first address outside it or on a site the
user didn't allow. For a host outside the catalog the scope is its own registrable domain and
subdomains (`*.kde.org` for bugs.kde.org). A redirect to another site stops there, and its target
loads as a page of its own, which needs its own permission, and so does the next redirect after it,
for up to five other sites (a shortener, then a tracker, then the page). Each loads with the full
flow of any page: a bot check there gets the same look, below. A longer chain fails as
`unsupported`. A chain that has run for the five minutes one page may wait (a bot check) starts no
further hop and fails as `unfinished`: each hop has its own wait, so six slow ones would otherwise
take six times as long. The time the user took to allow a site in the extension (ADR 0049) is not
counted, as it has a wait of its own. The limit is checked when a hop escapes, so a chain can run
about twice as long (up to one more page's wait) before it stops. When the browser hides where the
tab went (the user didn't allow it there), the call fails with `site_not_allowed`, names the site
that sent it on, and says to open the page and allow the site it ends on.

**ADR 0026 applies to `cookies` and `capture` only.** Under `extension` ssoxy's own browser never
starts, so the disguise doesn't come into play there. Its status line said "proposed", although
the disguise shipped in v0.10.0 (#127); it now says accepted, and that the owner kept it on
2026-12-08 (#191).

### Failures have codes

The `browser_unreachable` code covered two causes the user fixes in different ways (#155), and
`not_allowed` meant something else than the extension's "not allowed". The failure codes are now one
documented list, `ssoxy_core::code::Code`, so the CLI's other commands can use it (#172):

| Code | New | Cause |
|---|---|---|
| `site_not_allowed` | splits `browser_unreachable` | The user hasn't allowed the site in the extension. |
| `extension_not_connected` | splits `browser_unreachable` | ssoxy can't reach the extension. The user hint lists what ssoxy sees: the browsers it is connected in with their extension versions, and where its native messaging host is registered. |
| `extension_required` | splits `browser_unreachable` | The site loads only in the user's browser, and the config has ssoxy's own browser load pages. |
| `empty_page` | new | A web page loaded and showed no text (#153). |
| `invalid_input` | replaces `not_allowed` | A URL that isn't http or https. |

To tell which cause applies, the extension now says its version when it connects, beside the
`protocol` of [ADR 0029](0029-cheap-to-maintain.md), and the host answers a `hello` request (a
`status` request since [ADR 0036](0036-extension-protocol-v2.md)) with the
browser and version it serves. The version is for the user to read in the hint (a development build
says 0.0.1); the binary never decides anything from it. `protocol` stays what it checks.

Every answer carries `via`: the method (`extension`, `cookies` or `capture`), the browser, and
whether ssoxy's own browser loaded it.

### A check that passes by itself

A page the marks call a bot check goes to the user, as before. Before that, ssoxy looks at the tab
every 2 seconds for 8 seconds, the last look at the 8th, without bringing it to the front or asking
anything: a proof of work or a script that
sets a cookie and reloads is past in seconds, as in any browser, and the user never had to see it.
ssoxy only looks. It never answers a check, and never looks for another way around one.

## Consequences

- A page outside the catalog now loads with whatever session the user's browser holds for that host.
  Before, it never did. The user's click in the extension is the gate: nothing is read from a host
  they didn't allow. `webtools.allow` stays for ssoxy's own browser, where it decides which hosts get
  the user's cookies copied in, and under the extension it changes only where a tab may roam
  (#173 proposes one list).
- `fetch` on a host the user never allowed fails where it used to return a page. That is the point
  of the policy, and the error says what to click.
- Some pages need a captcha or a sign-in that the plain request never met. The user answers those in
  their browser, as for catalog sites.
- The extension and ssoxy now carry the extension's version, so an extension at 0.4.x or before
  shows as "version unknown" in the list (ADR 0036: it is refused, and the list says to update
  it). So does the host that is still running from before an upgrade of ssoxy, until the browser
  reconnects the extension.
- A failure of a load carries `via` like a result does, so a failed read says which browser it
  failed in. So does a page that loaded and failed after, as a server error or a blank page does.
  Failures before any load (a wrong argument, a wrong tool) have none. A URL that isn't
  http or https is found as the load starts, so its `invalid_input` carries `via` too. Inside an
  answer that lists sites or stores, each failed one has none: the answer's own `via` covers them.
- A page that is an image or another file with no text is `unsupported`, with no retry time, since
  waiting never gives it text. Only a web page that shows none is `empty_page`.
- An action whose list is a public JSON endpoint (ADR 0019) still reads it with a plain request,
  under every method (Epic's free games, today). It is data an API serves, not a page a site can
  turn a browser away from, and nothing falls back to it. An action's list that is a page loads as
  any page does. ADR 0058's audit found it to be the one HTTP request in `ssoxy-webtools` and
  `no_fallback.rs` names it as the one exception.

## Alternatives

- **Keep the plain request and say who is asking** (#162's open question). It makes one more engine
  to explain, answers differently from the user's browser, and an honest user agent doesn't help on
  sites that check for a script runtime.
- **Load a page outside the catalog without the user's cookies.** An extension can strip the
  `Cookie` header from a tab with a declarative rule, but ssoxy can't verify one live here, and
  Chrome sets cookies the response sends even then. If it proves worth it, it belongs in the
  extension as its own change.
- **Ask first, in the MCP host, before the load** (#164, #173). Built on this: the failure code is
  what the question starts from.
