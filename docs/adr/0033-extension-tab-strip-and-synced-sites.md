# ADR 0033: The ssoxy tab group goes last, and the allowed sites are kept in sync storage

Status: accepted (2026-12-09). Amends ADR 0017's tab group (ADR 0017 doesn't say where it sits). Amended by [ADR 0112](0112-group-only-an-actions-tabs.md) (2027-01-01): only an action's tabs are grouped.

## Context

Two things in the extension annoyed people: the tab strip jumped while ssoxy read pages, and the
allowed sites started over on every browser and computer.

**The tab strip.** A read opens a tab in the "ssoxy" group and closes it, often within a second or
two. The group sat at the start of the strip, so each read added a tab in front of every tab the
user had, and every one of their tabs slid by a tab width and back. The group is kept expanded on
purpose: Chrome freezes the tabs of a collapsed group
([w3c/webextensions#527](https://github.com/w3c/webextensions/issues/527)), and a frozen tab can't
be read. The first tab in the group (`group.html`) stays after a read, so the group itself doesn't
come and go.

**The allowed sites.** They are the browser's optional host permissions, and nothing of ours
follows the user to another browser.

## Decision

1. The group sits at the end of the tab strip (`tabGroups.move` to index `-1`), still expanded. A
   tab opens at the end, so a read adds its tab where tabs open, and nothing the user has moves.
2. The extension records each site the user allows in `chrome.storage.sync`, one key per site
   (`site:*://grafana.example.org/*`), from its service worker (`permissions.onAdded`: the popup
   closes for the browser's prompt, so it can't be the one that writes). The popup and the options
   page remove a site from the list, and nothing else does. A browser whose list has sites it
   doesn't allow offers "Allow these N sites again" in the popup, on the options page and on the
   welcome page. A site the list loses in another browser is removed here too, and the sites
   allowed before the list existed are added when the extension starts.
3. A removal made in the browser's own extension settings (chrome://extensions, or its "On click"
   site access) stays in that browser. The extension doesn't listen to `permissions.onRemoved`:
   it fires for every removal, so every other browser would then drop the site as well, and one
   toggle could empty the list everywhere, restore button included. What the user sees instead is
   the site still in the list, and the next time the popup opens in that browser it offers the
   site again under "Allow these N sites again". To drop a site everywhere, use Remove in the
   popup or on the options page.

## Evidence

### The tab strip (Chrome 158.0.8127.108, Windows 11, headless, a throwaway profile)

The extension's own test harness (`crates/extension/tests/act.rs`): seven tabs of the user's, then
reads with `readPage`, the tab index of each of the user's tabs sampled every 5 ms. "Shifted" is a
tab of the user's whose index differed from before the read at any sample.

| Read | Group at the start (before) | Group at the end (after) |
| --- | --- | --- |
| First read, the group and its first tab made | 7 of 7 tabs shifted, by up to 2 places, in 145 of 149 samples | 0 of 7 |
| Second read | 7 of 7, 125 of 148 samples | 0 of 7 |
| Third read | 7 of 7, 160 of 200 samples | 0 of 7 |
| Three reads at once | 7 of 7, by up to 3 places, 133 of 161 samples | 0 of 7 |
| After the user opened a tab behind the group | 8 of 8, 124 of 150 samples | 1 of 8: that tab, once, as the group moved to the end behind it |
| The next read | 8 of 8, 174 of 199 samples | 0 of 8 |

Freezing and the alternatives, in the same browser:

| Measurement | Result |
| --- | --- |
| A tab in a collapsed group, script run in it | 1 s: answers. 3 s, 6 s, 10 s: `frozen: true`, no answer in 4 s |
| The group expanded again | the script answers 494 ms later, `frozen: false` |
| A tab added to a group just expanded | the script answers 37 ms later |
| A tab in a minimized window | `frozen: false`, `visibilityState` visible after 6 s: headless doesn't model a minimized window, so this says nothing about a real one |

| Option from #167 | Verdict |
| --- | --- |
| 1. Keep the group expanded while connected | Already how it works: the first tab stays. Kept. |
| 2. Collapse between reads | Works (a frozen tab wakes in about half a second, a tab joining an expanded group in 37 ms), but each read would then show and hide the first tab too: two changes to the strip for one. With the group last, collapsing buys nothing the user's tabs feel. Rejected. |
| 3. A window of its own | Not measured. Whether a new window steals focus or flashes in the taskbar needs a visible window on a real desktop, which no test here may open, and headless doesn't model it. On Windows each read would also put a window in the taskbar. Rejected until someone measures that it beats a tab. |
| 4. The group at the end | Chosen: the table above. |

Not measured: how the strip animates, and what happens when the strip is so full that every tab
shrinks to make room (any tab added to the window does that, so only a window of its own avoids
it). The indices are the tab strip model's, the same headless and headed.

### The allowed sites

- Chrome's sync record of an extension has the ID, version, update URL, enabled and incognito
  state, disable reasons and `withhold_permissions` ("On click" or "On all sites"). It has no list
  of granted host permissions
  ([`extension_specifics.proto`](https://github.com/chromium/chromium/blob/main/components/sync/protocol/extension_specifics.proto)).
  So Chrome doesn't carry them to another browser, and a restore button is the main way to set a
  second browser up: it sits right under the connection state in the popup and is a step on the
  welcome page.
- An extension's `storage.sync` data is synced per key: each is one `ExtensionSettingSpecifics`
  with `extension_id`, `key` and `value`
  ([proto](https://github.com/chromium/chromium/blob/main/components/sync/protocol/extension_setting_specifics.proto)).
  One key per site means two browsers' changes merge instead of one overwriting the other's list.
- The quotas are 512 items, 8 KB an item and 100 KB in all
  ([docs](https://developer.chrome.com/docs/extensions/reference/api/storage#property-sync)): a
  key is about 30 bytes, so the item count caps the list at 512 sites. A write over the quota is
  dropped and the site still works in this browser.
- "Extensions" in the browser's sync settings covers both extensions and their settings
  (`UserSelectableType::kExtensions` is `{EXTENSIONS, EXTENSION_SETTINGS}` in
  [`user_selectable_type.cc`](https://github.com/chromium/chromium/blob/main/components/sync/base/user_selectable_type.cc)),
  so turning it off keeps the list on the computer. Edge syncs `storage.sync` through the Microsoft
  account, per Edge profile, so a list made in Chrome doesn't reach Edge.
- In a headless browser a `permissions.request` with a user gesture waits for a prompt nobody can
  answer, and without a gesture it is refused. So no test grants a site: `act.rs` calls the
  handlers as the events would, and `popup.rs` runs the pages against stubbed browser APIs.

## Consequences

- The list holds site names, which may be a company's internal hosts, and the browser's sync sends
  it to the user's account. PRIVACY.md and the docs say so, and how to keep it on the computer.
- No new permission: `storage` covers `storage.sync`, and `options_ui` and the welcome tab need none.
- Remove in the popup or on the options page removes a site in every browser that syncs the list.
  If the sync storage refuses that write (over its quota), the site is still removed in this
  browser, and the popup and the options page say that the other browsers still list it. A mass
  removal in the sync data itself would remove the permissions here too; the user allows them
  again with the popup's button if the list is still there, and with a click each if it isn't.
- A removal on the extensions page comes back as an offer to allow the site again, which is a
  nuisance for someone who removed it on purpose. Remove in the popup is the way to mean it.
