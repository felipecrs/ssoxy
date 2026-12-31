# ADR 0066: Under the extension, a site the user hasn't allowed loads first with no session

Status: accepted (2026-12-14, the owner's decision). Narrows [ADR 0030](0030-extension-loads-every-page.md)
("under `extension`, every page loads in the user's browser, and nothing else ever loads one") and
section 1 of [ADR 0058](0058-quiet-fetch.md) ("under `extension` nothing else loads a page"); reads
[ADR 0040](0040-one-allow-list.md)'s "Accepted" paragraph and [ADR 0049](0049-wait-for-the-allow.md)'s
"not built" list in that light. Records where an embedded renderer fits next
([ADR 0067](0067-obscura-as-the-anonymous-renderer.md)).

## Context

`ssoxy web fetch` under the `extension` method (the default on every OS) needs the user's click in
the extension for every site an agent names: a tab in the user's browser carries their session, so
the click is what keeps a page an agent picked from reading what the user sees signed in (ADR 0030,
0040). An agent that reads documentation, issues and articles meets dozens of sites, and each one
waits for a person, up to five minutes (ADR 0049). The owner's report, 2026-12-14: web fetch "is
currently very bad because it depends on the user accepting every little website".

The click guards the **session**. A request that carries none has nothing to guard, and ssoxy
already has such a request: the quiet fetch (ADR 0058) sends no cookie to a host the user hasn't
allowed, and ssoxy's own browser loads one in a private context. Both are off under the extension
because ADR 0030 (2026-12-08, #191) asked for predictability: "which request ran depended on a list
the user didn't see", and a bot check read as success. Since then the quiet fetch judges what it
fetched with the same marks as a browser's page, never answers a check, and every answer says how it
loaded (`via.tiers`), which were the two problems.

Rejected before: "Allow all websites for 5 minutes" (ADR 0049): it opens the session to everything.
A session-less fetch opens nothing of it.

## Decision

**When the extension refuses a site (the user hasn't allowed it), ssoxy tries the page once in the
quiet client with no session at all. It is the answer when nothing about it is in doubt; otherwise
the call asks the user to allow the site, as before.**

- **No session.** `Quiet::fetch_anonymous` uses a client with no cookie jar, whatever the load
  says, and every redirect hop is anonymous too.
- **No private network.** The extension's gate also kept an agent from pointing ssoxy at the
  user's machine or LAN (`http://127.0.0.1:…`, a router, a cloud metadata address). That client
  therefore fails a load whose URL, redirect or resolved name is in a range reserved for them:
  the loopback, private, link-local, carrier-grade NAT, multicast, reserved and documentation
  ranges, `::/96`, IPv4-mapped and NAT64 forms included. The name check is a resolver the client
  connects through (`PublicOnly`), so a name that answers differently on a second look reaches
  nothing. Pages there are the user's to allow, because the user's browser may reach them. The
  guard is by range: it does not know the machine's own global IPv6 addresses, those of devices
  on a LAN with IPv6, or a hairpin through the router to the public IPv4, and it has no
  restricted-ports list as a browser has.
- **An answer is an HTML 2xx page that shows text of its own and that no mark questions**
  (`browser::answers`): no captcha, bot-management header or cookie, sign-in, consent, subscription
  or block, no password field (a login form no mark names), no sign that its scripts draw it
  (`needs_scripts`). An error status is what the site said to nobody; a blank page may be a check
  no mark names; the same page may differ with the user's session. A response that is no web page
  (JSON, plain text, a PDF) is not read by the quiet client, so it goes to the click too. These
  all go to the click. A site's `render`, `scroll` or `probe` is not loaded this way either.
- **The answer says so, and isn't kept.** An answer carries a warning: it loaded without the
  user's session, and if the page should show what they see signed in, the agent asks them to
  allow it in the extension and calls again. The page is not kept in the ten-minute cache (the
  load says so, not its host, so a catalog redirect or a load alongside another cannot slip one
  in), so that call shows the user's own load. A call that joins another's load of the same page
  gets the page and not the warning, as it gets none of the loader's notes; the counts `search_site`
  keeps of a site's results pages are not cleared of such a page either.
- **Which loads try it** (`Load::anonymous`, set in `visit_as`): under the extension, for a page
  with no business with the session (`isolated`: not one the site's entry reads with it), not an
  action's, and not a site that turns automated clients away (`"browser": "user"`).
- **Once.** The first refusal tries it; the polls of the wait for the click don't.
- **The first look doesn't open the popup.** ADR 0061 opens the extension's popup, at most once in
  five minutes, whenever it refuses a site and ssoxy says it may. That is for a call that waits for
  a click; a page that then loads with no session needs none. So the first request of a load that
  may go without a session carries `"prompt": false`, and the polls of the wait carry what they
  carried. The extension still records the refusal: the badge and the popup's "Requested by ssoxy"
  list count each site read this way until the user allows it or a day passes (ADR 0049). Not
  recording it needs an extension change (a store review), which is left for a change of its own.
- **How it says so.** `via.tiers` is `["quiet"]` with `method: "extension"`, which can mean nothing
  but this under the extension; no field is added to the contract.
- **`web.quiet: false`** turns it off, as it turns the first try off under the other methods. With
  a proxy set on the machine the client doesn't start (ADR 0058), and the click is the way.
- **The type that kept the client out is gone, and a source test keeps the rule**: the extension's
  arm of `open_once` names no quiet client; it asks `Browser::anonymous` after `refusal(&e)`, which
  loads through the one method with no session. `tests/no_fallback.rs` checks each of these, and
  that no other file reaches the client.

## Evidence

All with fakes and servers on this machine: AGENTS.md has no `ssoxy web` run against a real site,
and none was made. A reviewer in a fresh context found no way around the no-cookie guarantee or
the address guard; what it found was fixed (the cache, the non-HTML and password cases, the
warning, the `::/96` range, the proxy line) or written down above.

- `quiet::tests`: the address table (`public`), every written form of a private address in a URL
  refused (`0x7f.1`, a decimal address, mapped IPv6, the metadata address), a name that resolves
  there refused with no connection made; the anonymous load sends no cookie where the session
  client does, for the same URL and scope.
- `tools::tests`: an unallowed site that answers with text loads with nobody asked and one extension
  call, as `quiet` under `extension`, and the agent is told; when it doesn't, the user is asked as
  before, and the anonymous try is made on the first look only; what it saw isn't kept once the
  user allows the site; the truth table of which loads may go without a session.
- `browser::tests`: the extension's browser never starts ssoxy's own, the quiet client needs
  `load.anonymous` and a load that fits, only the extension's refusal reaches it, and a page counts
  as an answer only on the conditions above.
- The cost of the try is ADR 0058's (b): the quiet client took 15 to 34 ms for a page the lab
  server rendered, where ssoxy's own browser took 2.8 s.

## What is left, said plainly

- **Not measured: how many of an agent's fetches this answers.** It reads what a server renders; a
  page its scripts draw, or one behind a bot check, still waits for the click, which is the cost of
  not weakening ADR 0058's rule that the quiet client never routes around a refusal.
- **Not run against a real browser or site.** The extension's refusal answers before it opens a
  tab (ADR 0049), so the try costs one native message per call on an unallowed site.
- **The same URL can answer differently** before and after the user allows its site (with and
  without the session). `via` says which; ADR 0030 wanted this said, and it is.
- **A site sees the user's IP with Chrome's fingerprint and no session**, as ADR 0058's tier already
  does under the other methods. It may show a bot check where the browser would not; that is
  `needs_user`, or the click.
- **The own browser's loads without a session (`cookies`, `capture`) have no private-address
  guard.** That is older than this ADR and outside it; the guard is in the client and could take
  them too. TLS from 6to4 and Teredo addresses is not looked inside.
- **A failed try is silent.** A TLS inspection the roots don't cover, a firewall, a name that
  doesn't resolve, or a slow host (up to 25 s, 10 s to connect) all end as the click, with no
  trace of why. ADR 0064 makes the client trust the system's roots, which is most of the
  inspections.
- **A site sees any public host it wants of the user's IP.** The click was also the user's only
  say in which hosts an agent contacts from their machine, with any path and query. That is
  already true under `cookies` and `capture`, and it is what a session-less GET is.

## Alternatives

- **An "allow all sites" button, or a window of minutes** (ADR 0049): the session reaches every site.
- **A different engine for the session-less load** (obscura, ssoxy's own headless Chrome): neither
  removes the click by itself. The click is policy, which this ADR changes; an engine only decides
  what the session-less load can read. ADR 0067 puts obscura where this one stops (a page that needs
  its scripts).
- **Strip the cookies from a tab of the user's browser** (ADR 0030's alternative): Chrome sets what
  the response sends even then, and ssoxy can't verify it live here.

## Amendment: a hidden redirect is looked up with no session (2026-12-27, [#394](https://github.com/felipecrs/ssoxy/issues/394))

A tab the extension closes because it went to a site the user hasn't allowed has no address the
binary can read ([ADR 0049](0049-wait-for-the-allow.md)), so `fetch` of a short link failed with no
site to ask the user about. The quiet client with no session can look: it sends no cookie, and
`Anonymous::landing` follows only the redirects, stops at the first that leaves the page's scope
without requesting it, and reads no page. A target on this machine or its network, by its address
or by what its name resolves to, is not named: a page must not have the user asked to allow their
router. It is not asked for a `"browser": "user"` site (ADR 0085) or an action's page, and it never
follows a redirect into such a site: ssoxy requests their addresses in the user's browser alone.

- A page that is no part of the session (`isolated`) goes on to the target as a page of its own,
  exactly as after a redirect the browser does show: the extension asks for the site, or the quiet
  fetch reads it with no session.
- A page that may have the session goes on only to a target among its tab's sites, such as `www`
  for the bare domain: the tab could have gone there itself, and the user may have allowed it
  already. Any other target is not followed, since it was found without the session, and the error
  names it.
- An address that answers with a download or a 204 can leave a tab with no address too. The look
  says so, and the call fails as `unsupported`, not as a redirect.
- When the look can't tell (a script or `<meta>` redirect, a `Refresh` header, an error status, a
  redirect into a user-only site, `web.quiet: false`, a proxy), the error is as it was.

Amended 2026-12-31: the second read of a tab, described below, is gone. Extensions since 0.18.0
wait out the moment a tab shows no address, and the oldest ssoxy takes is 0.23.0. A tab that shows
none for over 1 s now fails as a hop, and no address is loaded twice.

A tab can also show no address for a moment while it loads, on a busy machine between the blank page
and its own. The extension up to 0.13 took that for a hop, so pages that redirect nowhere failed with
`site_not_allowed` and `hop: true`. It now counts a hidden address only once it has lasted 1 s. A
real hop to such a host closes its tab about a second later than before (and one that moves on to an
allowed address within that second is read there); the tab's rule still keeps it on the page's sites.

For the extensions already installed, the binary reads the tab once more, but only after the look,
and only when it finds a web page at the address itself (a 2xx HTML answer with no `Refresh`
header): a redirect it can see, a download or a 204 is loaded once. Reading again first loaded every real redirect twice with the session, which spends a
one-time link and repeats a download. Two gaps remain. A redirect that only a signed-in visitor
gets, or only the first visit, or that the page makes with a script or `<meta>`, looks like a page
to the quiet client and is still loaded twice, under a new extension too. And an installed extension
still fails some reads on a busy machine: when the second read is false too, when the look can't
tell or isn't made, or when the address sends a visitor with no session to another site.

In headless Chrome 159 with the machine at 100% CPU, the wrong moment lasted 80 ms at most in 12
traced reads. Waiting for the tab to finish loading was tried first and dropped: under that load, a
tab whose load the rule blocked still hadn't reached `complete` after 7 s.

Evidence, 2026-12-27: two public `meli.la` links answer `301` with a `Location` on
`www.mercadolivre.com.br` to a request with Chrome's user agent and no cookie (`curl -D -`).
