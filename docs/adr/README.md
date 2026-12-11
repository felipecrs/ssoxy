# Design decisions

An ADR records why a choice was made, with the evidence from the day. It is not rewritten when the
code moves on, so older ones name things that no longer exist. Read a `Status:` line first: it says
what replaced the decision.

The ADRs up to 0028 name the binaries of v0.1 to v0.10. ADR 0025 put the methods that
stayed in the one `ssoxy` binary, and ADR 0037 renamed its commands:

| In an old ADR | Now |
|---------------|-----|
| the `ssoxy-cookies` binary | `ssoxy` with `--method cookies` |
| the `ssoxy-extension` binary | `ssoxy` with `--method extension` (the default) |
| the `ssoxy-capture` binary | `ssoxy` with `--method capture` |
| the `ssoxy-webtools` binary | `ssoxy web` |
| the `ssoxy-devtools`, `ssoxy-browser` and `ssoxy-ui` binaries | gone (ADR 0025); the `ui` crate stays as the capture method's screen helpers |
| `ssoxy install` | `ssoxy setup` |
| `ssoxy serve` | `ssoxy mcp URL` |

The crates `ssoxy-cookies`, `ssoxy-extension`, `ssoxy-capture`, `ssoxy-webtools`, `ssoxy-ui`,
`ssoxy-core` and `ssoxy-cdp` are still libraries of the workspace; only the binaries went.

## Two ADRs share a number

Two pull requests took 0049 and two took 0052 on the same day, and both pairs are on master. Keep
the numbers as they are, and link by the whole file name: other ADRs, the docs site and the code
already do, and a renumbering would break those links.

| Number | Files |
|---|---|
| 0049 | `0049-let-the-site-renew-first.md` and `0049-wait-for-the-allow.md` |
| 0052 | `0052-dashboard-configures-everything.md` and `0052-probe-a-page-by-structure.md` |

Take the number after the highest on master (0059 when this was written) and run `ls docs/adr` on a
fresh `origin/master` first: open pull requests may hold the next one.
