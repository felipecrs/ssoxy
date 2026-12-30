# ADR 0047: No permission or `allow` wildcard covers public suffixes

Status: accepted (2026-12-10). Narrows ADR 0040 (what an `allow` pattern may be) and the popup of
ADR 0030.

## Context

On a `*.com.br` host the extension's popup offered three buttons: the host, `*.<domain>.com.br`
and `*.com.br`. The last one is a public suffix: allowing it grants the extension, and so every
`ssoxy web` call that names a host there, every `.com.br` site, which defeats the per-site
permission. The popup built its choices from the host's labels, with no notion of a suffix
(`labels.slice(1, -1)`: everything above the top level).

The binary already refused `*.com.br` in `allow` (ADR 0040, with the `psl` crate), but its error
didn't say what to write, and a wildcard just above suffixes (`*.kawasaki.jp`) passed. The
extension had no check at all: the options page and the sync list kept and offered back whatever
pattern was granted, and the worker took any granted pattern covering the host as the user's yes.

## Decision

A **wildcard** never covers sites of many owners: `*.domain` is refused when `domain` is a public
suffix of the Public Suffix List (ICANN and private sections: `com.br`, `co.uk`, `github.io`,
`blogspot.com`), or has suffixes under it (`kawasaki.jp`, `compute.amazonaws.com`, `amazonaws.com`).
The list's default rule counts: an unknown top level (`corp`, `localhost`) is a suffix of its own.

An **exact host** is never refused, suffix or not. A host pattern matches only that host
(`allow::matches`), the popup offers the exact host a user is on, and some suffixes are sites with
sessions (`carrd.co`, `s3.amazonaws.com`). An earlier draft of this ADR refused them; that broke
valid entries and any config that already had one.

- **Binary** (`ssoxy_core::allow::check_pattern`, so `allow`, `ssoxy allow add`, a catalog entry's
  `session` and the config check): the wildcard is refused with ``"*.com.br" is a public suffix, or
  has some under it: it covers sites of many owners, not one. Name the site's own domain, as in
  `*.example.com.br` ``. It uses `psl`, already a dependency of core and webtools: no new
  dependency. A suffix under a wildcard rule is found by asking for the suffix of `x.<domain>`: if
  it is longer than `domain`, a wildcard rule applies (`*.kawasaki.jp`, `*.ck`). Where the
  suggested `*.example.<domain>` would be a suffix too (under a wildcard rule), the error suggests
  a host instead. **Limit:** a suffix named by an explicit rule (`s3.amazonaws.com` under
  `amazonaws.com`) can't be found this way, because the `psl` crate answers a name and doesn't
  list its rules, so the binary accepts `*.amazonaws.com`, `*.salesforce.com` and `*.windows.net`.
  The extension's list sees them. A later step is for core to read the same trie: `suffixes.js` is
  already embedded in the binary. `*` is its own case in ADR 0040 and is
  unchanged. Since 2026-12-30 the extension method's "no cookies" hint reads that trie, so it names
  the button the popup has for such a parent
  ([#294](https://github.com/felipecrs/ssoxy/issues/294)).
- **Extension**: the popup offers the host and each parent domain below the host's public suffix
  that has none beneath it (`shop.example.com.br`: itself and `*.example.com.br`;
  `bucket.s3.amazonaws.com`: itself only). A parent that has some is offered as that host alone
  (`login.salesforce.com`: itself and `salesforce.com`, which matches only that host), for a site
  that keeps its session cookie on the parent. A permission that is such a wildcard is wide: `allow()`
  never asks for one (the "allow again" button of a synced list included), the sync list never
  records one, and the worker doesn't count one as the user's yes for a site, so a grant an older
  popup made stops working. The popup and the options page list it, say that ssoxy ignores it, and
  still remove it. The extension gets no new permission, no content script and no `debugger`.
- **Older extensions** (0.4.0 in the stores, whose popup still offers `*.com.br`) are covered by
  the binary only in part: every command except `ssoxy web` with the extension reads `allow`, which
  refuses the wildcards the `psl` crate can see (`*.com.br`, `*.kawasaki.jp`) but accepts those over
  explicit rules (`*.amazonaws.com`). `ssoxy web` with the extension reads no `allow` (ADR
  0040, #225), and the binary can't see the patterns a browser granted, so there an old extension
  keeps its bug until the user updates it. Protocol 2 is unchanged (ADR 0036).

## Evidence

How the extension can know a suffix, by what I tried:

| Option | Result |
|---|---|
| Ask the platform | None found. The `chrome.permissions` reference has no call that says whether a host is a suffix and doesn't say a request on one is rejected; the match-pattern page doesn't mention suffixes ([permissions](https://developer.chrome.com/docs/extensions/reference/api/permissions), [match patterns](https://developer.chrome.com/docs/extensions/develop/concepts/match-patterns), read 2026-12-10). Not tried in a browser: `permissions.request` shows a prompt and `cookies.set` with `Domain=com.br` writes a cookie, so neither can be a probe. |
| Ask the binary over native messaging | Needs a new message type and a connected, new binary: the popup would offer `*.com.br` again with an older ssoxy or none running. |
| Bundle the list | Chosen. `suffixes.js` is the list as a trie: 87 KB (35 KB gzipped); the extension's zip goes from 40 KB to 77 KB. `scopes.js` is 3 KB. The binary embeds the extension's files for `setup`, so it grows by the same 90 KB. |

Encodings measured on psl 2.1.273's 10,556 rules: the rules one per line, 161 KB (the raw file);
grouped by top level, 123 KB (40 KB gzipped); as a trie, 87 KB (34 KB gzipped). The trie costs a
20-line reader, so it won.

`crates/extension/gen-suffixes.mjs` writes `suffixes.js` from the `psl` crate's own rules, so the
binary and the extension read one list. `crates/extension/tests/scopes.rs` runs the real files
under node and compares them to the `psl` crate for all 10,556 rules, each as a host and one
level up. It found a bug in the generator at once: node's `domainToASCII("4")` returns `0.0.0.4`
(the URL parser reads a lone number as an address), which broke the rule `4.at`.

**The list can't go stale unnoticed, and doesn't change weekly.** The same test file runs `gen-suffixes.mjs --check`, which
regenerates the trie from the crate and fails when it differs from `suffixes.js`, naming the
command that refreshes it. Checked by deleting the `vercel.app` rule: the check fails. `psl` publishes
almost daily and Renovate runs a weekly lock maintenance, so a check on every release would turn
CI red every week and each fix would be a store upload. So `psl` is pinned exactly in the three
crates that use it, and a Renovate rule (`renovate.json`) updates it alone, monthly, without
automerge, with a note to run the generator. A `psl` bump that changes no rule passes. A stale list is not covered by the binary: `ssoxy web` with the
extension reads no `allow`, so nothing else would refuse what the popup offers.

**Licence.** The list is Mozilla's, under MPL-2.0. `suffixes.js` says so in its header with the
source and the `psl` version, and the README's licence section names it. The `ssoxy-extension`
crate, which ships the file, declares `MIT AND MPL-2.0`, with a matching exception in `deny.toml`.

## Consequences

- A user who really wants every site of a suffix can't write it. That is the point: name the
  site's own domain.
- A permission an older popup granted on a suffix stays in the browser until the user removes it
  (the extension can't ask for the removal without a click), but it no longer lets ssoxy read
  anything.
- Updating the list is `node crates/extension/gen-suffixes.mjs` after a `psl` bump that changes a
  rule, and a store upload.
