# Contributing to ssoxy

Bug reports and pull requests are welcome. For a security problem, follow
[Reporting a vulnerability](SECURITY.md#reporting-a-vulnerability) instead of opening an issue.

ssoxy is before 1.0: a change may break the CLI, the config file or a recipe when that makes the
design better. Say so in the pull request.

## Keep it cheap to maintain

ssoxy has one maintainer, so upkeep should cost as little code as possible
([ADR 0029](docs/adr/0029-cheap-to-maintain.md)):

- Before adding code, check whether it can be a field in a site file (`crates/webtools/catalog/`) or
  the config file. A site that changes its page is an edit to its `.jsonc` file, shipped in the next
  normal release. A test fails when shipped code names a built-in site.
- Prefer removing to adding. A flag, option or code path with a better replacement, or used by
  almost no one, goes. ssoxy is before 1.0, so nothing is owed a migration.
- Each method has one job. `extension` is the default. `cookies` reads the browser's own cookie
  store, and is the only way to read Firefox. `capture` is the fallback when neither works. It is
  mostly complete and not the priority: a feature lands for `extension` and `cookies` first, and
  for `capture` too only when that is easy.
- The extension stays a small set of steps (read cookies, read a page, run an action), since every
  change to it waits for a store review. Decisions and site logic belong in the binary and the site
  files.

## Build and test

The toolchain and tasks are in `mise.toml`. Install [mise](https://mise.jdx.dev), then:

```sh
mise run check          # fmt, clippy and tests
mise run build          # release binary
mise run install:local  # cargo install of this checkout; run it again after a git pull to update
```

The quiet fetch (`ssoxy web`, ADR 0058) links BoringSSL, which `btls-sys` builds from source: you
need CMake, a C++ compiler, `libclang`, Git, and NASM on Windows x86_64 (the CI runners have
them; `mise.toml` doesn't install them, and a NASM that is a shim fails: point `ASM_NASM` at the
real `nasm.exe`). On Windows ARM64 set `CMAKE_GENERATOR=Ninja`,
`CC=clang-cl`, `CXX=clang-cl` and `ASM=clang-cl` first, as the `build` job does. A debug build of
it takes a few minutes the first time.

`install:local` puts `ssoxy` in `~/.cargo/bin` (`%USERPROFILE%\.cargo\bin` on Windows), which has to
be on the `PATH` your browser and MCP host see. On Windows it first moves a running `ssoxy.exe`
aside as `ssoxy.old.exe`, which you can delete once the browser and the MCP host have closed. If it
stops with "Cannot create a file when that file already exists", the `ssoxy.old.exe` of an earlier
update is still running: close them, delete it, and run the task again. If the install itself fails,
`ssoxy.exe` is missing until the next run succeeds; rename `ssoxy.old.exe` back to bring it back.

The end-to-end tests run the real binary against a fake upstream server. The browser-backed methods
launch a real browser on a throwaway profile to reach that server, so those tests run only when
`SSOXY_REQUIRE_BROWSER` is set (CI sets it). `mise run check` starts no browser, and no test ever
reads your real session: `mise run test` sets `SSOXY_NO_OPEN`, `SSOXY_HOME`, `SSOXY_CONFIG` and the
other variables in `mise.toml` so that nothing opens in your browser and nothing reaches your
extension or your folders.

`mise run test` runs them with [cargo-nextest](https://nexte.st), which mise installs, and passes its
arguments on: `mise run test -- -p ssoxy-core config`. A test that fails fails the run. CI adds
`--profile ci` (`.config/nextest.toml`), which runs a failed test again, twice at most, before the job
fails, and lists the ones that then passed as flaky in the log
([ADR 0070](docs/adr/0070-retry-failed-tests-in-ci.md)). nextest runs no doctests, and the workspace has
none. `cargo test` still works for one test or crate, as the commands below use it.

The tests drive the binary with hooks a release doesn't have: `--seed-cookie` (a cookie in place of
a browser's), the hidden `probe` client and `SSOXY_ENDPOINT`. They are behind the `test-hooks`
cargo feature, which `cargo test` turns on for you. A build you run as a test client (the capture
e2e, the benchmarks, a manual try) is `cargo build -p ssoxy --features test-hooks`. Everything else
ssoxy writes is in one data folder that `SSOXY_HOME` moves, so a test points it at a temporary
folder.

Six kinds of file are generated from the code or the site files, and a test fails when one is stale:

| File | Regenerate with |
|------|-----------------|
| `schema/config.schema.json` | `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-core schema` |
| `schema/catalog-entry.schema.json` | `SSOXY_WRITE_SCHEMA=1 cargo test -p ssoxy-webtools schema` |
| `site/src/content/docs/reference/cli.mdx` | `SSOXY_WRITE_CLI_REFERENCE=1 cargo test -p ssoxy cli_reference` |
| `site/src/content/docs/web/catalog.md` | `SSOXY_WRITE_CATALOG=1 cargo test -p ssoxy-webtools catalog` |
| `crates/extension/extension/suffixes.js` | `node crates/extension/gen-suffixes.mjs`, after a `psl` update (the extension's copy of the Public Suffix List; the `scopes` test needs node) |
| `crates/overlay/tests/golden/*.png` | `SSOXY_WRITE_OVERLAY=1 cargo test -p ssoxy-overlay --test golden`, then look at the images: they are the overlay card as drawn, in pixels, with no window ([ADR 0057](docs/adr/0057-overlay.md)) |

`psl` is pinned exactly (`=x.y.z`, the same in core, webtools and extension), because its list is
bundled in the extension and a change to the list is an extension upload. Renovate updates it alone
once a month and never automerges it (`renovate.json`): in that PR run
`node crates/extension/gen-suffixes.mjs`, commit `suffixes.js`, and bump the three `Cargo.toml`
entries together if Renovate didn't. The licence of the list is MPL-2.0, and `deny.toml` has the
exception for `ssoxy-extension`.

## The dashboard

`ssoxy` with no command opens a terminal dashboard ([ADR 0051](docs/adr/0051-terminal-dashboard.md),
user page [The dashboard](site/src/content/docs/guides/dashboard.md)). It is the crate
`crates/tui`: `data.rs` builds a `Snapshot` from files, `state.rs` turns keys into changes,
`view.rs` and `theme.rs` draw, `edit.rs` writes, `fields.rs` reads the config's fields from its JSON
Schema, `keys.rs` holds the keys the help and the docs list, and `tabs/` has a module for each tab.

- **Never start it** while you work on it: it takes the terminal. `cargo test -p ssoxy-tui` draws
  every tab into a ratatui `TestBackend` and reads the screen text, presses keys on an `App` built
  over a temp folder, and tries the config writes on temp files. `crates/ssoxy/tests/tui.rs` runs the
  binary with piped stdio.
- To see frames, as text: `SSOXY_TUI_PREVIEW=frames.txt SSOXY_TUI_SIZE=100x24 cargo test -p ssoxy-tui preview`.
- To add a tab, add `tabs/<name>.rs` (its `Data` + `load`, `State` + `key`, `draw` and `KEYS`) and
  its arms in `tabs/mod.rs`; that file lists the four places. Describe its keys in `keys.rs` and run
  `SSOXY_WRITE_DASHBOARD_DOC=1 cargo test -p ssoxy-tui keys` after adding a `<!-- keys: Name -->` block to
  the docs page: a test fails when the page and the help differ. `view::tests` draws every tab in
  `Tab::ALL` at every size, so the new tab is covered by being listed.
- A tab shows only what went through `fmt::clean` (and, for a log line, `data::scrub`). Add a secret
  to the fixture of `view::tests::a_secret_in_the_log_or_the_config_never_reaches_the_screen` when
  the tab shows a new kind of value.

## Dependency updates

A release is held for three days before it can reach the repository, so a compromised or yanked
version has time to be caught. Renovate (`renovate.json`) works on Monday mornings (UTC), apart from psl
(monthly) and the e2e Windows VM's image (below), and waits by the release date its source gives:

| Dependency | Release date from | Waits three days |
|------------|-------------------|------------------|
| npm packages | the npm registry; `site/pnpm-workspace.yaml` makes pnpm refuse younger ones too | yes |
| crates | crates.io; `.cargo/config.toml` makes cargo refuse younger ones too | yes |
| GitHub Actions | the tag's date on GitHub | yes |
| mise tools (node, rust, zig, cargo-zigbuild, cargo-nextest, cargo-deny, mr-boxington) | nodejs.org, static.rust-lang.org, GitHub | yes |
| Docker Hub images and digests | the date a tag was last pushed | yes |
| Quay images (Argo CD, oauth2-proxy) | none: Renovate reads only tag names from Quay | no |
| GHCR image (the demo's vhs) | none that Renovate reads: its docker datasource documents dates for Docker Hub only | no |
| git dependencies | none | no, and none exist: `deny.toml` refuses git crates |

Renovate holds an update that has no date for ever, so a rule names a source that gives one and a
source without one gets its own rule with the reason. Add a rule when you add a dependency from a
new source. Vulnerability fixes skip the wait.

Renovate reads a file only through a manager. A pin that no built-in manager reads, such as a
constant in Rust code or an `npx` command in a template, needs a custom manager in `renovate.json`,
as the dockur image in `e2e/src/consts.rs` has. Run
`LOG_LEVEL=debug renovate --platform=local --dry-run=extract` at the repository root and search its
output for the pin: one that is not there never updates.
The dockur image updates on any day and merges itself, since the VM suite boots the new image before
the pull request can merge. Everything else waits for Monday (psl for the first of the month), and nothing but the lock file
maintenance and that image merges itself.

## Sites

Every built-in site has a `test` in its file (a sample query, and the fields a good answer has) and
a page saved from the site in `crates/webtools/tests/fixtures`, listed in
`crates/webtools/tests/site_cases.rs`. A test checks that the saved page meets the case. With
the site in your own browser, `ssoxy web catalog check <entry>` runs the case for real; add
`--write-status crates/webtools/catalog/status.json` to record how it went, and regenerate the
catalog page (above). CI never runs `check`: it needs a real browser and stores turn away its
runners ([ADR 0034](docs/adr/0034-site-checks.md)).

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
- Examples call a tool by its own name and assume it is installed: never `mise x`, `npx` or `uvx`.
  A recipe gives the install line once (mise suggested, for example
  `mise use -g github:grafana/mcp-grafana`) and links the project's own instructions; the guide
  `guides/install-tools.md` says how the tool gets onto the `PATH` that ssoxy and MCP hosts see.
- The [tested tools catalog](https://ssoxy.felipecrs.com/tools/) is built from one JSON file per
  tool in [`site/src/content/tools/`](site/src/content/tools). To add a tool, copy a file there and
  fill it in; `pnpm build` fails on a missing field, or on a `page` that names no page or heading of
  the site, but it doesn't check the `project` link. Say only what you ran: its version, the date,
  and the method.
- Design decisions are ADRs in [`docs/adr/`](docs/adr). Add one for a decision a later contributor
  would otherwise question, with the measurements behind it.
- The README is a short pitch. Put details on the site and link them.

To preview the site, from `site/`:

```sh
mise install node pnpm
pnpm install
pnpm dev
```

`pnpm build` builds it and fails on a broken internal link and on a Mermaid diagram that does not parse.

## Pull requests

CI runs on every pull request. Master's ruleset requires one check, `required-checks-passed`, which
passes only when every job the pull request ran did. The end-to-end suites run only when the
pull request changes what they test (the `changes` job in `.github/workflows/ci.yaml`).

Leave the extension's `version` in `manifest.json` at `0.0.1`. A release gives it the version of
the tag that last changed `crates/extension/extension`.

A pull request that makes ssoxy rely on something in the extension that an older extension ignores
without a word (a field of a request that it drops) sets `MIN_EXTENSION` in
`crates/extension/src/protocol.rs` to the version of the release that will carry that change: the
next minor, `0.N.0`. ssoxy then tells the extension, and says in `ssoxy setup` and the dashboard,
when it is older than that, as a note and never as a failure: after the release, users keep the old
extension for the days a store's review takes. Only such a pull request touches it. A new kind of
request doesn't: an older extension answers it `unsupported`, and ssoxy already says to update the
extension ([ADR 0036](docs/adr/0036-extension-protocol-v2.md)). Nor does a change that only fixes or
hardens the extension ([ADR 0079](docs/adr/0079-the-binary-tells-the-extension-when-to-update.md)).

## Releases

A maintainer pushes an annotated `vX.Y.Z` tag on a master commit, right after its merge: there is no
need to wait for master's CI run. The tag's message is the release's notes, which start with what a
user has to do: the [`release` skill](.claude/skills/release/SKILL.md) writes them, and the release
fails without a `## What you need to do` heading
([ADR 0089](docs/adr/0089-release-notes-are-the-tags-message.md)).

The release workflow's `tested` job waits for master's run of the tagged commit and fails the
release if the run fails; re-run the run's failed jobs, then the `tested` job. It also fails when
the run takes longer than the job's 150 minutes (the longest passing one in December 2026 took 127)
or does not exist yet when the tag is pushed; re-run the `tested` job. The workflow
builds every target, signs a [packslip](https://packslip.dev) for mise, attaches build-provenance
attestations and `SHA256SUMS`, and sends the extension to the Chrome Web Store and Edge Add-ons when
the release changed it. [docs/web-store.md](docs/web-store.md) has the store listings and how
publishing works. It also updates the Homebrew tap, [felipecrs/tap](https://github.com/felipecrs/tap),
and publishes the crates to crates.io, the packages to npm and the entry in the MCP Registry, each from
its own job with no token ([packaging/README.md](packaging/README.md) has the one-time setup).

The one thing to wait for before tagging is the extension. A release that would send it to the stores
waits for the other extension changes that are ready (below).

### Version numbers

Before 1.0, a release with a new feature or a breaking change is a minor bump (`0.N.0`). A patch
release (`0.N.P`) is only for fixes.

### The extension goes with a release, and each upload is a review

The `extension` job gives the extension the version of the first tag that contains its latest
change (`.github/extension-version.sh`). It sends it to the Chrome Web Store and Edge Add-ons
(`chrome-web-store` and `edge-add-ons`) only when no release of that version exists yet, which is
the release that changed it. A release that changes nothing in `crates/extension/extension` skips the
stores and says so in the job's notice. Every upload is a store review of days, so batch extension
changes into few releases:

1. List what this release would send:
   `git log --oneline "$(git describe --tags --abbrev=0 origin/master)"..origin/master -- crates/extension/extension`.
   Empty means the extension stays as it is.
2. When it isn't empty, hold the tag until the extension changes that are ready have merged, and
   look at what is open:
   `gh pr list --json number,title,files --jq '.[] | select(any(.files[]; .path | startswith("crates/extension/extension"))) | "\(.number) \(.title)"'`.
   A change that waits for a review can ride in the next release, and one that makes ssoxy rely on
   the extension (`MIN_EXTENSION`) goes out in the release it names.
3. Tag a version that is at least `MIN_EXTENSION`
   (`grep MIN_EXTENSION crates/extension/src/protocol.rs`). The extension is stamped with the
   version of the release that changed it, and no later release without an extension change stamps
   it again, so a lower tag would have users told to update to a version that no release carries.
   The version stamp (`.github/stamp-version.sh`, run by the `build` job) checks this, and fails the release when
   `MIN_EXTENSION` is newer than the extension's: delete the tag and push a higher one, or, when
   the extension change shipped in an earlier release, lower the constant in a pull request. It
   can't tell a constant that is too low or was never raised, which only means no note.
