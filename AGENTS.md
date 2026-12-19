# AGENTS.md

Rules for coding agents working in this repository. [CONTRIBUTING.md](CONTRIBUTING.md) has the
build, test and release details for everyone.

## Commands

- `mise run check` runs fmt, clippy and the tests. Run it before you commit.
- `mise run fmt:fix` formats.
- Regenerate what a test reports as stale: `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-core schema`
  for `schema/config.schema.json`, `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-webtools schema` for
  `schema/catalog-entry.schema.json` (the docs build publishes both at `/schema/v0/`),
  `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-tui vendored` for the dashboard's copy of the config
  schema (ADR 0086),
  `SSOXY_WRITE_CLI_REFERENCE=1 cargo test -p ssoxy cli_reference`
  for the site's CLI reference, `SSOXY_WRITE_CATALOG=1 cargo test -p ssoxy-webtools catalog` for the
  site catalog page, `SSOXY_WRITE_SKILLS=1 cargo test -p ssoxy-webtools skills vendored` for the copies of the docs pages in
  `skills/ssoxy-connect/references/` (`skills/` is what `ssoxy web mcp` serves as a skill) and for
  `crates/webtools/vendored/` (ADR 0086),
  `SSOXY_WRITE_OVERLAY=1 cargo test -p ssoxy-overlay --test golden` for the overlay's golden images
  in `crates/overlay/tests/golden/` (look at them after: they are the card as drawn).
- The docs site: `cd site && mise install node pnpm && pnpm install && pnpm build`. The build fails
  on a broken internal link and on a Mermaid diagram that does not parse.

## Never touch the user's desktop or session

- `ssoxy web catalog check`, like every `ssoxy web` command, loads real sites in the user's own browser:
  leave it to them. The tests run each site's case against pages saved from it.
- Set `SSOXY_NO_OPEN=1` for every ssoxy binary or test you run. Without it, ssoxy opens login pages
  in the user's browser. `mise run test` sets it, with its own `SSOXY_HOME`, `SSOXY_CONFIG` and
  extension endpoint.
- Never start the dashboard (`ssoxy` with no command at a terminal, `ssoxy tui`, `crates/tui`'s
  `run`): it takes the terminal. Its tests draw it into a buffer. It must keep refusing without a
  terminal on stdin and stdout, so that an agent that runs ssoxy through pipes gets no screen to
  drive (a pseudo-terminal it controls could, as it could run `ssoxy allow add`: ADR 0051).
- Don't run anything that opens a window, a dialog or a browser tab on the user's desktop. Pass
  `--ask never --notify never` when you must run ssoxy by hand.
- Never run the capture method's end-to-end tests outside CI or the VM and containers that
  `mise run e2e` and `mise run e2e:wayland` start: they take the keyboard.

## Design rules

- Core code stays generic: no code path for one website. Site behavior is data, such as the site
  definitions in `crates/webtools/catalog/`, in a format users can write too.
  `crates/webtools/tests/no_site_in_code.rs` fails when shipped code names a built-in site.
- Before adding code, check whether it can be a field in a site file or the config file. Prefer
  removing to adding: a flag, option or code path with a better replacement goes.
- Each method has one job (ADR 0029). `extension` is the default. `cookies` reads the browser's own
  cookie store and is the only way to read Firefox. `capture` is the fallback when neither works,
  mostly complete and not the priority: a feature lands for `extension` and `cookies` first, and
  for `capture` at the same time only when that is easy.
- Keep the extension small. Every change to it waits for a store review, so decisions and site
  logic live in the binary and the site files, and the extension runs a few steps (read cookies,
  read a page, run an action). A new binary must work with the extension users already have (ADR
  0029, "The binary and the extension update apart").
- The main browser extension (`crates/extension/extension`) never gets the `debugger` permission
  and declares no content scripts. A company's IT review must be able to approve it.
- Cookie values never go to disk, logs, error messages or the child command, and never to the
  dashboard's screen. What the dashboard shows from a file goes through `crates/tui/src/fmt.rs`
  (control characters escaped) and, from the log, `data::scrub`; it never draws a site's `env` or
  the arguments of its `command`. It writes the config file and the allow list only through `crates/tui/src/edit.rs`, which calls the
  functions of the commands, and a browser's registration only by running `ssoxy setup` and
  `ssoxy uninstall` as a child after a question.
- ssoxy is before 1.0: prefer the better design over compatibility. No migrations are owed.
- A decision a later contributor would question gets an ADR in `docs/adr/`, with its evidence.

## Output contract

ADR 0038 sets it; [For agents](site/src/content/docs/reference/for-agents.md) says it to users.

- A command that prints data takes `--json` (`ssoxy_core::output::Json`) and prints
  `{"ok", "data" | "error", "warnings"}` through `output::emit`, with `data` the MCP tool's
  `structuredContent`. Only `--json` picks it. Text goes to stdout, messages for a person to stderr.
- Exit codes are classes: 0, 1 (partial, `needs_user`, `site_not_allowed`, `declined`), 2 (usage),
  70 (ssoxy failed). A new failure is a `Failure` with one of the `ssoxy_core::code::Code`s; a new
  code needs a row in `web/errors.md`, and a test fails without it. Wrong arguments are
  `bail_usage!`.
- A check (captcha, sign-in, consent, subscription) is `needs_user` with a `reason`. Wait for the
  person where somebody can be asked, and otherwise stop. Never look for another way on your own.
- Names follow the table in ADR 0038 (`<list>_total`, `<list>_first`, `more`, `warnings`, `host`).
  A field may be added; none is removed or renamed without a new `CONTRACT`.
- A new command goes in `CONTRACTS` in `crates/ssoxy/src/schema.rs`, and one that prints an envelope
  gets a golden file: `SSOXY_WRITE_GOLDEN=1 cargo test` writes `crates/ssoxy/tests/golden/`.
- What ssoxy records for you goes to `log.jsonl` as an event (ADR 0042), never to a file of its own.
  A command that does more than read ssoxy's own state is logged by `crates/ssoxy/src/record.rs` (add
  its words there); a new event or field goes in the table of `site/src/content/docs/reference/log.md`.
  Never log a query, a search text, page content or a cookie, and give an address to
  `ssoxy_core::log::redact_url` first (ADR 0044).

## Docs

- User docs are pages in `site/src/content/docs/`; link between them with absolute paths
  (`/guides/cli-shims/`). Contributor docs stay in `docs/` and the root Markdown files.
- The install page lists only the ways to install that work today. `packaging/README.md` says what
  to add there when winget goes live.
- Examples call a tool by its own name and assume it is installed: no `mise x`, `npx` or `uvx`
  (ADR 0035: on Windows ssoxy starts `.exe`, `.cmd` and `.bat` files by name). A recipe says once
  how to install the tool globally, with mise suggested (`mise use -g github:grafana/mcp-grafana`,
  `@version` to pin) and a link to the project's own instructions. How a tool gets onto the `PATH`
  that ssoxy and MCP hosts see is explained once, in `guides/install-tools.md`: link it, don't
  repeat it.
- A tool tried through ssoxy is one file in `site/src/content/tools/`; the catalog page is built
  from those files and `pnpm build` fails on a missing field. Claim a tool is tested only when you
  ran it, and say with which version, on what date, and with which method.
- When you change behavior, update the page that describes it in the same pull request. The CLI
  reference updates from the code's doc comments.
- Leave `version` in `crates/extension/extension/manifest.json` at `0.0.1`: a release gives the
  extension its version from the tag (`docs/web-store.md`). A change that makes the binary rely on
  something an old extension ignores without a word (a field it drops) sets `MIN_EXTENSION`
  (`crates/extension/src/protocol.rs`) to the next minor, and nothing else does (CONTRIBUTING.md;
  ADR 0079).
