# ADR 0047: No permission or `allow` entry names a public suffix

Status: accepted (2026-12-10). Narrows ADR 0040 (what an `allow` pattern may be) and the popup of
ADR 0030.

## Context

On a `*.com.br` host the extension's popup offered three buttons: the host, `*.<domain>.com.br`
and `*.com.br`. The last one is a public suffix: allowing it grants the extension, and so every
`ssoxy web` call that names a host there, every `.com.br` site, which defeats the per-site
permission. The popup built its choices from the host's labels, with no notion of a suffix
(`labels.slice(1, -1)`: everything above the top level).

The binary already refused `*.com.br` in `allow` (ADR 0040, with the `psl` crate), but not the bare
host `com.br`, and its error didn't say what to write. The extension had no check at all: the
options page and the sync list kept and offered back whatever pattern was granted, and the
worker took any granted pattern covering the host as the user's yes.

## Decision

A pattern never names a public suffix: the Public Suffix List's ICANN and private sections
(`com.br`, `co.uk`, `github.io`, `blogspot.com`). The list's default rule counts too: an unknown
top level (`corp`, `localhost`) is a suffix of its own, so `*.corp` is refused.

- **Binary** (`ssoxy_core::allow::check_pattern`, so `allow`, `ssoxy allow add`, a catalog entry's
  `session` and the config check): `*.<suffix>` is refused, and so is a host that is a listed
  suffix of two labels or more (`com.br`, `github.io`). A single label stays a host (`wiki`,
  `localhost`: how an intranet names one; `wiki` is also a top level). The error names a site to
  write instead: ``"*.com.br" is a public suffix: it covers every site under it, not one. Name the
  site's own domain, as in `*.example.com.br` ``. It uses `psl`, already a dependency of core and
  webtools: no new dependency. `*` is its own case in ADR 0040
  and is unchanged.
- **Extension**: the popup offers the host and each parent domain below the host's public suffix
  (`shop.example.com.br`: itself and `*.example.com.br`). A permission on a public suffix is wide:
  `allow()` never asks for one (the "allow again" button of a synced list included), the sync list
  never records one, and the worker doesn't count one as the user's yes for a site, so a grant an
  older popup made stops working. The popup and the options page list it, say that ssoxy ignores
  it, and still remove it. The extension gets no new permission, no content script and no
  `debugger`.
- **Older extensions** (0.4.0 in the stores, whose popup still offers `*.com.br`) are covered by
  the binary where the binary decides: every command except `ssoxy web` with the extension reads
  `allow`, which now never holds a suffix. `ssoxy web` with the extension reads no `allow` (ADR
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
20-line reader, so it won. The list changes slowly, so a stale one only makes the popup offer a
parent domain that has since become a suffix, which the binary refuses.

`crates/extension/gen-suffixes.mjs` writes `suffixes.js` from the `psl` crate's own rules, so the
binary and the extension read one list. `crates/extension/tests/scopes.rs` runs the real files
under node and compares them to the `psl` crate for all 10,556 rules, each as a host and one
level up. It found a bug in the generator at once: node's `domainToASCII("4")` returns `0.0.0.4`
(the URL parser reads a lone number as an address), which broke the rule `4.at`.

## Consequences

- A user who really wants every site of a suffix can't write it. That is the point: name the
  site's own domain.
- A permission an older popup granted on a suffix stays in the browser until the user removes it
  (the extension can't ask for the removal without a click), but it no longer lets ssoxy read
  anything.
- Updating the list is `node crates/extension/gen-suffixes.mjs` after `psl` moves, and a store
  upload.
