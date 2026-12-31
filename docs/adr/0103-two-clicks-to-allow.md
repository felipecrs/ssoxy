# ADR 0103: Two clicks to allow a site: ssoxy brings the browser forward, and asks the host later

Status: accepted (2026-12-31). Amends [ADR 0049](0049-wait-for-the-allow.md) (when the MCP host is
asked) and [ADR 0061](0061-open-the-popup-for-the-allow.md) (which rejected taking the focus).

## Context

[#469](https://github.com/felipecrs/ssoxy/issues/469): letting ssoxy read one store took four
actions. **Open browser** on the card, **Allow** in the popup, **Allow** in the browser's prompt, and
**Submit** on ssoxy's question in Claude Code. The two Allows are the gate and stay: one broad
permission with the list kept in the extension would let ssoxy, not the browser, decide what it
reads ([ADR 0047](0047-no-public-suffix-in-allow.md)). The other two are ssoxy's.

## Decision

1. **The browser comes forward with the popup.** `action.openPopup()` opens only in the active
   window ([ADR 0061](0061-open-the-popup-for-the-allow.md), "`chrome.action.openPopup()`"). On the
   look that tells the user of a wait, the request carries `"front": true`, and the extension focuses
   its last window before it opens the popup. It needs no permission. The extension does it only when
   it opens the popup by itself: not with `--ask never`, not within five minutes of the last popup or the
   last focus, and not on a `status` or `setup` look. ssoxy asks only when somebody is there to click.
2. **The host is asked after 20 seconds**, not at once. Somebody at the screen has clicked by then,
   and there is no question to close. Somebody who isn't gets the question as before, and can still
   say no. The card and the notification come at once, as before.
3. **A question nobody needs is taken back.** When the site is allowed with a server request still
   open (a host on 2025-11-25 or older), ssoxy sends `notifications/cancelled`. rmcp 3.16.0 sends it
   only for its own timeout: dropping the future sends nothing. Claude Code 2.1.358 closed its dialog
   on that notification, tried against a scratch server.

ADR 0061 turned down `chrome.windows.update({focused: true})` because it takes the focus on an
agent's say. ssoxy asks for it only when it puts a card or a notification in front of the user, and a
captcha brings their browser forward the same way. The extension keeps its own time of the last one,
which neither a refused popup nor an allowed site removes, so the most a hostile process gets is the
browser in front once every five minutes.

**It can arrive while the user is typing.** The keys then go to the browser's active page until the
popup opens, and to the popup after. That is accepted because keys can't allow a site by accident:
the popup takes none for its first 700 ms, and the browser's own question follows, with Deny as its
default button (seen in Brave, [ADR 0061](0061-open-the-popup-for-the-allow.md)). Text meant for
another app can still land in the page that was in front, as with any window that raises itself. A
longer hold in the popup would not stop that.

## Not done

- **Opening the site's page to bring the browser up.** A visit with the user's session to an address
  the agent chose, before they allowed it.
- **No question at all.** It is how a user who isn't looking at the screen says no.

## Not measured

- Whether Windows lets the browser take the foreground from the app the user types in, or only
  flashes its taskbar button. Then the popup doesn't open, and **Open browser** on the card does what
  it did.
- Whether Claude Code closes a dialog for a question that leaves a task's `inputRequests` (its
  `2026-07-28` path). The 20 seconds don't depend on it.

## Consequences

- With an older extension `front` is ignored: three clicks, **Open browser** included.
- A user who means to say no in the MCP host waits 20 seconds for the question. A host without task
  support has about 25 seconds to show it before the call answers
  ([ADR 0091](0091-a-call-answers-before-its-host-gives-up.md)).
