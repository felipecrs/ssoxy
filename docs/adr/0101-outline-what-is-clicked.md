# ADR 0101: Outline what is clicked, only in a tab the user looks at

Status: accepted (2026-12-30).

## Context

[#180](https://github.com/felipecrs/ssoxy/issues/180) asks that the user can see what ssoxy does in
their browser: a cursor for each click, a watch mode, a log on the group's page, and tabs that stay
when a run fails. Waiting for the user at a check, its second part, was already done
([ADR 0038](0038-one-output-contract.md), [ADR 0043](0043-ask-through-the-host.md)).

An action clicks in a background tab, by script, in one step: nothing moves. Whatever shows it must
not change what a read returns, catch a click, move the page or put ssoxy's name in it.

## Decision

At each click, the extension animates an outline around the clicked element for 1.5 s with
`element.animate` after the click's events, so the page's handlers don't see it, and only when
`document.visibilityState` is `visible`. With
`prefers-reduced-motion: reduce` it doesn't fade. The group's page says to open a tab to watch, and
that `ssoxy log` lists what was done.

Measured in headless Chrome 159:

| `element.animate` on a button | Background tab | Tab in front |
|---|---|---|
| Progress | Stays at time 0, `finished` never resolves | Finished within 1.5 s, nothing left |
| `outerHTML`, the button's box, `elementFromPoint` | Unchanged | Unchanged |
| The page's `document.getAnimations()` | Lists it, with no name | Lists it while it runs |

The first row is why a background tab gets none: nobody would see it, and a page that waits for an
element's animations to end (before removing a dialog, say) would wait until the tab is shown. A
background tab is told nothing new.

## Not done

- **A cursor, or a label.** Either is a node in the page, which every read and `MutationObserver`
  would see. There is no movement to show without delaying clicks, and a label names ssoxy.
- **A watch mode.** A setting and a popup toggle, to bring forward and keep tabs the user can
  already open in the `ssoxy` group.
- **A log on the group's page.** A second record of what [the log](0042-one-local-log.md) has, in
  the extension. The page points to `ssoxy log`.
- **Keeping a failed run's tab.** Tabs would pile up after unattended runs. The `action` lines say
  where it stopped, and a tab the user was asked about and answered is already left open when ssoxy
  can't go on in it.

## Consequences

- A page can tell that something drew on the element the user watches it click. It already sees
  untrusted events ([browsers](../../site/src/content/docs/web/browsers.md)).
- A user who switches away within the 1.5 s leaves the animation unfinished until they return.
- No protocol change: it arrives with the next extension, with any ssoxy.
