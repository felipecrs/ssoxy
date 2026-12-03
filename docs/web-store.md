# The extension in the Chrome Web Store and Edge Add-ons

`ssoxy-extension` works with the browser extension in `crates/extension/extension`, which goes to
the Chrome Web Store and Edge Add-ons as described here.

## The package

Each tagged release attaches `ssoxy-extension-store.zip`: the extension folder with the `key` field
taken out of `manifest.json`, which the stores refuse in a new item's package
([Chrome Web Store](https://github.com/clerk/javascript/issues/5532),
[Edge Add-ons](https://github.com/microsoft/MicrosoftEdge-Extensions/issues/41)). The `extension`
job in `.github/workflows/ci.yaml` builds it, and attests it like the other archives. Run the
workflow by hand (Actions, CI, Run workflow) to get the zip as a workflow artifact without a
release.

The stores refuse a version they already have, so bump `version` in `manifest.json` whenever the
extension's files change. A release publishes the extension only when that version differs from the
previous release's.

## Extension IDs

The manifest's `key` gives the unpacked extension the ID `mgdfnbnppokoknjioeopghebffgomfjk`. Each
store gives its item an ID of its own, unless the first upload says otherwise:

- Chrome Web Store: the first upload can keep the unpacked ID if the zip also holds the private key
  behind `key`, renamed to `key.pem`, at its top level
  ([archived Chrome docs](https://web.archive.org/web/20170129112746/https://developer.chrome.com/extensions/packaging)).
  Current docs no longer describe this, so check the item ID on the Package tab before you submit.
  Without that key, the store assigns an ID. Chrome's current advice is then to copy the item's
  public key (Package tab, View public key) into the manifest's `key`, so that the unpacked
  extension gets the store's ID
  ([Chrome docs](https://developer.chrome.com/docs/extensions/reference/manifest/key)).
- Edge Add-ons: Edge assigns the ID and it can't be chosen
  ([Edge docs](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/alternate-distribution-options)).
  Edge's native messaging docs tell an extension in both stores to list both IDs in the host's
  `allowed_origins`
  ([Edge docs](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)).

Once a store publishes the extension, put its ID in `CHROME_WEB_STORE_ID` or `EDGE_ADD_ONS_ID` in
`crates/extension/src/lib.rs`, and in the table of IDs in
[company-machines.md](company-machines.md#the-extension-method). The native messaging host then
accepts that ID, and `ssoxy-extension install` has the browser add the extension from that store.

## The first upload, by hand

Neither store's API can create an item
([Chrome](https://developer.chrome.com/docs/webstore/using-api),
[Edge](https://learn.microsoft.com/en-us/microsoft-edge/extensions/update/api/using-addons-api)),
so each store's first version goes up through its dashboard, with
`ssoxy-extension-store.zip` from a release or a manual run:

- Chrome Web Store: [Developer Dashboard](https://chrome.google.com/webstore/devconsole), Add new
  item ([steps](https://developer.chrome.com/docs/webstore/publish)). The account needs 2-Step
  Verification.
- Edge Add-ons: [Partner Center](https://partner.microsoft.com/dashboard/microsoftedge/overview),
  Create new extension ([steps](https://learn.microsoft.com/en-us/microsoft-edge/extensions/publish/publish-extension)).

Fill in each store's tabs from the sections below. Later versions go up from CI.

## Listing

| Field | Value |
| --- | --- |
| Name | ssoxy, from the manifest |
| Summary | The manifest's `description` (132 characters at most, fixed at upload): Gives ssoxy on this computer the cookies of the sites you allow, while the browser runs. |
| Category | Developer Tools (Chrome Web Store), Developer tools (Edge Add-ons) |
| Language | English |
| Website | https://github.com/felipecrs/ssoxy |
| Support | https://github.com/felipecrs/ssoxy/issues |

The description goes in the Chrome Web Store's Store listing tab and in Edge Add-ons' Store
listings, which wants 250 characters at least:

```text
ssoxy lets a local tool, such as an MCP server for an AI agent or a CLI, use a web service you are already signed in to in this browser. It runs the tool behind a proxy on 127.0.0.1 and attaches the site's cookies to the tool's requests.

This extension is how ssoxy gets those cookies. It does nothing on its own: it works with the ssoxy-extension command on the same computer, which you install separately from https://github.com/felipecrs/ssoxy.

How it works:
- Open a site, click the ssoxy icon and allow that site. The browser asks you to confirm. The extension has no access to any site until you allow it, and you can remove a site from the same popup.
- When you run `ssoxy-extension run https://your-site -- your-tool`, ssoxy asks the extension for that site's cookies through the browser's native messaging. If you allowed the site, the extension answers with its cookies; otherwise it says how to allow it.
- The cookies stay on your computer. They go from the extension to the ssoxy program you started, which keeps them in memory and sends them only to that site.

The extension has no content scripts, makes no network requests, and sends nothing to the developer or anyone else.

Source code, documentation and the security model: https://github.com/felipecrs/ssoxy
```

## Privacy

Both stores' privacy pages ask for a single purpose, permission justifications, remote code, data
usage and a privacy policy. The extension uses no remote code, and its privacy policy is
https://github.com/felipecrs/ssoxy/blob/master/PRIVACY.md.

Single purpose:

```text
Give the ssoxy command-line program on the same computer the cookies of the sites the user has allowed, so local tools the user runs can call those sites with the user's session.
```

Permission justifications:

| Permission | Justification |
| --- | --- |
| `cookies` | Reads the cookies of a site the user allowed, when the ssoxy program on this computer asks for that site. This is the extension's only function. |
| `nativeMessaging` | Talks to the ssoxy program on this computer, which the user installs and runs. It is the only channel the extension sends anything through. |
| `activeTab` | Reads the current tab's address when the user clicks the extension's icon, so the popup can offer to allow or remove that site. |
| `alarms` | Reconnects to the ssoxy program once a minute when it isn't connected, for example after the user installs or restarts it. |
| Host permission `*://*/*` (optional) | Never granted at install. The popup asks for one site at a time (that site or a parent domain) when the user clicks Allow, and the user can remove it again. Cookies can only be read for sites granted this way. |

Data usage, in the Chrome Web Store: tick Authentication information. The extension reads the
cookies of the sites the user allows, which include session cookies, and hands them to the ssoxy
program on the same computer. Leave the other types unticked: it reads the current tab's address
only to label the popup's buttons, and keeps nothing. Tick all three certifications: it doesn't
sell or transfer the data to third parties, use it for anything but its single purpose, or use it
for creditworthiness or lending.

Chrome's user data FAQ says this disclosure applies even when the data never leaves the device,
lists authentication cookies as user data, and doesn't require encryption between an extension and
a native program on the same computer
([FAQ](https://developer.chrome.com/docs/webstore/program-policies/user-data-faq)).

Test instructions, an optional tab in the Chrome Web Store:

```text
The extension needs the ssoxy-extension program (https://github.com/felipecrs/ssoxy#install). Run `ssoxy-extension install --browser chrome`. Log in at https://en.wikipedia.org (anyone can create an account), click the ssoxy icon and allow en.wikipedia.org. Then run: ssoxy-extension run https://en.wikipedia.org --env 'TOKEN={token}' -- curl -s --variable %TOKEN --expand-user "ssoxy:{{TOKEN}}" '{url}/w/api.php?action=query&meta=userinfo&format=json'. The answer names the logged-in user, and ssoxy reports the cookies the extension sent.
```

## Images

`mise run store:images` renders the images from the pages in `docs/web-store/` with headless Chrome,
and the toolbar icons from `docs/web-store/icon.svg`. Edit those and run it again. The screenshots
show the real popup, with its `chrome.*` calls stubbed.

| File | Chrome Web Store | Edge Add-ons |
| --- | --- | --- |
| `crates/extension/extension/icon-128.png` | Store icon, 128x128 with 16 px of padding ([guide](https://developer.chrome.com/docs/webstore/images#icon-size)) | |
| `docs/web-store/logo-300.png` | | Extension logo, 300x300 ([guide](https://learn.microsoft.com/en-us/microsoft-edge/extensions/publish/publish-extension)) |
| `docs/web-store/screenshot-1.png`, `screenshot-2.png` | Screenshots, 1280x800 | Screenshots, 1280x800 |
| `docs/web-store/promo-440x280.png` | Small promo tile | Small promotional tile |

## Publishing from CI

When a release changes the extension's version, the `chrome-web-store` and `edge-add-ons` jobs
upload `ssoxy-extension-store.zip` and submit it for review. Each job reads its credentials from a
GitHub environment of the same name (Settings, Environments), so no other job sees them. A job
whose environment lacks them says so in a notice and succeeds. Neither job can change the
repository or the release, and neither can sign.

To retry a failed submission, re-run the failed job from the release's workflow run.

### Chrome Web Store

The job uses the [Chrome Web Store API v2](https://developer.chrome.com/docs/webstore/using-api)
with a [service account](https://developer.chrome.com/docs/webstore/service-accounts).

1. In the [Google Cloud console](https://console.cloud.google.com/), create or pick a project and
   enable the Chrome Web Store API.
2. Create a service account in that project, with no roles.
3. In the Developer Dashboard's Account section, add the service account's email. A publisher can
   have one.
4. Create a JSON key for the service account (Keys, Add key, JSON). Google
   [warns](https://cloud.google.com/iam/docs/best-practices-for-managing-service-account-keys) that
   key files need care: keep it only in the environment below, and delete the downloaded copy.

Secrets in the `chrome-web-store` environment:

| Secret | Value |
| --- | --- |
| `CWS_PUBLISHER_ID` | The publisher ID, in the Developer Dashboard under Publisher, Settings |
| `CWS_ITEM_ID` | The item's 32-character ID, on its Package tab |
| `CWS_SERVICE_ACCOUNT_KEY` | The service account's JSON key, the whole file |

### Edge Add-ons

The job uses the
[Edge Add-ons API v1.1](https://learn.microsoft.com/en-us/microsoft-edge/extensions/update/api/using-addons-api),
which takes an API key. Version 1, with client secrets and access tokens, ended on 31 December
2024.

1. In Partner Center, under Microsoft Edge, open Publish API and click Create API credentials.
2. Copy the Client ID and the API key. The page shows each key's expiry date; create a new key and
   update the secret before it expires.

Secrets in the `edge-add-ons` environment:

| Secret | Value |
| --- | --- |
| `EDGE_PRODUCT_ID` | The product ID, a GUID on the extension's overview page in Partner Center |
| `EDGE_CLIENT_ID` | The Client ID from the Publish API page |
| `EDGE_API_KEY` | The API key from the Publish API page |
