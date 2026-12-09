# Contributing to ssoxy

Bug reports and pull requests are welcome. For a security problem, follow
[Reporting a vulnerability](SECURITY.md#reporting-a-vulnerability) instead of opening an issue.

ssoxy is before 1.0: a change may break the CLI, the config file or a recipe when that makes the
design better. Say so in the pull request.

## Build and test

The toolchain and tasks are in `mise.toml`. Install [mise](https://mise.jdx.dev), then:

```sh
mise run check   # fmt, clippy and tests
mise run build   # release binary
```

The end-to-end tests run the real binary against a fake upstream server. The browser-backed methods
launch a real browser on a throwaway profile to reach that server, so those tests run only when
`SSOXY_REQUIRE_BROWSER` is set (CI sets it). `mise run check` starts no browser, and no test ever
reads your real session: `mise run test` sets `SSOXY_NO_OPEN`, `SSOXY_HOME`, `SSOXY_CONFIG` and the
other variables in `mise.toml` so that nothing opens in your browser and nothing reaches your
extension or your folders.

Two files are generated from the code, and a test fails when either is stale:

| File | Regenerate with |
|------|-----------------|
| `schema/config.schema.json` | `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-core schema` |
| `site/src/content/docs/reference/cli.mdx` | `SSOXY_WRITE_CLI_REFERENCE=1 cargo test -p ssoxy cli_reference` |

## End-to-end suites

These run apart from `mise run check`, because they need a desktop, a VM or containers:

```sh
mise run e2e                 # the capture method, in a Windows VM (macOS runs on CI)
mise run e2e:wayland gnome   # the same tests in a GNOME (or kde) Wayland desktop container
mise run e2e:sso             # MCP servers through ssoxy behind SSO, in Docker containers
```

The capture method drives a real Chrome and injects keystrokes, so its tests never run against your
own browser. A hosted Windows runner won't deliver the keystrokes to a launched window, so the
Windows cases run in a disposable VM on an Ubuntu runner with KVM; the normal CI only compiles and
lints the harness. On macOS the same cases run on a hosted macOS runner, whose image already grants
Accessibility to the runner. On Linux they run, with two Linux-only ones, in Wayland desktop
containers: a headless GNOME Shell and linuxserver.io's KDE webtop, through Docker (in WSL on
Windows) and on an Ubuntu runner.

[docs/e2e-tests.md](docs/e2e-tests.md) has how each suite works, the cases, and how to add one.

## Documentation

- User docs live in [`site/`](site), an [Astro Starlight](https://starlight.astro.build) site
  published at <https://ssoxy.felipecrs.com>. Pages are Markdown in `site/src/content/docs/`, and
  the sidebar follows its folders.
- Design decisions are ADRs in [`docs/adr/`](docs/adr). Add one for a decision a later contributor
  would otherwise question, with the measurements behind it.
- The README is a short pitch. Put details on the site and link them.

To preview the site, from `site/`:

```sh
mise install node pnpm
pnpm install
pnpm dev
```

`pnpm build` builds it and fails on a broken internal link.

## Pull requests

CI runs on every pull request. Master's ruleset requires one check, `required-checks-passed`, which
passes only when every job the pull request ran did. The end-to-end suites run only when the
pull request changes what they test (the `changes` job in `.github/workflows/ci.yaml`).

Leave the extension's `version` in `manifest.json` at `0.0.1`. A release gives it the version of
the tag that last changed `crates/extension/extension`.

## Releases

A maintainer pushes a `vX.Y.Z` tag on a master commit whose CI run passed. The release workflow
builds every target, signs a [packslip](https://packslip.dev) for mise, attaches build-provenance
attestations and `SHA256SUMS`, and sends the extension to the Chrome Web Store and Edge Add-ons when
the release changed it. [docs/web-store.md](docs/web-store.md) has the store listings and how
publishing works. It also updates the Homebrew tap once the tap exists
([packaging/README.md](packaging/README.md)).
