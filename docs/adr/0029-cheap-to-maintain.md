# ADR 0029: Keep ssoxy cheap to maintain

Status: accepted (2026-12-09). Builds on ADR 0025 and ADR 0027, which pick the methods and the
default. Comes from [#185](https://github.com/felipecrs/ssoxy/issues/185). [ADR 0036](0036-extension-protocol-v2.md)
replaces "The binary and the extension update apart": messages have a `type`, `protocol` is read
and must match, and an extension that doesn't know a request answers `unsupported`. [ADR 0078](0078-the-binary-tells-the-extension-when-to-update.md)
adds the extension's version: its manifest version does say what it can do, since a release gives it the tag's.

## Context

ssoxy has one maintainer. Across the first 51 merged pull requests the files that changed most were
the web tools (`tools.rs`, `browser.rs`, `sites.rs`, `mcp.rs`), the docs and `ci.yaml`. Routine
upkeep, such as a site changing its page or a new store, should be a data change shipped in the next
release, and each part should have one job, so there is less to keep alive.

ADR 0025 says what each method does that no other does, and ADR 0027 makes `extension` the default.
Neither says how the three share the work of new features, which is where upkeep grows.

## Decision

### Data before code

Before adding code, check whether it can be a field in a site file (`crates/webtools/sites/`) or the
config file. Prefer removing to adding: a flag, option or code path with a better replacement, or
used by almost no one, goes. AGENTS.md and CONTRIBUTING.md say so.

`crates/webtools/tests/no_site_in_code.rs` enforces the first half. It reads the Rust source of
every crate and the extension's JavaScript, minus comments, `#[cfg(test)]` items and test-only files
(`tests.rs`, anything under `tests/`, a file a `#[cfg(test)] mod x;` declares), and fails when
a line names a site of the built-in catalog by id, name or host. When it first ran, only three kinds
of line passed: the catalog's own list of files (`BUILT_IN`), Google as Chrome's vendor and web
store (install folders, registry keys, the browser's name), and the `compare_prices` prompt, which
tells the agent how to treat Google Shopping offers. The first two are legitimate. The prompt is a
per-site rule in Rust, on the test's allow-list until the site format can say it.

### One job per method

| Method | Its job |
|---|---|
| `extension` | The default, for everyone who can add the extension. |
| `cookies` | Reads the browser's own cookie store with nothing installed. The only way to read Firefox. |
| `capture` | The fallback when neither works: an admin hasn't approved the extension and the cookie store can't be read (Chrome and Edge 127 and later on Windows). |

`capture` is mostly complete and stays supported, but it isn't the priority, and it takes the
keyboard and the most test machinery (three end-to-end suites). So a new feature lands for
`extension` and `cookies` first. When it is easy to do for `capture` too, do it at the same time.
When it is costly, it comes to `capture` later or never, so the effort goes where most users are.

### The binary and the extension update apart

The extension is JavaScript with its own release and store review, and users upgrade the binary
when they like (ADR 0002), so either may be newer. When ADR 0028 was written the store still held
0.4.0, which sends nothing first, and ssoxy kept serving it. The contract:

- The extension only answers. The binary sends each request (`{url}` for cookies, `{url, read}` for
  a page, `{act}` for a step of an action), so the one direction that can break is a newer binary
  asking an older extension. An older binary never meets a request it doesn't know.
- So a change to the messages is additive: a new field or a new kind of request, never a changed
  meaning. An extension ignores fields it doesn't know. One that gets a request kind it doesn't
  know answers a confusing error (it reads the `url` it wasn't sent), which is why a new kind
  needs the check below.
- The extension's first message is `{browser, protocol}`. `browser` is ADR 0028's. `protocol` is a
  number, 1 now, that the extension raises when a new kind of request needs an extension that has
  it. A missing `protocol` counts as 0: the extensions released before protocol 1 (0.4.0 and every
  release up to it) announce none, and the host keeps serving them only the request kinds they
  already handle. Those kinds (cookies, page reads, action steps) need protocol 0 and still go to
  every extension.
- A feature that needs protocol N above 0 tells the host, and the host answers a request for it
  with "update the extension" instead of forwarding it, when the extension's protocol (0 if it
  announced none) is below N. Nothing needs more than 0 yet, so nothing checks it: the first
  feature that does adds the check to `host.rs`. The announcement ships first because it is the
  part that waits for a store review.
- The manifest's `version` is the release tag's (docs/web-store.md), which says nothing about what
  the extension can do, and is `0.0.1` in a development build. So the check compares `protocol`.

### Not merged: the capture workflows

The end-to-end workflows for the capture method (`e2e-windows-vm.yml`, `e2e-macos.yml`,
`e2e-wayland.yml`) stay three files. `ci.yaml`'s `changes` job runs each suite only when the pull
request touches what it tests, and lists the suite's own workflow file among those paths. One merged
file would make an edit for one OS run all three suites, the Windows VM among them (about 21 minutes,
and a 7 GB image), and a suite could no longer be started alone with `gh workflow run <file>` unless
the merged file took an input for each. They share only a checkout and `mise-action`.

## Consequences

- A contributor who finds a quirk of one site writes it in the site's file. If the format can't say
  it, extending the format comes before special-casing the site in Rust.
- A feature is weighed per method. A pull request that adds one for `extension` and `cookies` only
  says so, and doesn't owe `capture` a port.
- The next extension release announces `protocol`, so later releases can rely on it. Extensions
  released before it count as protocol 0, and a feature that needs more says so to their users.
