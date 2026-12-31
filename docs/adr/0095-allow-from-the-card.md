# ADR 0095: ssoxy's card can add a host to `allow`

Status: accepted (2026-12-27). Comes from [#396](https://github.com/felipecrs/ssoxy/issues/396).
Amends [ADR 0057](0057-overlay.md), whose card approved nothing.

## Context

When ssoxy's own browser met a sign-in, consent or bot check page, or an HTTP 401, on a host
outside `allow`, the card named `ssoxy allow add <host>`. The user had to stop, open a terminal and
paste it. ssoxy could already write `allow` after a yes, but only through an MCP host that asks
questions, and only for a sign-in or consent page.

## Decision

The card has an **Allow** button wherever that hint would name the command. A click writes `allow`
as **Always allow** does, and the call that waited loads the page again.

A card button has no browser user gesture behind it, unlike the extension's permission, so an agent
that controls the screen could press it. That is accepted: the same agent can already press
**Allow** in ssoxy's own dialog, which `request_access` shows where the MCP host can't ask
([ADR 0093](0093-one-mcp-server.md)). The button is held to this:

- No MCP tool, tool argument or CLI flag answers it. Only a pointer click on the card does.
- It is never the default: it isn't drawn as the filled button, and it takes no keyboard focus, so
  neither Enter nor Space can press it.
- It ignores a press for one second after its card appears or moves. A new card takes the corner
  the card before it had, so its **Allow** can land exactly where a button was, and a click already
  on its way would allow a host nobody read.
- The card shows the whole host, however long, and offers only one exact host that `ssoxy allow add`
  takes and that a shell reads as it is.

A bot check or a consent page gets no card, no question and no hint to add the host (amended
2026-12-31): ssoxy copies no session for either, under any method, so **Allow** would load the same
page again.

It follows the rules the other ways of asking have:

- It shows only where somebody can be asked (an MCP host that asks, or a person there without
  `--ask never`, [ADR 0049](0049-wait-for-the-allow.md)) and a card can be drawn (`--notify never`,
  `CI` and `SSOXY_NO_OPEN` keep it away).
- A host the user declined in this run gets no card.
- A tool call still answers in time ([ADR 0091](0091-a-call-answers-before-its-host-gives-up.md)):
  the card goes with its wait, and the next call shows it again. The ×, or five minutes without a
  click, ends the offer for the run. Neither is a "no": `request_access` still asks.
- A host added to `allow` while its card waits, by `ssoxy allow add` for one, ends the wait. When
  the file also narrows it in `limits` another way than this run read, the card goes and the host
  gets no session until ssoxy reads the file again.
- [`limits`](0092-read-only-hosts-and-paths.md) are untouched: a narrowed host stays narrowed.
- A page that loads without asking ([ADR 0094](0094-pages-that-need-no-session-never-ask.md))
  brings no card, and neither does an action's own read, which offers no wider session.

## Consequences

- A `ssoxy web` command that stopped at once with `site_not_allowed` now waits for the card, up to
  five minutes. `--ask never`, `--notify never`, `CI` and `SSOXY_NO_OPEN` still stop it at once.
- A click more than a second after a card settles is taken as meant.
- An address of this machine or your network gets no button. Its notice comes from the load's own
  guard ([ADR 0094](0094-pages-that-need-no-session-never-ask.md)) and names `ssoxy allow add`: what
  that load needs is to reach your network, and the card asks about a session.
- The overlay gained a phase and a button. An overlay of an older ssoxy that is still running hangs
  up on them, so that card isn't shown until it exits: ten seconds with no card and no client.
- `ssoxy run`, `request`, `cookies` and `mcp <url>` stop at once for a host outside `allow`, with no call that
  waits, so their notice has no button.
