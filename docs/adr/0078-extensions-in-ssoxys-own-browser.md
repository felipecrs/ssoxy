# ADR 0078: Extensions in ssoxy's own browser

Status: accepted (2026-12-17). Option C of [#353](https://github.com/felipecrs/ssoxy/issues/353).
Builds on [ADR 0056](0056-own-browser-lab-and-leaks.md) (the own browser on a throwaway profile),
[ADR 0068](0068-the-browser-that-loads-the-pages-is-not-the-one-the-session-is-in.md) (which browser
loads the pages) and [ADR 0038](0038-one-output-contract.md) (`warnings`).

## Context

ssoxy's own browser is whichever Chromium browser the user has, started without a window on an empty
profile. It has no ad blocker and no cookie-banner handler, so what the agent reads carries both.
The user's own browser has them, and `extension` loads the pages there. The pages that load in
ssoxy's own browser (`cookies`, `capture`, `render`, `screenshot`) get nothing.

## Decision

**`web.extensions` is a list of unpacked extension folders that ssoxy loads into its own browser
each time it starts, before the first page.** The user puts the folder there; ssoxy downloads and
updates nothing, and loads nothing that is not listed. Only a browser ssoxy starts: the user's own
browser under `extension` keeps the extensions it has and gets none from this list. `screenshot`
under `extension` starts one of ssoxy's own (ADR 0069), though, with the session the extension hands
over for the sites the user allowed, and the list runs in it.

- **The way in is the pipe, not `--load-extension`.** Branded Chrome 137 and later ignore
  `--load-extension` ([Chrome team's notice](https://groups.google.com/a/chromium.org/g/chromium-extensions/c/1-g8EFx2BBY)).
  `--enable-unsafe-extension-debugging` with the DevTools pipe ssoxy already uses, then the DevTools
  command `Extensions.loadUnpacked`, is what [Puppeteer's `enableExtensions`](https://pptr.dev/guides/chrome-extensions)
  does, and how ssoxy's own tests already load its extension: in Chrome on each run, and in Edge,
  Brave and Chromium in the weekly e2e-store job (`crates/extension/tests/brands.rs`). Neither
  covers `enableInIncognito` or `web.extensions`. The committed tests run `web.extensions`, with
  `enableInIncognito` on, in Chrome only. The flag is added only when a listed folder passed the
  checks, so a browser that loads nothing starts as it did.
- **`enableInIncognito` is on.** A host outside `allow` loads in a private browser context
  (`Target.createBrowserContext`, ADR 0040), which is where an agent's pages mostly load. An
  unpacked extension is off in a private context unless it is allowed there (Chrome 159.0.8154.107,
  a manual run of the fixture of `tests/browser.rs` with the parameter taken out: its content script
  wrote its line into a page in the profile's own context and not into one in a private context,
  until `loadUnpacked` got `"enableInIncognito": true`, a parameter of the
  [protocol](https://github.com/ChromeDevTools/devtools-protocol/blob/master/pdl/domains/Extensions.pdl)).
  No committed test asserts the absence. The committed test of the private context fails if the
  parameter goes, as that run did. Without the parameter the list would act on the pages of the
  hosts the user allowed and on none of the rest.
- **A folder that can't be loaded is a warning, never a failure.** A list of several extensions
  must not take every page down because one folder moved, or because the browser refuses a
  Manifest V2 extension, or a policy blocks extensions. The answer's `warnings` name the folder as
  the user wrote it and say why, once each time the browser starts, and the page loads without it.
  A browser that stops answering ends the loading at that folder, which says how many were not
  tried: `own()` holds the browser's lock while it loads, so each further call that waited out its
  30 seconds would hold every page up as long again. That warning says only what ssoxy knows. A
  timeout is "may not have loaded": a slow load may still finish after ssoxy stopped waiting
  (nothing the tests ran was slow enough to show it, so it is a possibility, not an observation),
  and the warning claims nothing of the page, because a browser that hangs fails the call itself. A
  browser that closed the connection, and one that said a policy disallows remote debugging, have
  their own words. "Before the first page" means the browser accepted the extension, not that it
  finished starting: a large one may not have acted on the first page. What the warnings say is
  ssoxy's own words: a browser's refusal can name a file inside the extension (`Could not load
  file '…'`), and the contents of an extension, its file names included, are not ssoxy's to print.
- **The folder is a full path or `~/…`.** A relative path would name another folder wherever ssoxy
  runs from, as a relative program in a site's `command` would. It is not refused when the
  file is read: a path for another machine is how a shared dotfiles repository looks, so it is a
  warning on the machine that lacks it.
- **No flag, and a row the dashboard shows but doesn't edit.** The list is a config key (ADR 0029:
  prefer removing to adding). Every folder in it runs code that reads what the browser holds,
  including the session ssoxy copies in for the hosts in `allow`, so the dashboard shows how many
  and never which, and a change is made in the file, as for the other lists (ADR 0052).

## Evidence

On Windows 11 with Chrome 159.0.8154.107, headless, on a throwaway profile, against a local lab
(`crates/webtools/tests/browser.rs`, and `src/browser.rs`'s tests for the restart). The row without
`enableInIncognito` is a manual run with the parameter taken out, and has no committed test:

| Case | Result |
|---|---|
| Fixture MV3 extension with a content script, listed | its line is in the page, in the profile's context and in a private one |
| The same without `enableInIncognito` | in the profile's context only |
| Control browser with nothing listed | no line |
| A missing folder and a folder whose `manifest.json` is not JSON, listed with the working one | two warnings, naming the folders and nothing of their contents; the page loads with the working one; none on the next page |
| The browser quits when idle and starts again on the same profile, with a missing folder listed beside the fixture | the fixture is there once, enabled, and each start says the missing folder and nothing else |
| A Windows folder written with forward slashes (`C:/…`), handed to Chrome as written | loads, with no warning; this is a Windows-only test, so the other systems have not handed Chrome such a path |

## Not done

- **Downloading or updating an extension**, or shipping one: ssoxy would then own the trust in it,
  and a release would carry its licence (uBlock Origin Lite is GPL-3.0).
- **Manifest V2 extensions**, such as the full uBlock Origin: Chrome 139 and later does not load them
  ([Chrome's timeline](https://developer.chrome.com/docs/extensions/develop/migrate/mv2-deprecation-timeline),
  read 2026-12-17), and the other browsers have not been checked one by one.
- **Loading into the quiet fetch**, which sends no page to a browser, and into the user's own
  browser under `extension`.
- **Measuring how much an ad blocker cuts from what an agent reads.** That needs real sites, which
  only the user may run ssoxy against. The docs name uBlock Origin Lite and Consent-O-Matic as
  examples that ship as unpacked Manifest V3 folders, and say they were not run.
