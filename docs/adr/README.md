# Design decisions

An ADR records why a choice was made, with the evidence from the day. It is not rewritten when the
code moves on, so older ones name things that no longer exist. Read a `Status:` line first: it says
what replaced the decision.

The first ADRs (0001 to 0014) name the binaries of v0.1 to v0.3. ADR 0025 put the methods that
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
