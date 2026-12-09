# AGENTS.md

Rules for coding agents working in this repository. [CONTRIBUTING.md](CONTRIBUTING.md) has the
build, test and release details for everyone.

## Commands

- `mise run check` runs fmt, clippy and the tests. Run it before you commit.
- `mise run fmt:fix` formats.
- Regenerate what a test reports as stale: `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-core schema`
  for `schema/config.schema.json`, `SSOXY_WRITE_CLI_REFERENCE=1 cargo test -p ssoxy cli_reference`
  for the site's CLI reference.
- The docs site: `cd site && mise install node pnpm && pnpm install && pnpm build`. The build fails
  on a broken internal link.

## Never touch the user's desktop or session

- Set `SSOXY_NO_OPEN=1` for every ssoxy binary or test you run. Without it, ssoxy opens login pages
  in the user's browser. `mise run test` sets it, with its own `SSOXY_HOME`, `SSOXY_CONFIG` and
  extension endpoint.
- Don't run anything that opens a window, a dialog or a browser tab on the user's desktop. Pass
  `--ask never --notify never` when you must run ssoxy by hand.
- Never run the capture method's end-to-end tests outside CI or the VM and containers that
  `mise run e2e` and `mise run e2e:wayland` start: they take the keyboard.

## Design rules

- Core code stays generic: no code path for one website. Site behavior is data, such as the site
  definitions in `crates/webtools/sites/`, in a format users can write too.
- The main browser extension (`crates/extension/extension`) never gets the `debugger` permission
  and declares no content scripts. A company's IT review must be able to approve it.
- Cookie values never go to disk, logs, error messages or the child command.
- ssoxy is before 1.0: prefer the better design over compatibility. No migrations are owed.
- A decision a later contributor would question gets an ADR in `docs/adr/`, with its evidence.

## Docs

- User docs are pages in `site/src/content/docs/`; link between them with absolute paths
  (`/guides/cli-shims/`). Contributor docs stay in `docs/` and the root Markdown files.
- The install page lists only the ways to install that work today. `packaging/README.md` says what
  to add there when Homebrew or winget goes live.
- Recipes and examples start tools with `mise x`, never `npx` or `uvx`: on Windows ssoxy starts
  only `.exe` files by name.
- When you change behavior, update the page that describes it in the same pull request. The CLI
  reference updates from the code's doc comments.
- Leave `version` in `crates/extension/extension/manifest.json` at `0.0.1`: a release gives the
  extension its version from the tag (`docs/web-store.md`).
