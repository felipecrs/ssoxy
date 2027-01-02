# ADR 0112: Only an action's tabs are grouped

Status: accepted (2027-01-01). Amends [ADR 0017](0017-web-tools.md)'s tab group and
[ADR 0033](0033-extension-tab-strip-and-synced-sites.md), which says where it sits.

## Context

The extension put every tab it opened in a group named `ssoxy` and kept that group, led by a page
that explained it. The owner found such groups left open, and on their other devices: Brave syncs
them, which they called very annoying.

In Chromium (read at 159.0.8154.113):

- Every new group is [added to the sync
  service](https://github.com/chromium/chromium/blob/159.0.8154.113/chrome/browser/ui/tabs/saved_tab_groups/saved_tab_group_model_listener.cc#L71),
  whoever made it, and [`tabGroups`](https://github.com/chromium/chromium/blob/159.0.8154.113/chrome/common/extensions/api/tab_groups.json)
  has no property to keep one unsaved. So an extension can't group tabs and keep them to itself.
- A group whose last tab leaves it is
  [deleted](https://github.com/chromium/chromium/blob/159.0.8154.113/components/saved_tab_groups/internal/saved_tab_group_model.cc#L458-L465).
  One that closes with its window [stays in the saved
  groups](https://github.com/chromium/chromium/blob/159.0.8154.113/chrome/browser/ui/tabs/saved_tab_groups/saved_tab_group_model_listener.cc#L217-L230).
- An update or reload [closes the extension's own
  tabs](https://github.com/chromium/chromium/blob/159.0.8154.113/chrome/browser/extensions/extension_browser_window_helper.cc#L108-L152),
  so the group with only the explainer goes then.

## Decision

- A page read's tab joins no group. Reads are nearly everything ssoxy opens, and each tab lasts
  seconds.
- An action's tabs are still grouped while it runs: a tab a clicked page opens by itself lands in
  its opener's group, which is how a click finds and closes it (`actClick`, `act.js`).
- The explainer page (`group.html`) goes, so the group goes with the action's last tab.
- The extension reuses only a group it made itself, never one found by name: a user's own group
  called `ssoxy` stays theirs. One of its own that the user renamed or took to another window does
  too.
- After an update, it closes a `group.html` tab the browser brought back.

## Consequences

- A read's tab is not told apart from the user's for the seconds it is open. It opens at the end of
  the tab strip, as before.
- A running action's group is still saved and synced until it ends.
- After an extension update, a read's tab left open is not closed: without a group, a listed tab id
  could by then be one of the user's.
- Groups that closed with a window before this stay in the saved groups until the user deletes them:
  no extension can.

## Not done

- Closing an action's tabs that the browser restores after it was closed during the action. Tab and
  group ids don't survive a restart, so only the group's name would tell them apart, and that may be
  the user's group. Reads, which are nearly everything ssoxy opens, are in no group.

- A window of its own for ssoxy's tabs (ADR 0033, option 3): still not measured.
- Closing the group some seconds after the last read, as the owner first suggested: it would still
  be saved and synced for those seconds, on every burst of reads.
