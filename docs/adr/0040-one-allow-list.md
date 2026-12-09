# ADR 0040: One allow list answers "may this site use my session"

Status: accepted (2026-12-09). Part of the v0.11.0 breaking batch. Replaces `webtools.allow`
(ADR 0017) and the unlisted `run` of ADR 0021; narrows what ADR 0030 says about `allow`.

## Context

Until 0.11 four places decided whether a site could use the user's session, and they disagreed:

| Command, method | What let a site in |
|---|---|
| `ssoxy web`, own browser | the catalog's `session` hosts and `webtools.allow` |
| `ssoxy web`, `extension` | the extension's per-site permission (ADR 0030, 0033) |
| `ssoxy run`, `mcp`, `serve`, `cookies` | nothing: the site's presence in `sites` (config) or the command line |
| `ssoxy run`, `capture` | the same, plus a copied request |

A `run` with `--method cookies` read the user's cookies for whatever host its URL named, on the
strength of the command alone, while the same host in `ssoxy web` needed `webtools.allow`. A user
who allowed a host for `web` could not tell whether `run` would use it.

## Decision

A top-level `allow` in `config.jsonc` lists the hosts that may use the user's session: the same
patterns `webtools.allow` took (a host, `*.domain`, `*`; a public suffix, an IP wildcard, a port
or a capital letter is refused). `run`, `mcp` (which runs a tool the same way), `serve` and
`cookies` read it for every method, before ssoxy reads a cookie or copies a session. A host
that is not in it fails with `site_not_allowed`, whose hint says what is missing: ssoxy's list
(`ssoxy allow add <host>`) or the extension's permission for the site (the popup).

- The extension keeps its per-site permission, which the browser grants from a click and the user
  can revoke in the browser. `allow` does not replace it and the extension does not read it: the
  extension is small and every change waits for a store review (AGENTS.md). With the extension
  both must hold.
- `ssoxy allow add|remove|list <host>...` edits the list through the same JSONC editor as `shim
  add`, keeping comments. "Always allow" in `ssoxy web` writes the same list.
- A catalog entry's `session` hosts and `session_paths` stay what they were: the hosts that an
  entry's pages load with the user's session in `ssoxy web`. They are the entry's claim and
  `allow` is the user's: `web` loads a page with the user's session when either names its host, so
  the shops of the catalog work without a line in `allow`, and the user can add a host the catalog
  doesn't know. `run`, `serve` and `cookies` read only `allow`, because they have no catalog
  entry to vouch for a host: a site in the config's `sites` needs its host in `allow` too.
- Seeded cookies (`--seed-cookie`) read no session, so they need no entry.

### Known gap

`ssoxy web` with the extension loads every page in the user's browser behind the extension's
permission (ADR 0030): there the user already said yes to the host, in the browser, per site. A
gate on `allow` as well made `web` ask twice for the same site and broke the flow ADR 0033 built,
so it is not there. The docs say so. It is the one place where `allow` is not the whole answer;
the follow-up is to let the extension's sync (`site:<origin>` keys, which are the extension's)
write into `allow` when the user clicks "Allow", and it needs an extension change.

## Evidence

- `cookies` and `capture` runs against a host outside the list now stop with `site_not_allowed`
  before reading anything (tests with fake sources, never a real browser, for each of the
  three methods).
- The pattern checks moved from `webtools` into core unchanged: the old tests pass against the
  moved code.
- Rejected: one more key in each site of the config (`allow: true`): it would put the answer in
  as many places as there are sites and `ssoxy web` has none; and reading `allow` in the
  extension (a store review for every change to the list).

## Consequences

- `ssoxy run` on a site whose host was never listed stops with an error that says the one command
  to fix it. A user with sites in the config adds each host once.
- Anything that wrote `webtools.allow` writes `allow`; the loader warns and names the new key.
