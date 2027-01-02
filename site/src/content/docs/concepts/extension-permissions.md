---
title: Extension permissions
description: Every permission the ssoxy browser extension asks for, what it uses it for, and what it can't do.
sidebar:
  order: 5
---

These are all the permissions in the extension's
[manifest](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/manifest.json).
It has no required host permissions, so installing it gives access to no site. The install warning
column is Chrome's, from its
[permissions list](https://developer.chrome.com/docs/extensions/reference/permissions-list).

| Permission | What ssoxy uses it for | Chrome's install warning |
|---|---|---|
| `cookies` | [Reads the cookies](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L230-L236) of a site, [after checking that you allowed it](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L197-L228). | None |
| `nativeMessaging` | [Talks to the ssoxy program](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L70-L107) on the same computer. Cookies and pages go out only this way. | "Communicate with cooperating native applications" |
| `activeTab` | [Reads the address of the tab](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/popup.js#L20-L27) you open the popup on, to offer that site. | None |
| `alarms` | [Reconnects to ssoxy](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L999-L1010) each minute, and [closes a tab it kept open](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L299-L320) for you. | None |
| `scripting` | [Reads a page](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L255-L266) or [acts on it](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/act.js#L408), in tabs the extension opened. | None |
| `tabGroups` | Puts the tabs of a running action in a [group named "ssoxy"](https://github.com/felipecrs/ssoxy/blob/274dd76e9bd7d17acaddfe65b3d23190492593ad/crates/extension/extension/background.js#L338-L368), which goes with them. A page read's tab joins none. | "View and manage your tab groups" |
| `declarativeNetRequest` | Adds temporary rules that block requests while it [reads a page](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L453-L485) or [runs an action](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/act.js#L222-L273). | "Block content on any page" |
| `storage` | Keeps its own tabs, the sites ssoxy asked for, and your allowed sites, which [your browser syncs](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L1027-L1032) to your account and other browsers when its sync is on. | None |
| `*://*/*` (optional host permission) | Nothing is granted at install. A click in the popup [asks your browser](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/sites.js#L49-L55) for a site, for [its parent domain](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/popup.js#L137-L151) such as `*.example.com`, or for [several sites at once](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/popup.js#L98-L100). It [never asks for a public suffix](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/scopes.js#L56-L72) such as `*.com.br`. | None |

## What it can't do

- Read a site you haven't allowed in its popup, except as `activeTab` lets it
  ([below](#what-only-its-code-prevents)). Its tabs can still send a site you haven't allowed your
  cookies, as any visit does, with a page's images and scripts for one
  ([privacy policy](https://github.com/felipecrs/ssoxy/blob/master/PRIVACY.md)).
- Attach the browser's debugger: it has no `debugger` permission.
- Read your history, bookmarks or downloads, watch your requests or manage other extensions: it
  has no permission for any of those.
- Take messages from web pages: it declares no `externally_connectable`. Without that key, other
  extensions [can still connect](https://developer.chrome.com/docs/extensions/reference/manifest/externally-connectable),
  but it has no listener for their messages or connections.
- Send data to the developer: it has no server ([privacy policy](https://github.com/felipecrs/ssoxy/blob/master/PRIVACY.md)).

## What only its code prevents

The permissions would allow more than the extension does:

- `scripting` and your permission for a site would let it run code in any tab of that site. It runs
  code only in tabs it opened ([actions](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/act.js#L110-L111),
  [page reads](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/background.js#L500-L501)). It declares no content scripts, so nothing
  runs on a page by itself.
- `activeTab` would let it run code in the tab you open its popup on, whatever the site. It only
  [reads that tab's address](https://github.com/felipecrs/ssoxy/blob/3f92e7b523477ecd42c148d7342d24c6eec159af/crates/extension/extension/popup.js#L20-L27).

## Who can use it

The extension answers the ssoxy native messaging host, and the host answers any program that runs
under your account, not only the commands you started. Such a program can get the cookies of the
sites you allowed, whatever [`limits`](/reference/configuration/#limits) says: the ssoxy program
enforces those, not the extension. On Windows, this goes around App-Bound Encryption for those sites
([The extension method](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#the-extension-method)).

## Installing and updating

It is in the [Chrome Web Store](https://chromewebstore.google.com/detail/ssoxy/bmebbacmkblggiimciojidobpipgoedi)
(ID `bmebbacmkblggiimciojidobpipgoedi`) and in
[Edge Add-ons](https://microsoftedge.microsoft.com/addons/detail/ssoxy/jiblljakhldaophnamgbdkkalifdfgnj)
(ID `jiblljakhldaophnamgbdkkalifdfgnj`). Store installs update on their own. An administrator can
turn the method off with [company policies](/getting-started/extension/#company-policies).
