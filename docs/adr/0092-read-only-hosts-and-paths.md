# ADR 0092: `limits` makes a host read-only or scoped to paths

Status: accepted (2026-12-27). Adds to [ADR 0040](0040-one-allow-list.md) (`allow`).

## Context

Allowing a host gives every client of ssoxy the user's whole access to it: the proxy attaches the
cookies to any method and any path. An agent that follows injected text can delete whatever the
user can delete. `allow` answers which sites get the session, and nothing about what it does there.

Read from the code on 2026-12-27:

- `run`, the shims, `mcp`, `mcp --port` and `request` send the session through one loopback proxy,
  and the API tools of `ssoxy web` run `ssoxy request`. The proxy sends a client's request from one
  place (`proxy::handle`). Its two other sends are its own: a CSRF token's `GET` and Grafana's
  token rotation.
- The proxy's HTTP client follows no redirect, so a client that follows one sends a new request,
  which is checked like the first.
- Every method (`extension`, `cookies`, `capture`) reads the session and replays it through that
  proxy, so one check covers all three.
- `ssoxy web` loads pages in a browser, where the site's own scripts send what they like.
- The URL the proxy sends is parsed first, which resolves `..` and `%2e%2e`. It leaves `%2F`,
  `%5C` and `..;`, which some servers decode and then resolve.

## Decision

A top-level `limits` key in the config file, by host:

```jsonc
"limits": {
  "*": { "read-only": true },
  "grafana.example.com": { "read-only": true, "post": ["/api/ds/query"] },
  "gitlab.example.com": { "read-only": true, "paths": ["/api/v4/projects/*"] }
}
```

- `read-only` lets `GET` and `HEAD` through. `paths` names the only paths that get the session,
  apart from a `POST` to a `post` path. `post` names paths a read-only host also takes a `POST` on,
  because many reads are one: an MCP server's [streamable HTTP endpoint](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports#streamable-http)
  takes every message as a `POST`, and so does
  [Grafana's data source query API](https://grafana.com/docs/grafana/latest/developer-resources/api-reference/http-api/api-legacy/data_source/#query-a-data-source).
- One entry counts for a host: its own, else the closest `*.domain`, else `*`. It only narrows:
  the host must be in `allow` as before.
- No command writes it. `ssoxy allow add`, **Always allow** and the dashboard edit `allow` alone,
  so being allowed to run those lifts no limit. A shell that can set `SSOXY_CONFIG` or edit the
  file can.
- What a page fetches for ssoxy, a site file's `page_request` or `linked` file and a probe's
  `request`, is not asked for on a host with `paths`: ssoxy can't check the address first.
- A key ssoxy doesn't know inside an entry is an error, unlike elsewhere in the file: skipping it
  would skip a restriction.
- A path with a `..` behind an encoding (`%2F`, `%5C`, a double encoding, `..;`) is refused where
  `paths` or `post` decide.
- A narrowed host refuses the headers that rename a method or a path (`X-HTTP-Method-Override` and
  its kin, `X-Original-URL`, `X-Rewrite-URL`), and a read-only one a `POST` that carries `_method`.
  A multipart body that so much as spells it is refused: servers disagree on how a part is named.
- The binary enforces it, not the extension. The proxy checks each request that carries the
  session. `ssoxy web` checks a page load as a `GET`, before it and again where the tab ended,
  and runs no action on a narrowed host, since it can't check what a click sends.
- ssoxy opens a login page by itself, or has a site renew its session by loading it, only where the
  limit lets a `GET` through: the browser sends the session with that load. A click on **Open** on
  the sign-in page or card is the user's own, and opens it either way.
- A refusal is HTTP 403 with `not_permitted` (ADR 0038), exit 1.

## Alternatives

- **Objects in `allow`** (`{"host": "a.example.com", "read-only": true}`). An older ssoxy that
  shares the file would refuse it, which is safer than skipping `limits`. But `allow add`,
  `allow remove`, the dashboard and `allow list` would each have to merge two shapes of entry,
  and under the extension `ssoxy web` doesn't read `allow` (ADR 0040), where a limit must still
  hold.
- **A list of methods per host.** More to write, and no use found beyond read-only and `post`.
- **Telling a GraphQL query from a mutation by its body.** A parser per protocol in core, and it
  says nothing about the next API.

## Consequences

- An older ssoxy sharing the file skips `limits` with a warning and enforces nothing.
- Read-only trusts the server to change nothing on `GET`. A link that logs out or unsubscribes is
  a `GET`.
- A `post` path lets through whatever a `POST` there does: a GraphQL mutation, SQL that a data
  source runs, every tool of an MCP server.
- The pages of `ssoxy web` run the site's scripts, which may send any request with the session.
  A redirect may also send a `GET` outside `paths` before the page is refused.
- What can edit the config file, point `SSOXY_CONFIG` at another, or read the browser's cookie
  store is not held by any of this (SECURITY.md).
