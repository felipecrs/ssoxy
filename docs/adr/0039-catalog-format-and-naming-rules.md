# ADR 0039: One vocabulary for the catalog, recipes and config, and one naming rule

Status: accepted (2026-12-09). Part of the v0.11.0 breaking batch. Changes the file formats of
ADR 0017 (site files), ADR 0019 (recipes) and ADR 0034 (site checks), and the config keys of
ADR 0021 and ADR 0025. ADR 0041 keeps the config in JSONC.

## Context

An audit of the names a user writes (2026-12-09) found the same idea spelled several ways:

| Idea | In a catalog entry | In a recipe | In the config / CLI |
|---|---|---|---|
| wait until the page is ready | `wait` | `ready` | |
| one result per element | `items` | `each` | |
| pick by CSS | `select` | `css` | |
| pick from page data | `path`: `a.b[0].c` | `pointer`: `/a/b/0/c` | |
| a sign-in marker | `signin` | | `--sign-in` |
| a slug in a URL | `{query:ascii-slug}` | | |
| a prompt | `compare-prices` | | |
| turn a default off | | | `no-xhr-header: true`, `no-rewrite: true` |

Two ways to point at the same data meant two lookups to maintain and two to learn. A result
flattened its custom `fields` into the object that also holds `title`, `price` and `url`, so a
site that read a field called `url` replaced the result's own. The entries sat in a `sites`
folder and under a `sites` key, though an entry serves `run` as well as `ssoxy web`, and the
config nested the host list and the language under `webtools`.

Before 1.0 there is nothing to migrate (AGENTS.md), and v0.11.0 is the last cheap chance.

## Decision

**One vocabulary** for entries and recipes:

| Word | Meaning |
|---|---|
| `css` | a CSS selector |
| `ready` | a CSS selector that matches once the page is loaded |
| `each` | one result per match |
| `pointer` | a JSON Pointer, RFC 6901 |

A plain string rule reads as a pointer when it starts with `/` (or is empty, the whole value) and
as CSS otherwise. The lookup is RFC 6901 with one extension, kept from the old dotted path: a key
looked up on an array takes the first element that has it, because the page data of the shops in
the catalog nests under lists of one. `{/a/b}` in a template reads the same way. Dotted paths go.

**Names in results.** `list_price` is `card_price` and `original_price` is `was_price`: each says
what price it is and neither reads like the other. A site's custom fields sit under `fields` in
each result and never collide with `title`, `price` or `url`.

**One naming rule, written once:** keys of the config file are kebab-case, because each is also
the flag of the same name (`--capture-timeout`). Everything else is snake_case: catalog and recipe
keys, enum values, MCP tool and prompt names, template placeholders, result keys.
`signin` is `sign_in`, `{query:ascii-slug}` is `{query:ascii_slug}`, `compare-prices` is
`compare_prices`. A positive name beats a negative one: `no-xhr-header: true` is
`xhr-header: false` and `no-rewrite: true` is `rewrite: false` (the flags keep their `--no-` form,
which is how a boolean flag turns off). The options of the capture method nest in a `capture`
object (`attach`, `launch`, `url`, `timeout`, `user-data-dir`) instead of living next to every
other key of a site; `--timeout` is `--capture-timeout` so the flag says whose timeout it is.

**One id rule** for a catalog entry and a config site: lowercase letters, digits, `-` and `_`,
starting with a letter or digit, at most 64 characters, not starting with `ssoxy` (the prefix
the shims reserve). It is one function, `settings::check_id`, which the catalog loader calls; the config loader and the
shims call `check_site_name`, which is `check_id` plus the one name a site can't have, `config`
(`ssoxy mcp config` is a command).

**Where the files are.** The user's entries live in `catalog/` next to `config.jsonc`
(`crates/webtools/catalog/` for the built-in ones). The top-level key of a file is `entries`, not
`sites`. `webtools.allow` is the top-level `allow` and `webtools.lang` the top-level `lang`
(ADR 0040); `SSOXY_WEBTOOLS_DUMP` is `SSOXY_WEB_DUMP`; the docs live at `/web/…`, not `/web-tools/…`.

**Schemas.** Config and entries each have a JSON Schema, generated from the Rust types and checked
by a test (as `schema/config.schema.json` already was). They are published with the docs at
`https://ssoxy.felipecrs.com/schema/v0/config.json` and `…/catalog-entry.json`; `v0` changes
only when 1.0 breaks a file. Every built-in file starts with `"$schema"`.

**Unknown keys** in a config file, a catalog entry or a recipe are ignored with a warning, and the
warning names the new key when the unknown one is a renamed key. A key a newer ssoxy adds does not
stop an older one from reading the file, and a typo shows up the first time the file loads.

## Evidence

- The catalog's 21 files and the recipes' tests all load with the one vocabulary, and the
  saved-page tests, which read real pages of the shops, give the same results as before (the
  tests only changed for the renamed keys).
- Every old key has a loader test that checks the warning and the hint that names the new key.
- `crates/webtools/tests/no_site_in_code.rs` still passes: nothing in the new code names a site.

## Consequences

- Every entry, recipe and config a user wrote before 0.11.0 stops working in the places named
  above. The loader's warning says which key to rename. The release notes list each as `Breaking:`
  with the old and the new name.
- Docs and the schemas show one set of words. A reader who knows recipes reads entries.
- Rejected: keeping dotted paths next to pointers (two lookups for one job), keeping `deny_unknown_fields`
  (a typo is caught, but so is every key a newer version adds), `serde(flatten)` for custom fields
  (the collision above, and it breaks the generated schema).
