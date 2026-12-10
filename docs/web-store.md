# The extension in the Chrome Web Store and Edge Add-ons

ssoxy's extension method works with the browser extension in `crates/extension/extension`, which goes to
the Chrome Web Store and Edge Add-ons as described here.

## The package

Each tagged release attaches `ssoxy-web-store.zip`: the extension folder with the `key` field
taken out of `manifest.json`, which the stores refuse in a new item's package
([Chrome Web Store](https://github.com/clerk/javascript/issues/5532),
[Edge Add-ons](https://github.com/microsoft/MicrosoftEdge-Extensions/issues/41)). The `extension`
job in `.github/workflows/ci.yaml` builds it. Run the workflow by hand (Actions, CI, Run workflow)
to get the zip as the `web-store` workflow artifact without a release; it keeps the development
version. Its name contains no method's name, since mise's `matching` option looks for a substring
of the asset names (ADR 0007).

The extension has no version of its own. `manifest.json` says `0.0.1`, a development version, and
a release gives the extension the version of the first release tag that contains the latest
change to `crates/extension/extension` (`.github/extension-version.sh`), in the zip and in the
copy built into `ssoxy`. So a release that changes the extension gives it the tag's version
(v0.10.0 gives 0.10.0) and publishes it, and a release that doesn't keeps the earlier tag's and
skips the stores, which refuse a version they already have. The stores started at 0.4.0, below
every tag from v0.9.0 on, so they take the first version published this way.

If a release fails before its GitHub release goes up, the next tag still computes the failed tag's
version, since that tag contains the change. The `extension` job sees that the failed tag has no
release and publishes the extension under its version anyway. The same happens when a second tag
starts before the first one's release is up, and then the second run's store jobs go red on a
version the stores already have. Only plain `vX.Y.Z` tags count: Chrome takes only integers, so
the script skips pre-release tags.

## Extension IDs

The manifest's `key` gives the unpacked extension the ID `mgdfnbnppokoknjioeopghebffgomfjk`. Let
each store give its item an ID of its own:

- Chrome Web Store: upload the zip as it is, without the private key behind `key`. Don't copy the
  item's public key into the manifest's `key` either, as
  [Chrome's docs](https://developer.chrome.com/docs/extensions/reference/manifest/key) suggest:
  that would change the unpacked extension's ID, which unpacked users' allowed sites and IT
  policies already name.
- Edge Add-ons: Edge assigns the ID and it can't be chosen
  ([Edge docs](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/alternate-distribution-options)).
  Edge's native messaging docs tell an extension in both stores to list both IDs in the host's
  `allowed_origins`
  ([Edge docs](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)).

The stores assigned these IDs, which `crates/extension/src/lib.rs` and the table in
[company-machines.md](https://ssoxy.felipecrs.com/guides/company-machines/#the-extension-method) list:

| Store | ID | In `lib.rs` |
| --- | --- | --- |
| Chrome Web Store | `bmebbacmkblggiimciojidobpipgoedi` | `CHROME_WEB_STORE_ID` |
| Edge Add-ons | `jiblljakhldaophnamgbdkkalifdfgnj` | `EDGE_ADD_ONS_ID` |

The native messaging host answers only the IDs in its `allowed_origins`, so a store's copy of the
extension reaches ssoxy only from a release that lists that store's ID. The host accepts both store
copies, and `run`'s diagnostics and `uninstall` recognize them. `setup` still writes the extension
to load unpacked until `INSTALL_FROM_STORE`, in the same file, is on: turn it on once both listings
are public, and `ssoxy setup` then has the browser add the extension from its store.

## The first version, by hand

Neither store's API can create an item
([Chrome](https://developer.chrome.com/docs/webstore/using-api),
[Edge](https://learn.microsoft.com/en-us/microsoft-edge/extensions/update/api/using-addons-api)),
so each store's first version goes up through its dashboard. The reviewers test it against a
release of ssoxy, which has to accept the item's ID first:

1. Upload `ssoxy-web-store.zip`, from a release or a manual run, as a new item, and fill in its
   tabs from the sections below. Don't submit it yet.
   - Chrome Web Store: [Developer Dashboard](https://chrome.google.com/webstore/devconsole), Add
     new item ([steps](https://developer.chrome.com/docs/webstore/publish)). The account needs
     2-Step Verification. The item's ID is on its Package tab once the upload is in.
   - Edge Add-ons: [Partner Center](https://partner.microsoft.com/dashboard/microsoftedge/overview),
     Create new extension ([steps](https://learn.microsoft.com/en-us/microsoft-edge/extensions/publish/publish-extension)).
     The extension's Extension identity page lists its ID (the CRX ID) next to its product ID
     ([microsoft/MicrosoftEdge-Extensions#696](https://github.com/microsoft/MicrosoftEdge-Extensions/issues/696)),
     already before the first publish.
2. Release a version of ssoxy that accepts those IDs.
3. Submit each item, with the test instructions below naming that release.

## Listing

| Field | Value |
| --- | --- |
| Name | ssoxy, from the manifest |
| Summary | The manifest's `description` (132 characters at most, fixed at upload): Gives ssoxy on this computer the cookies and pages of the sites you allow, while the browser runs. |
| Category | Developer Tools (Chrome Web Store), Developer tools (Edge Add-ons) |
| Language | English |
| Website | https://github.com/felipecrs/ssoxy |
| Support | https://github.com/felipecrs/ssoxy/issues |

The description goes in the Chrome Web Store's Store listing tab and in Edge Add-ons' Store
listings, which wants 250 characters at least:

```text
ssoxy lets a local tool, such as an MCP server for an AI agent or a CLI, use a web service you are already signed in to in this browser. It runs the tool behind a proxy on 127.0.0.1 and attaches the site's cookies to the tool's requests.

This extension is how ssoxy gets those cookies. It does nothing on its own: it works with the ssoxy command on the same computer, which you install separately from https://github.com/felipecrs/ssoxy.

How it works:
- Open a site, click the ssoxy icon and allow that site. The browser asks you to confirm. The extension has no access to any site until you allow it, and you can remove a site from the same popup, which lists the sites you allowed.
- With browser sync on, your other browsers offer to allow the same sites again with one click.
- When you run `ssoxy run https://your-site -- your-tool`, ssoxy asks the extension for that site's cookies through the browser's native messaging. If you allowed the site, the extension answers with its cookies; otherwise it says how to allow it.
- The cookies stay on your computer. They go from the extension to the ssoxy program you started, which keeps them in memory and sends them only to that site.

The extension has no content scripts, makes no network requests, and sends nothing to the developer or anyone else.

Source code, documentation and the security model: https://github.com/felipecrs/ssoxy
```

## Privacy

Both stores' privacy pages ask for a single purpose, permission justifications, remote code, data
usage and a privacy policy. The extension uses no remote code, and its privacy policy is
https://github.com/felipecrs/ssoxy/blob/master/PRIVACY.md, which carries the Limited Use statement
the Chrome Web Store asks for
([policy](https://developer.chrome.com/docs/webstore/program-policies/limited-use)).

Single purpose:

```text
Give the ssoxy command-line program on the same computer the user's session on the sites the user has allowed (their cookies, or a page of the site read in a background tab), so local tools the user runs can use those sites as the user.
```

Permission justifications:

| Permission | Justification |
| --- | --- |
| `cookies` | Reads the cookies of a site the user allowed, when the ssoxy program on this computer asks for that site. This is the extension's only function. |
| `nativeMessaging` | Talks to the ssoxy program on this computer, which the user installs and runs. It is the only channel the extension sends anything through. |
| `activeTab` | Reads the current tab's address when the user clicks the extension's icon, so the popup can offer to allow or remove that site. |
| `scripting` | Reads a page of a site the user allowed, when the ssoxy program on this computer asks for it: the extension opens it in a background tab, reads its HTML once it has loaded, and closes the tab. When the page is at a captcha or sign-in address, it keeps that tab, brings it to the front for the user to answer, reads it again and then closes it; it closes a kept tab after six minutes in any case. A redirect to another site is blocked before it goes out (see `declarativeNetRequest`), and that tab is closed unread. For an action the user starts in the ssoxy program (such as claiming a free game), it also reads and clicks one element at a time in a tab it opened, after the program has checked what the element is; it never types into a page. Works only on sites granted through the host permission below. |
| `tabGroups` | Keeps the background tabs it opens for the ssoxy program in one tab group named ssoxy at the end of their window's tab strip, after the user's own tabs and apart from their groups, with a first tab that explains the group. It finds that group by its name, and doesn't read or change the user's other groups. It takes each tab out of the group before closing it. |
| `declarativeNetRequest` | Keeps each background tab it opens to read a page on the sites the ssoxy program asked for: while the page is read, a session rule on that tab blocks its top-level loads (a redirect, a script, a meta refresh) to any host the program didn't ask for, and the extension closes the tab unread. The rule covers top-level loads only: the page's own images, scripts and frames load as on any visit, and a load to a host the program asked for but the user didn't allow still goes out, after which the extension closes the tab at once. The rule goes with the tab, and a tab kept for the user to answer has none. Keeps an action's tabs on the action's own sites while an action the user started in the ssoxy program runs, so a page can't send the action off to pay or buy elsewhere. A session rule on each tab it opened for the action blocks that tab's top-level loads to other sites. Two rules reach further, only while the action runs: one blocks POST, PUT, PATCH and DELETE requests without a tab (a site's service worker passing a form on) that pages or service workers of the action's sites start towards other sites; during each click (usually a second), one blocks top-level loads that pages on the action's sites start towards other sites, in tabs opened after the click began. Sites match by name and their subdomains, so `api.example.com` is another site for an action on `store.example.com`. So the user's own browsing is affected only on the action's sites: a POST, PUT, PATCH or DELETE that the user's tab sends through such a site's service worker to another site, or that worker sends itself (a background sync), and a new tab the user opens to another site during a click. Every rule goes when the action ends. |
| `storage` | Remembers the numbers of the tabs it opened to read a page or for an action (cleared when the browser starts) or kept for the user to answer (for the browser session). After its service worker restarts, it closes the leftover tabs it opened; after the extension updates, only those still in the ssoxy group. After the browser restarts, when tab numbers start over, it drops the list and closes nothing. Also keeps, in `storage.session` (in memory, cleared when the browser restarts), the names of the sites the ssoxy program asked for and the extension refused, for a day, so the popup can offer to allow them (host names only, never an address), and the sites the user chose to allow once. Also keeps, in `storage.sync`, one entry for each site the user allowed (its pattern, such as `*://example.org/*`), so the user's other browsers can offer to allow the same sites again with one click; the options page lists and removes them, and removing one in the popup or on the options page removes it from every browser that syncs the list (a removal on the browser's own extensions page stays in that browser). Holds site names only. |
| `alarms` | Reconnects to the ssoxy program once a minute when it isn't connected, for example after the user installs or restarts it, closes a tab kept for the user to answer a captcha or sign-in after six minutes, and takes back, after ten minutes, a site the user allowed once and no page read has used. |
| Host permission `*://*/*` (optional) | Never granted at install. The popup asks for one site at a time (that site or a parent domain, never a public suffix such as `*.com.br`: `suffixes.js` bundles the Public Suffix List for that, no network request) when the user clicks Allow, and the user can remove it again. Cookies can only be read for sites granted this way. |

The Chrome Web Store asks for no justification of the optional host permission: on 2026-12-04 its
Privacy tab showed no box for `optional_host_permissions`. Keep the last row for a reviewer who
asks.

Data usage, in the Chrome Web Store: tick Authentication information, Web history and Website
content. The
extension reads the cookies of the sites the user allows, which include session cookies, and hands
them, or the HTML of a page of those sites, to the ssoxy program on the same computer. It also handles addresses: the current tab's, to
label the popup's buttons, and the site the ssoxy program asks about. Chrome's user data FAQ counts
authentication cookies as user data, and "the domains or URLs the browser interacts with" as web
browsing activity. It says the disclosure applies even when the data never leaves the device, and
doesn't require encryption between an extension and a native program on the same computer
([FAQ](https://developer.chrome.com/docs/webstore/program-policies/user-data-faq)). Leave the other
types unticked. Tick all three certifications: the extension doesn't sell or transfer the data to
third parties, use it for anything but its single purpose, or use it for creditworthiness or
lending.

Test instructions, in the Chrome Web Store's Test instructions tab and in Edge Add-ons' notes for
certification. Replace `vX.Y.Z` with the release from step 2 above, and `chrome` with `edge` for
Edge. From the second version on, CI sends them to Edge Add-ons with each version; the Chrome Web
Store keeps what the tab holds.

```text
The extension needs the ssoxy program, vX.Y.Z or later (https://github.com/felipecrs/ssoxy#install). Run `ssoxy setup --browser chrome`, which registers that program for the extension; skip any steps it prints for loading the extension unpacked. Log in at https://en.wikipedia.org (anyone can create an account), click the ssoxy icon and allow en.wikipedia.org. Then run: ssoxy run https://en.wikipedia.org --env 'TOKEN={token}' -- curl -s --variable %TOKEN --expand-user "ssoxy:{{TOKEN}}" '{url}/w/api.php?action=query&meta=userinfo&format=json'. The answer names the logged-in user, and ssoxy reports the cookies the extension sent.
```

## Images

The images are committed. The toolbar icons and the logo are drawn from `docs/web-store/icon.svg`.
The screenshots show the real popup, with sample sites, in a drawn browser window: the test
`screenshots` in `crates/extension/tests/popup.rs` renders `popup.html` in headless Chrome with
stubbed browser APIs and writes them. Redo them when the icon or the popup changes:

```sh
SSOXY_WRITE_SCREENSHOTS=1 SSOXY_REQUIRE_BROWSER=1 cargo test -p ssoxy-extension --test popup screenshots -- --ignored
```

| File | Chrome Web Store | Edge Add-ons |
| --- | --- | --- |
| `crates/extension/extension/icon-128.png` | Store icon, 128x128 with 16 px of padding ([guide](https://developer.chrome.com/docs/webstore/images#icon-size)) | |
| `docs/web-store/logo-300.png` | | Extension logo, 300x300 ([guide](https://learn.microsoft.com/en-us/microsoft-edge/extensions/publish/publish-extension)) |
| `docs/web-store/screenshot-1.png`, `screenshot-2.png` | Screenshots, 1280x800 | Screenshots, 1280x800 |
| `docs/web-store/promo-440x280.png` | Small promo tile | Small promotional tile |

## Publishing from CI

When a release changes the extension, the `chrome-web-store` and `edge-add-ons` jobs upload
`ssoxy-web-store.zip` and submit it for review. When it doesn't, the `extension` job says so in a
notice and both jobs skip. Neither job can change the repository or the
release. To retry a failed submission, re-run the failed job from the release's workflow run.
Edge refuses a submission while an earlier one is still in certification: the job then says so, and
you re-run it once Partner Center shows that review done.

Each job runs only once the repository variable of its name is `true` (Settings, Secrets and
variables, Actions, Variables: `CHROME_WEB_STORE`, `EDGE_ADD_ONS`). It then reads its settings from
the GitHub environment of the same name (Settings, Environments), and fails if one is missing.

An environment admits every branch and tag until you restrict it, and a workflow run that names an
environment that doesn't exist creates it with no rules
([GitHub docs](https://docs.github.com/en/actions/how-tos/deploy/configure-and-manage-deployments/manage-environments)).
So before you add anything to them:

1. In each of the two environments, set Deployment branches and tags to Selected branches and tags,
   and add the tag rule `v*.*.*`
   ([GitHub docs](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments#deployment-branches-and-tags)).
2. Add a tag ruleset (Settings, Rules, Rulesets, New tag ruleset) for the tags `v*`, with Restrict
   creations, Restrict updates and Restrict deletions, and Repository admin as the only bypass, so
   only you can push a release tag
   ([GitHub docs](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/available-rules-for-rulesets)).

### Chrome Web Store

The job uses the [Chrome Web Store API v2](https://developer.chrome.com/docs/webstore/using-api)
as a [service account](https://developer.chrome.com/docs/webstore/service-accounts), with no key
to store. It trades GitHub's OIDC token for the service account's through Workload Identity
Federation ([google-github-actions/auth](https://github.com/google-github-actions/auth)), which
admits only this repository's `v*` tags in the `chrome-web-store` environment. Google advises
against key files where they can be avoided
([Google Cloud](https://cloud.google.com/iam/docs/best-practices-for-managing-service-account-keys)).

1. Set up the service account and the federation once, in
   [Cloud Shell](https://shell.cloud.google.com/) or anywhere `gcloud` is signed in. Set
   `PROJECT_ID` to a Google Cloud project of yours; `1475058242` is this repository's ID
   (`gh api repos/felipecrs/ssoxy --jq .id`).

   ```sh
   PROJECT_ID=your-project
   gcloud services enable chromewebstore.googleapis.com iamcredentials.googleapis.com sts.googleapis.com --project="$PROJECT_ID"
   gcloud iam service-accounts create ssoxy-publisher --project="$PROJECT_ID" --display-name="ssoxy Chrome Web Store publisher"
   gcloud iam workload-identity-pools create github --project="$PROJECT_ID" --location=global --display-name="GitHub Actions"
   gcloud iam workload-identity-pools providers create-oidc ssoxy --project="$PROJECT_ID" --location=global \
     --workload-identity-pool=github --display-name="ssoxy releases" \
     --issuer-uri=https://token.actions.githubusercontent.com \
     --attribute-mapping=google.subject=assertion.sub \
     --attribute-condition="assertion.repository_id == '1475058242' && assertion.ref.startsWith('refs/tags/v') && assertion.environment == 'chrome-web-store'"
   POOL=$(gcloud iam workload-identity-pools describe github --project="$PROJECT_ID" --location=global --format='value(name)')
   SUB="$(gh api repos/felipecrs/ssoxy/actions/oidc/customization/sub --jq .sub_claim_prefix):environment:chrome-web-store"
   gcloud iam service-accounts add-iam-policy-binding "ssoxy-publisher@$PROJECT_ID.iam.gserviceaccount.com" \
     --project="$PROJECT_ID" --role=roles/iam.workloadIdentityUser \
     --member="principal://iam.googleapis.com/$POOL/subject/$SUB"
   gcloud iam workload-identity-pools providers describe ssoxy --project="$PROJECT_ID" --location=global \
     --workload-identity-pool=github --format='value(name)'
   ```

   The last command prints the provider's name for `CWS_WORKLOAD_IDENTITY_PROVIDER`. Google can
   take five minutes to apply the binding. `SUB` is the subject of GitHub's OIDC token. This repository
   uses immutable subjects, so it carries the owner's and repository's IDs
   (`repo:felipecrs@29582865/ssoxy@1475058242:environment:chrome-web-store`): a binding on the plain
   `repo:felipecrs/ssoxy:...` form fails with `iam.serviceAccounts.getAccessToken` denied (the first
   release, v0.11.0, hit this).
2. In the Developer Dashboard's Account section, add the service account's email,
   `ssoxy-publisher@PROJECT_ID.iam.gserviceaccount.com`. A publisher can have one.

Variables in the `chrome-web-store` environment. None of them is a secret: only a run that
Google admits can use them.

| Variable | Value |
| --- | --- |
| `CWS_PUBLISHER_ID` | The publisher ID, in the Developer Dashboard under Publisher, Settings |
| `CWS_ITEM_ID` | The item's 32-character ID, on its Package tab |
| `CWS_WORKLOAD_IDENTITY_PROVIDER` | `projects/<number>/locations/global/workloadIdentityPools/github/providers/ssoxy`, from step 1 |
| `CWS_SERVICE_ACCOUNT` | `ssoxy-publisher@<project>.iam.gserviceaccount.com` |

### Edge Add-ons

The job uses the
[Edge Add-ons API v1.1](https://learn.microsoft.com/en-us/microsoft-edge/extensions/update/api/using-addons-api),
which takes only an API key. Version 1, with client secrets and access tokens, ended on 31 December
2024. With each version it sends the test instructions above, for Edge and that release, as the
notes for certification.

1. In Partner Center, under Microsoft Edge, open Publish API and click Create API credentials.
2. Copy the Client ID and the API key. The page shows each key's expiry date; create a new key and
   update the secret before it expires.

Secrets in the `edge-add-ons` environment:

| Secret | Value |
| --- | --- |
| `EDGE_PRODUCT_ID` | The product ID, a GUID on the extension's overview page in Partner Center |
| `EDGE_CLIENT_ID` | The Client ID from the Publish API page |
| `EDGE_API_KEY` | The API key from the Publish API page |
