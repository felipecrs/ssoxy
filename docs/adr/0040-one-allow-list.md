# ADR 0040: One allow list answers "may this site use my session"

Status: accepted (2026-12-09). Under the extension, the click now gates the session and a page of a site not allowed there loads first with none ([ADR 0066](0066-anonymous-first-under-the-extension.md)). Part of the v0.11.0 breaking batch. Replaces `webtools.allow`
(ADR 0017) and the unlisted `run` of ADR 0021; narrows what ADR 0030 says about `allow`.

## Context

Until 0.11 four places decided whether a site could use the user's session, and they disagreed:

| Command, method | What let a site in |
|---|---|
| `ssoxy web`, own browser | the catalog's `session` hosts and `webtools.allow` |
| `ssoxy web`, `extension` | the extension's per-site permission (ADR 0030, 0033) |
| `ssoxy run`, `mcp`, `request`, `cookies` | nothing: the site's presence in `sites` (config) or the command line |
| `ssoxy run`, `capture` | the same, plus a copied request |

A `run` with `--method cookies` read the user's cookies for whatever host its URL named, on the
strength of the command alone, while the same host in `ssoxy web` needed `webtools.allow`. A user
who allowed a host for `web` could not tell whether `run` would use it.

## Decision

A top-level `allow` in `config.jsonc` lists the hosts that may use the user's session: the same
patterns `webtools.allow` took (a host, `*.domain`, `*`; a public suffix, an IP wildcard, a port
or a capital letter is refused). `run`, `mcp` (which runs a tool the same way, or serves it over HTTP with `--port`), `request` and
`cookies` read it for every method, before ssoxy reads a cookie or copies a session. A host
that is not in it fails with `site_not_allowed`, whose hint says what is missing: ssoxy's list
(`ssoxy allow add <host>`) or the extension's permission for the site (the popup).
In the output contract ([ADR 0038](0038-one-output-contract.md)) it is the code `site_not_allowed`, with the `host` and
a `user` hint, for every command: it is the user's to fix, so a command exits `1`, as for a sign-in, and `ssoxy request`,
which prints no envelope, exits `1` with the message on stderr. `ssoxy setup` reports a configured site outside the list as
missing: with `--json`, `ok` is `false` and `data.missing` names `ssoxy allow add <host>`.

- The extension keeps its per-site permission, which the browser grants from a click and the user
  can revoke in the browser. `allow` does not replace it and the extension does not read it: the
  extension is small and every change waits for a store review (AGENTS.md). With the extension
  both must hold, except for the pages `ssoxy web` loads in the user's browser (below).
- `ssoxy allow add|remove|list <host>...` edits the list through the same JSONC editor as `shim
  add`, keeping comments. "Always allow" in `ssoxy web` writes the same list.
- A catalog entry's `session` hosts and `session_paths` say which hosts the entry uses and on
  which paths a page may carry a session; they never say whose session ssoxy may read. In
  ssoxy's own browser (`cookies` and `capture`), `ssoxy web` copies the user's cookies for a host
  only when `allow` names it, whatever an entry claims: a built-in entry, a file in `catalog/`,
  or one an agent added with `ssoxy web catalog add` all get the same answer. A catalog host not
  in `allow` loads in a private browser context without cookies, and a page that needs the session
  (a sign-in or consent page) fails with `site_not_allowed`, its hint naming `ssoxy allow add`;
  the user's answer to the question `ssoxy web` asks (**Allow once**, **Always allow**, which
  writes `allow`) is the only other way in. `run`, `mcp`, `request` and `cookies` read only `allow`, because
  they have no catalog entry: a site in the config's `sites` needs its host in `allow` too.
- Seeded cookies (`--seed-cookie`) read no session, so they need no entry.
- An action's `origins` are a recipe's claim, like an entry's `session`: they say where the
  action acts, not whose session ssoxy may read. In ssoxy's own browser, an action's list
  (`list_actions`, `actions check`, a plan) reads before the user has said anything, so it copies
  the session only for an origin in `allow`; otherwise the list loads in a private context, and the
  answer says `ssoxy allow add <host>` lets it. The run is the exception, as ADR 0019 already has
  it: the plan the user confirms names the sites the action acts on, so their yes counts as
  allowing them for that run, as **Allow once** does for a page. At a sign-in the run copies the
  session for its origins, and the host isn't added to `allow`. Under the extension the
  extension's permission decides, for lists and runs alike.
- `allow` is read when a command starts. A running `run` or `mcp` keeps the session it was
  started with until it restarts, and `ssoxy web mcp` reads it at start and adds what the user
  answers **Always allow** to.

### Accepted: `ssoxy web` with the extension does not read `allow`

`ssoxy web` with the extension loads pages in the user's browser behind the extension's
per-site permission (ADR 0030). That permission is a gate only the user can open: the browser
grants it from a click in the extension's popup, and no agent, tool or command can set it. So
agent-proofness holds there without `allow`, and requiring `allow` as well would make the user
answer for the same site twice (and break the flow of ADR 0033). We accept that this one path
has the extension's permission as its only gate, with `limits` still narrowing what may be done
with the session, and the docs say so. What ssoxy requests itself (`download`) or loads in a
browser of its own (`screenshot`, `web.render`) reads `allow` under the extension too.

Decided in [#225](https://github.com/felipecrs/ssoxy/issues/225) (2026-12-30): `web` does not
also require `allow`, since that would mean two prompts for one site. Reopen it to change that;
the way would be to let the extension's sync (`site:<origin>` keys, which are the extension's)
write into `allow` when the user clicks "Allow", which needs an extension change.

### What an agent can do to `allow`

An agent with a shell can run `ssoxy allow add <host>`, as it can edit any file of the user's
that its account can write; no command ssoxy runs can stop that. What it does not get is a way
through the MCP tools: they never write `allow`, and only the user's answer to the question
`ssoxy web` asks in their MCP host does. SECURITY.md says so.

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
