---
title: "Company machines"
description: "No administrator rights, managed browsers, security software or a corporate proxy: what works and what IT would change."
sidebar:
  order: 7
---

A company laptop adds rules: no administrator rights, browser policies, security software,
application control and a corporate proxy.

Each section below says which method still works and what to ask IT for. The settings are ready to
paste.

When a browser policy is the problem, `ssoxy setup` and `ssoxy run` name the policy and the
change IT would make.

| | [Windows](#windows) | [macOS](#macos) | [Linux](#linux) |
|---|---|---|---|
| Install and run without administrator rights | Yes | Yes | Yes, unless the home folder is mounted `noexec` |
| [Browser policies](#managed-chrome-and-edge) ssoxy reads | The registry, machine and user | Configuration profiles, device and user | JSON files under `/etc`, the Chromium snap's included |
| The cookies method with Chrome or Edge | No: [App-Bound Encryption](#app-bound-encryption) | After you allow it in a [Keychain](#keychain) dialog, and you allow the app that runs ssoxy to [read the browser's files](/reference/browsers/#when-the-os-blocks-the-read) | In the desktop session that unlocked the [keyring](#the-keyring), or with no keyring at all |
| What can stop ssoxy | [AppLocker or App Control](#applocker-and-app-control-for-business), [security software](#remote-debugging-and-security-software) | [Gatekeeper](#downloads-and-gatekeeper), for a download from a browser | [`noexec` mounts](#noexec-mounts), [the Chromium snap's sandbox](#snap-and-flatpak-browsers), [SELinux confined users](#apparmor-and-selinux) |
| Ask IT for | The policy change `setup` prints, ssoxy in Program Files or a hash rule | The policy change `setup` prints, [Accessibility](#accessibility-and-other-privacy-permissions) for the capture method | The policy change `setup` prints, and root once for the [Chromium snap](#snap-and-flatpak-browsers) |
| [Proxy](#proxies-and-tls-inspection) | The variables, or the manual proxy in Settings | The variables, or the proxy in System Settings | The variables |
| Company CA for TLS inspection | The Windows certificate store | The System keychain | The CA bundle |

[Firefox](#firefox) works with the cookies method only.

## No administrator rights

mise installs ssoxy in your home folder, and a release archive can go there too. No method needs
administrator rights to run.

- The cookies method reads the cookie store of any supported browser on Linux and macOS, with the
  key in your [Keychain](#keychain) or [keyring](#the-keyring). On Windows, Chrome and Edge encrypt
  cookies with App-Bound Encryption, which ssoxy doesn't read
  (see [App-Bound Encryption](#app-bound-encryption)), so use the extension method with them.
- `ssoxy setup` registers its native messaging host for your user only (`HKCU` on
  Windows, the browser's data folder in your home on macOS and Linux), and has the browser add the
  extension from the Chrome Web Store or Edge Add-ons, for your user. Loading it unpacked instead
  (`setup --unpacked`) needs Developer mode.
  Policies can stop each of these (next section).
- The capture method needs the Accessibility permission on macOS for the app that runs it. Granting it there takes an administrator, or IT with a profile
  ([below](#accessibility-and-other-privacy-permissions)).

## Managed Chrome and Edge

`chrome://policy` (`edge://policy` in Edge) lists every policy in force. ssoxy reads the ones that
matter from where IT puts them
([Chrome](https://support.google.com/chrome/a/answer/9037717),
[Edge](https://learn.microsoft.com/en-us/deployedge/configure-microsoft-edge)):

| | Windows | macOS | Linux |
|---|---|---|---|
| Where | `HKLM` and `HKCU\SOFTWARE\Policies\<vendor>`, from Group Policy or Intune | `/Library/Managed Preferences/<bundle ID>.plist` for the device and `/Library/Managed Preferences/<user>/<bundle ID>.plist` for one user, from the MDM's configuration profiles | `/etc/opt/chrome/policies/managed`, `/etc/opt/edge/policies/managed`, `/etc/brave/policies/managed` and `/etc/chromium/policies/managed`. The Chromium snap reads `/etc/chromium-browser/policies/managed` and `/var/snap/chromium/current/policies/managed` instead, and Flatpak browsers only [an extension point](#snap-and-flatpak-browsers) |
| When both set a policy | The machine's wins | The user's wins: Chrome takes the value macOS gives it ([source](https://chromium.googlesource.com/chromium/src/+/main/components/policy/core/common/policy_loader_mac.mm)), which is the user's (checked on macOS 26) | The file whose name sorts last wins ([source](https://chromium.googlesource.com/chromium/src/+/main/components/policy/core/common/config_dir_policy_loader.cc)) |

The bundle IDs are `com.google.Chrome`, `com.microsoft.Edge`, `com.brave.Browser`,
`com.brave.Browser.origin` (the standalone Brave Origin) and `org.chromium.Chromium`. Brave Origin
reads Brave's policy key and folder on Windows and Linux (`HKLM\SOFTWARE\Policies\BraveSoftware\Brave`,
`/etc/brave/policies/managed`), so a policy for Brave applies to both there. CI checks this on Linux and macOS: it sets the policies below as IT would,
machine-wide and on macOS for one user too, then checks that ssoxy names each one and that Chrome
does what ssoxy says.

Policies the browser fetches from a cloud console never reach those places:

- Chrome Enterprise Core: IT enrolls Chrome with a token, in the `CloudManagementEnrollmentToken`
  policy or a `CloudManagementEnrollmentToken` file in `/Library/Google/Chrome` on macOS and
  `/etc/opt/chrome/policies/enrollment` on Linux
  ([Google](https://support.google.com/chrome/a/answer/9301891)). ssoxy finds the token and says
  that `chrome://policy` has the rest.
- The Microsoft Edge management service: Edge fetches its policies once a work account signs in
  ([Microsoft](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-management-service)),
  with nothing on disk for ssoxy to find. Check `edge://policy`.

### The extension method

The extension has a different ID in each place it comes from, and the policies below name it by
that ID:

| Where the extension comes from | ID |
|---|---|
| The Chrome Web Store, for Chrome, Brave, Brave Origin and Chromium | `bmebbacmkblggiimciojidobpipgoedi` |
| Edge Add-ons, for Edge | `jiblljakhldaophnamgbdkkalifdfgnj` |
| Loaded unpacked (`setup --unpacked`) | `mgdfnbnppokoknjioeopghebffgomfjk` |

Edge also runs the Chrome Web Store's copy when the user added it from there, and `setup` keeps
that copy rather than add a second one. So where IT allows only the Edge Add-ons ID in Edge, those
users need the Chrome Web Store ID allowed in Edge too.

Each row is a policy `ssoxy setup` checks, with the fix it prints; it checks
`BlockExternalExtensions` only once it adds the extension from its store. All of them are in
Chrome's [policy list](https://chromeenterprise.google/policies/) and
[Edge's](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-policies).

| Policy | Effect | What IT changes |
|---|---|---|
| `ExtensionInstallBlocklist` contains `*`, `ExtensionSettings` blocks `*`, or `CloudExtensionRequestEnabled` is `true` | Only allowed extensions install, and no unpacked one loads, even one on the allowlist | Put the store ID on `ExtensionInstallAllowlist`. See [When extensions are blocked by default](#when-extensions-are-blocked-by-default) |
| `ExtensionInstallBlocklist` contains the extension's ID | The extension can't load | Remove it |
| `BlockExternalExtensions` is `true` | The browser ignores the entry `setup` writes, so it doesn't add the extension | Add it from its store page, which `setup` prints, or have IT force-install it |
| `ExtensionAllowedTypes`, or `allowed_types` in the `*` entry of `ExtensionSettings`, which wins over it, leaves out `extension` | No extension loads | Add `extension` |
| `blocked_permissions` in the `ExtensionSettings` entry for the extension or for its store's update URL, or else for `*`, has `cookies`, `nativeMessaging`, `activeTab`, `alarms`, `scripting`, `tabGroups`, `declarativeNetRequest` or `storage` | The extension can't load | When the `*` entry blocks them, give the extension an entry of its own without them, with `"installation_mode": "allowed"`, since it otherwise takes `*`'s. Otherwise take them off the entry that lists them: the extension's own or the update URL's, which add up |
| `ExtensionDeveloperModeSettings` is `1`, or `DeveloperToolsAvailability` is `2` while it's unset | No Developer mode, so `setup --unpacked` doesn't work | `ExtensionDeveloperModeSettings` = `0` |
| `NativeMessagingBlocklist` contains `*` or `io.github.felipecrs.ssoxy` | The extension can't reach ssoxy | Add `io.github.felipecrs.ssoxy` to `NativeMessagingAllowlist` |
| `NativeMessagingUserLevelHosts` is `false` | Your own registration is ignored | Register the host machine-wide ([below](#a-machine-wide-native-messaging-host)) |
| `ExtensionSettings` lists the site under `runtime_blocked_hosts` | The extension can't read that site's cookies | Add the site to `runtime_allowed_hosts` in the extension's entry. When the `*` entry blocks it, give the extension an entry of its own ([below](#a-site-under-runtime_blocked_hosts)) |

A permission an entry also lists under `allowed_permissions` isn't blocked by that entry. Where a
fix changes the extension's own entry, keep its installation mode, which may force-install the
extension: `"allowed"` would end the force install.

The examples below allow the unpacked extension. For the store's, use its ID instead and leave out
`ExtensionDeveloperModeSettings`.

Windows (Chrome; for Edge, use `Microsoft\Edge` instead of `Google\Chrome`). The numbered values are
list positions, so IT adds them after the entries its lists already have:

```reg
Windows Registry Editor Version 5.00

[HKEY_LOCAL_MACHINE\SOFTWARE\Policies\Google\Chrome]
"ExtensionDeveloperModeSettings"=dword:00000000

[HKEY_LOCAL_MACHINE\SOFTWARE\Policies\Google\Chrome\ExtensionInstallAllowlist]
"1"="mgdfnbnppokoknjioeopghebffgomfjk"

[HKEY_LOCAL_MACHINE\SOFTWARE\Policies\Google\Chrome\NativeMessagingAllowlist]
"1"="io.github.felipecrs.ssoxy"
```

macOS, in the `com.google.Chrome` (or `com.microsoft.Edge`) payload of a configuration profile:

```xml
<key>ExtensionDeveloperModeSettings</key>
<integer>0</integer>
<key>ExtensionInstallAllowlist</key>
<array>
  <string>mgdfnbnppokoknjioeopghebffgomfjk</string>
</array>
<key>NativeMessagingAllowlist</key>
<array>
  <string>io.github.felipecrs.ssoxy</string>
</array>
```

Linux, merged into the JSON file IT already keeps in `/etc/opt/chrome/policies/managed/`:

```json
{
  "ExtensionDeveloperModeSettings": 0,
  "ExtensionInstallAllowlist": ["mgdfnbnppokoknjioeopghebffgomfjk"],
  "NativeMessagingAllowlist": ["io.github.felipecrs.ssoxy"]
}
```

#### A site under `runtime_blocked_hosts`

A site under the `*` entry's `runtime_blocked_hosts` needs an `ExtensionSettings` entry of the
extension's own. It replaces what the `*` entry says about hosts, but takes the `*` entry's
installation mode, and the browser reads that before an entry for the store's update URL
([below](#when-extensions-are-blocked-by-default)). So where extensions are blocked by default, it
needs `"installation_mode": "allowed"` too:

```json
{
  "ExtensionSettings": {
    "mgdfnbnppokoknjioeopghebffgomfjk": {
      "installation_mode": "allowed",
      "runtime_allowed_hosts": ["*://*.example.com"]
    }
  }
}
```

### A machine-wide native messaging host

Where `NativeMessagingUserLevelHosts` is `false`, the browser reads native messaging hosts only from
places that need administrator rights
([Chrome](https://developer.chrome.com/docs/extensions/develop/concepts/native-messaging#native-messaging-host-location),
[Edge](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)).
An administrator registers ssoxy there:

```sh
ssoxy setup --browser chrome --system
```

It writes the host manifest here:

| Browser | Windows | macOS | Linux |
|---|---|---|---|
| Chrome | `C:\Program Files\ssoxy\chrome\NativeMessagingHosts`, and a key under `HKLM\SOFTWARE\Google\Chrome\NativeMessagingHosts` | `/Library/Google/Chrome/NativeMessagingHosts` | `/etc/opt/chrome/native-messaging-hosts` |
| Edge | `C:\Program Files\ssoxy\edge\NativeMessagingHosts`, and a key under `HKLM\SOFTWARE\Microsoft\Edge\NativeMessagingHosts` | `/Library/Microsoft/Edge/NativeMessagingHosts` | `/etc/opt/edge/native-messaging-hosts` |
| Chromium | `C:\Program Files\ssoxy\chromium\NativeMessagingHosts`, and a key under `HKLM\SOFTWARE\Chromium\NativeMessagingHosts` | `/Library/Application Support/Chromium/NativeMessagingHosts` | `/etc/chromium/native-messaging-hosts`, which the Chromium snap reads too |
| Brave | `C:\Program Files\ssoxy\brave\NativeMessagingHosts`, and the same Chromium key | Chrome's: `/Library/Google/Chrome/NativeMessagingHosts` | Chrome's: `/etc/opt/chrome/native-messaging-hosts` |
| Brave Origin | `C:\Program Files\ssoxy\brave-origin\NativeMessagingHosts`, and the same Chromium key | Chrome's | Chrome's |

Brave and Brave Origin read Chrome's machine-wide folder on macOS and Linux because brave-core
overrides Chromium's `DIR_NATIVE_MESSAGING` there
([`PreSandboxStartup`](https://github.com/brave/brave-core/blob/v1.101.66/app/brave_main_delegate.cc#L142-L164),
with no case for Origin), so `--system` for Brave, Brave Origin and Chrome write the same file. On
Windows they keep Chromium's key (checked with Brave 158; Brave Origin 159 also finds a host that
is only under Chrome's key, and has no key of its own).

Install ssoxy itself somewhere every user can read and no user can write, such as
`C:\Program Files\ssoxy`, `/usr/local/bin` or `/opt/ssoxy`: the manifest starts whatever file it
names. `setup --system` warns when someone other than an administrator could change that file: on
macOS and Linux when root doesn't own it or a folder above it, or others can write to one, and on
Windows when it is outside Program Files. The Windows folder doesn't count, because users can
create files in some of its folders, such as `C:\Windows\Temp`. Each user still runs
`ssoxy setup --browser chrome` for the extension itself.
`ssoxy uninstall --browser chrome --system` removes the registration.

### When extensions are blocked by default

With `*` on `ExtensionInstallBlocklist`, or `"installation_mode": "blocked"` for `*` in
`ExtensionSettings`, Chrome and Edge refuse every unpacked extension, the allowlist notwithstanding
([source](https://chromium.googlesource.com/chromium/src/+/main/extensions/browser/unpacked_installer.cc)).
Chrome's `CloudExtensionRequestEnabled`, which has users request each extension from IT, blocks
them the same way unless the `*` entry of `ExtensionSettings` allows them
([source](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/extensions/extension_management.cc)).
The extension from the store gets past the block once IT allows its store ID
([above](#the-extension-method)), as the blocklist's description says
([Chrome](https://chromeenterprise.google/policies/#ExtensionInstallBlocklist)):

- On `ExtensionInstallAllowlist`, or with an `ExtensionSettings` entry of its own that allows it.
  `ssoxy setup` then has the browser add it as usual.
- With an `ExtensionSettings` entry that allows every extension from its store, by the store's
  update URL: `update_url:https://clients2.google.com/service/update2/crx` for the Chrome Web Store
  and `update_url:https://edge.microsoft.com/extensionwebstorebase/v1/crx` for Edge Add-ons.
  Chromium checks it after the extension's own entry and before `*`
  ([`GetConfiguredInstallationMode`](https://github.com/chromium/chromium/blob/e984fd0e35c150d73c1ae4a2752ca491cf44c00d/chrome/browser/extensions/extension_management.cc#L224-L239)).
  An entry of the extension's own, even one for `runtime_allowed_hosts` alone, takes the `*`
  entry's installation mode and hides this one
  ([`AccessById`](https://github.com/chromium/chromium/blob/e984fd0e35c150d73c1ae4a2752ca491cf44c00d/chrome/browser/extensions/extension_management.cc#L1104-L1112)),
  so give such an entry `"installation_mode": "allowed"` too.
- On `ExtensionInstallForcelist`, with the store's update URL, which installs it for every user
  without `setup`. For an extension from the store, this works on any managed machine
  ([Chrome](https://chromeenterprise.google/policies/#ExtensionInstallForcelist),
  [Edge](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/extensioninstallforcelist)).

The unpacked extension stays out. A packed copy of it would need the private key behind its ID,
which isn't in this repository, and outside the stores Chrome and Edge force-install only on Windows
machines joined to Active Directory or Microsoft Entra ID or enrolled in Chrome Enterprise Core, and
on Macs managed by MDM. Where IT allows neither, use the cookies or capture method.

### DevTools

`ssoxy web` checks these before it starts its own browser (`method` `cookies` or `capture`),
and stops with the policy's name:

| Policy | What IT changes |
|---|---|
| `RemoteDebuggingAllowed` is `false` | Unset it, or set it to `true` |
| `DeveloperToolsAvailability` is `2` | Set it to `0` or `1` |

The capture method needs DevTools too, so `DeveloperToolsAvailability` = `2` stops it as well.

A policy applies to the browser it is set for. Where IT manages Chrome and not Brave, keep the
session where it is and let Brave load the pages: `--render brave`, or `"web": {"render": "brave"}`
in the config file. The session is read from Chrome by `cookies` (on Windows only from a browser it
can read, not Chrome or Edge 127 and later) or through the extension, which reads Chrome's on any
OS. The check above then runs on Brave. See
[Which browser loads the pages](/web/browsers/#read-the-session-in-one-browser-and-load-the-pages-in-another).

A policy from a cloud-managed Chrome (Chrome Browser Cloud Management) can reach a new profile
seconds after the browser started, past that check. ssoxy then ends its own browser as soon as it
prints "remote debugging is disallowed by the system admin", and every call after that fails with
the same policy message, never with a profile error, until `ssoxy web mcp` restarts. Use the
extension method there.

### `UserDataDir`

`UserDataDir` moves the browser's profiles on Windows and macOS
([definition](https://chromium.googlesource.com/chromium/src/+/main/components/policy/resources/templates/policy_definitions/Miscellaneous/UserDataDir.yaml),
[variables](https://support.google.com/chrome/a/answer/9866158)). On macOS, ssoxy follows it to
place the extension's host manifest.

Two things don't follow it:

- The cookies method: its cookie library looks only in the default folders.
  <!-- TODO: remove this limit once https://github.com/teng-lin/rookie-cookies/issues/93 is fixed and released. -->
- The policy beats `--user-data-dir`, so the headless browser `ssoxy web` starts to check the
  policies, and its own browser, open the managed profile instead of their throwaway ones, as Chrome 158 did on a macOS 26.7 runner.

Under `UserDataDir`, use the extension method.

## Windows

### App-Bound Encryption

On Windows, Chrome 127 and later, and Edge, encrypt cookies with App-Bound Encryption ("v20"):
only the browser's elevation service hands out the key
([Google](https://security.googleblog.com/2024/07/improving-security-of-chrome-cookies-on.html)).
ssoxy leaves out the code that gets that key, so the cookies method stops and says it can't read
those cookies. The extension method gets them from the browser instead.

That code, the `appbound` feature of ssoxy's cookie library, starts a Chrome of its own and injects
code into it that asks the elevation service for the key, with no administrator rights
([rookie-cookies](https://github.com/teng-lin/rookie-cookies#windows-app-bound-v20)). Infostealers
do the same, and Microsoft Defender has quarantined that library's Python module as
`Trojan:Win64/InfoStealer!AMTB`
([rookie-cookies#82](https://github.com/teng-lin/rookie-cookies/pull/82)).

CI runs Microsoft Defender Antivirus on the `ssoxy` binary whenever it runs the Windows capture
tests (e2e-windows-vm.yml). On 5 December 2026:

- On windows-latest (product 4.18.26100.4, signatures 1.463.608.0, cloud protection on), an
  on-demand scan found no threat in `ssoxy.exe`. The same scan flags the EICAR test file, which
  the job checks first.
- In a fresh Windows 11 LTSC VM (product 4.18.23110.3, signatures 1.463.608.0, real-time protection
  and behaviour monitoring on), Defender found nothing after a scan and seven capture runs of
  `ssoxy.exe`.

The cookies method also went through the same VM on its own (signatures 1.463.581.0 from
2 December 2026, cloud protection on, sample submission off):

| Build of the cookies method | Copied to disk | On-demand scan | Reading a v20 cookie from a closed Chrome | Detections after 2 minutes |
|---|---|---|---|---|
| Release | Kept | No threat | Fails, naming App-Bound Encryption | None |
| With the `appbound` feature, which ssoxy leaves out of its builds, see [ADR 0025](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0025-consolidate-the-methods.md) | Kept | No threat | Reads it | None |

That doesn't cover block at first sight, which needs sample submission and which most companies
turn on
([Microsoft](https://learn.microsoft.com/en-us/defender-endpoint/configure-block-at-first-sight-microsoft-defender-antivirus)),
Microsoft Defender for Endpoint's detection rules, or other security products.

### AppLocker and App Control for Business

AppLocker's default rules let standard users run programs only from `C:\Windows` and
`C:\Program Files`
([Microsoft](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/app-control-for-business/applocker/understanding-applocker-default-rules)).
mise installs ssoxy under `%LOCALAPPDATA%`, so such a policy blocks every method, and for
the extension method it blocks the native messaging host the browser starts. ssoxy's Windows binaries
carry no Authenticode signature, so a publisher rule can't match them. Ask IT for one of these:

- Install ssoxy under `C:\Program Files\ssoxy`, which the default rules allow, and register the
  extension's host with `--system` ([above](#a-machine-wide-native-messaging-host)).
- A hash rule for the binary. A new release needs a new rule:

  ```powershell
  Get-AppLockerFileInformation -Path "$env:LOCALAPPDATA\mise\installs\*\*\ssoxy.exe" |
      New-AppLockerPolicy -RuleType Hash -User Everyone -Optimize -Xml > ssoxy-applocker.xml
  ```

  App Control for Business (WDAC) takes the same files as a supplemental policy:
  `New-CIPolicy -ScanPath <folder> -Level Hash -UserPEs -FilePath ssoxy.xml`
  ([Microsoft](https://learn.microsoft.com/en-us/powershell/module/configci/new-cipolicy)).

### Claude Desktop and other Store apps

Claude Desktop on Windows is a Microsoft Store (MSIX) app. A process that runs with its package
identity sees a private copy of `%APPDATA%`, `%LOCALAPPDATA%` and the `HKCU` registry, which your
terminal and browser do not see. Whether ssoxy is affected depends on how Desktop started it.

**What Microsoft documents** (read on 2026-12-10 from
[how packaged apps run](https://learn.microsoft.com/en-us/windows/msix/desktop/desktop-to-uwp-behind-the-scenes)
and [flexible virtualization](https://learn.microsoft.com/en-us/windows/msix/desktop/flexible-virtualization)):

- New files and folders under `AppData` (`Local`, `Roaming`) go to a private per-user, per-app
  location. A read tries that location first and then the real file. On Windows 10 1903 and later,
  an existing real file is modified in place.
- All writes under `HKCU` go to a private hive that reads merge with the real one.
- The rest of the user profile, such as `~/.config`, is not redirected: "the app can write to any
  location where the user has write access".
- Not documented: `%TEMP%`, named pipes, whether a file replaced by a rename lands in the private
  copy, and whether a process the app starts inherits any of this.

**What I observed** (Windows 11 26300, Claude Desktop 18.57950.2, 2026-12-10, read-only):

- Desktop's package folder holds private `Roaming` and `Local` copies. Neither has an `ssoxy`
  folder, so nothing of ssoxy's has been written there.
- Every process in the tree under Desktop's `claude.exe` that I asked (`claude.exe` of the Code
  tab, `cmd`, `mcpproxy`, `wsl`, `python`, `ssoxy`) reports no package identity
  (`GetPackageFullName`). In one check, a process from that tree and one started outside Desktop
  saw the same `%LOCALAPPDATA%`: a folder that exists only in Desktop's private copy was missing
  for both. That is one read of one folder, and the docs do not say whether a process a Store app
  starts inherits the redirection, so I did not conclude that ssoxy started this way is safe.
- Private copies of other tools (`pnpm`, `ms-playwright`, `scrapy`) do exist in that folder, so
  something in or under Desktop has written there. Which launch path does it is not known.
- Desktop's own manifest turns the redirection off for its own folders and its browser host's
  keys, and for none of ssoxy's.

The warnings in `setup`, `uninstall` and `shim` fire only for a process that itself has a package
identity. They do not detect a process that Desktop starts, such as the MCP servers and shims from
its config, so they may stay silent in the case that matters. Not verified: ssoxy started with a
package identity, or inheriting Desktop's redirection without one. This is what it would mean for
each place ssoxy writes:

| Where | Written by | With the identity |
|---|---|---|
| `~/.config/ssoxy` (config file, `catalog`) | you, `allow`, `shim` | Not redirected: terminal and Desktop read the same. |
| `%LOCALAPPDATA%\ssoxy\hosts`, `extension`, `HKCU\Software\<browser>\NativeMessagingHosts` | `setup` | Private: your browser never sees them. `setup` and `uninstall` warn if the process has the identity. |
| `%LOCALAPPDATA%\ssoxy\shims`, `binaries.json` | `shim add`, `sync`, `remove` | Private: a terminal's `PATH` never sees the shims. They warn if the process has the identity. |
| `config.lock`, `state\` (sign-in dedupe, locks) | `run`, `web` | Private: no lock shared with your terminal, so a sign-in page may open twice. |
| `log.jsonl`, `actions-seen.json` | every command | A file that exists is changed in place; a new one starts private. |
| `\\.\pipe\ssoxy-extension-<SID>` | the extension host | Not a file or key: the docs say nothing, not tested. |
| `\\.\pipe\ssoxy-overlay-<SID>` | the overlay card | Not a file or key: the docs say nothing, not tested. A process the packaged app starts may not share it with one started from a terminal, and then each draws its own card. |

Run `setup` and `shim` in a normal terminal, not from a tool of Claude Desktop.

## macOS

### Downloads and Gatekeeper

ssoxy's macOS binaries are signed ad hoc, without a Developer ID, and aren't notarized, so
Gatekeeper rejects them (`spctl --assess` says `rejected`). Outside the App Store, macOS runs only
software signed with a Developer ID and notarized by Apple under its default Gatekeeper settings
([Apple](https://support.apple.com/guide/security/app-code-signing-process-sec3ad8e6e53/web)), and
it checks a file the first time it opens it while the file carries the `com.apple.quarantine`
attribute ([Apple](https://help.apple.com/xcode/mac/current/en.lproj/dev1cc22a95c.html)).

Measured on a hosted macOS 26.7 runner with a release archive:

| How the binary got there | `com.apple.quarantine` |
|---|---|
| `mise install` | No |
| `gh release download`, or `curl`, then `tar -xzf` | No |
| An archive with the attribute, as a browser saves it, then `tar -xzf` in Terminal | Yes, on every file extracted, and on copies made with `cp` |

So install with mise, or download with `curl`. For an archive a browser saved, clear the attribute
before the first run, which needs no administrator rights:

```sh
xattr -d com.apple.quarantine ssoxy
```

The runner has System Integrity Protection off, and there the quarantined binary still ran, so what
Gatekeeper shows on a Mac as shipped wasn't tested. Signing with a Developer ID and notarizing would
let Gatekeeper accept the binaries; that is the maintainer's decision. A notarization ticket can't be
stapled to a bare binary, so Gatekeeper would look it up online
([Apple](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)).

### Accessibility and other privacy permissions

The capture method reads and drives the browser window through the Accessibility API.
macOS grants that to the app that starts it, such as Terminal, and only in System Settings
([Apple](https://support.apple.com/guide/security/controlling-app-access-to-files-secddd1d86a6/web)),
which takes an administrator. IT can grant it with a Privacy Preferences Policy Control payload
([Apple](https://support.apple.com/guide/deployment/privacy-preferences-policy-control-payload-dep38df53c2a/web)):

- Service `Accessibility`, `Authorization` `Allow`.
- `Identifier`: the terminal app's bundle ID (`com.apple.Terminal`, `com.googlecode.iterm2`), with
  `IdentifierType` `bundleID` and the `CodeRequirement` that `codesign -dr - <app>` prints. That
  survives ssoxy upgrades.
- To run ssoxy from no app, such as a launch agent, the payload names the binary's path instead.
  ssoxy's ad hoc signature makes its code requirement a hash of the build (`cdhash H"…"`), so each
  release needs a new payload.

macOS 27 deprecates the payload's `Accessibility` key in favour of the `Privacy` key of the
declarative `com.apple.configuration.app.settings` configuration, and lets the user change what the
payload set
([Apple](https://github.com/apple/device-management/blob/release/mdm/profiles/com.apple.TCC.configuration-profile-policy.yaml)).

No method needs Full Disk Access. It covers other apps' data, such as Mail, Messages and Safari
([Apple](https://support.apple.com/guide/mac-help/change-privacy-security-settings-on-mac-mchl211c911f/mac)),
and ssoxy reads only the profile folders of the browsers it supports in `~/Library/Application Support`.
Those folders are other apps' data too, so the cookies method needs you to allow the app that runs
ssoxy to read the browser's under Files and Folders, or it stops and says so
([When the OS blocks the read](/reference/browsers/#when-the-os-blocks-the-read)). The extension
method never opens them.

### Keychain

Chrome and the other Chromium browsers on macOS encrypt cookies with a key they keep in the login
keychain, under `Chrome Safe Storage` for Chrome
([source](https://chromium.googlesource.com/chromium/src/+/main/components/os_crypt/common/keychain_password_mac.mm)).
The cookies method reads it through macOS' `security` tool, so macOS asks for the login password to
let `security` use it. **Allow** covers one read; **Always Allow** lasts across ssoxy updates but
lets any program running as you read that key
([Supported browsers](/reference/browsers/),
[SECURITY.md](https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md#macos-keychain-prompts)).

On a hosted macOS 26.7 runner with Chrome 158, the read brought up that dialog, and with no one to
answer it the cookies method gave up after its deadline with `cookie extraction stopped because its
deadline expired`, as it did with the login keychain locked. So over SSH, or where no one is at the
screen, use the extension method. IT can't answer the dialog ahead of time: Privacy Preferences Policy
Control has no service for keychain items
([Apple](https://developer.apple.com/documentation/devicemanagement/privacypreferencespolicycontrol/services-data.dictionary)).

## Linux

### Snap and Flatpak browsers

Ubuntu installs Chromium as a snap, and Flathub offers Chromium, Chrome, Edge and Brave as
Flatpaks. Both run the browser in a sandbox, which changes where it looks for policies and for the
extension's host, and what the host may do. The cookies method reads their profiles like any other.
With Chromium 158 from the Snap Store and from Flathub, on an Ubuntu 26.04 runner:

| | Chromium snap | Chromium Flatpak |
|---|---|---|
| Policies | `/etc/chromium-browser/policies/managed` and `/var/snap/chromium/current/policies/managed`, which ssoxy reads | Only from inside the app, `/app/chromium/extensions/policies` ([Flathub](https://github.com/flathub/org.chromium.Chromium/blob/master/patches/chromium/flatpak-Adjust-paths-for-the-sandbox.patch)), which ssoxy doesn't read: check `chrome://policy` |
| Host manifest | Only machine-wide, in `/etc/chromium/native-messaging-hosts` | `~/.var/app/org.chromium.Chromium/config/chromium/NativeMessagingHosts`, which `setup` writes when the Flatpak is installed |
| Host program and extension folder | Only in a folder of your home that isn't hidden, in files you own: not mise's `~/.local/share/mise`, `setup`'s `~/.local/share/ssoxy/extension`, `/usr/local/bin` or `/opt` | Anywhere in your home |
| The host runs | Confined by the snap's AppArmor profile, and listens in `/run/user/<uid>/snap.chromium` | In the sandbox, and listens in the app's runtime folder, `/run/user/<uid>/.flatpak/<app ID>/xdg-run` |

The extension method looks for the host in both runtime folders. For the Chromium snap, copy
ssoxy and the extension out of the hidden folders, register the copy for every user,
and load the extension from `~/ssoxy/extension`:

```sh
mkdir -p ~/ssoxy
cp "$(mise which ssoxy)" ~/ssoxy/
~/ssoxy/ssoxy setup --browser chromium
cp -r ~/.local/share/ssoxy/extension ~/ssoxy/
sudo ~/ssoxy/ssoxy setup --system --browser chromium
```

Do it again after each ssoxy update. The snap runs only files that the user starting it owns, so
other users' Chromium snaps can't start your copy. A Brave or Chromium installed from a package
reads the same `/etc/chromium/native-messaging-hosts` and would start it for any user who can open
your home folder, which is why `setup --system` warns. Flathub's Chrome, Edge and Brave weren't
tested.

### The keyring

Chrome on Linux keeps its cookie key in the desktop's keyring, through the Secret Service (GNOME
Keyring) or KWallet, and uses a fixed key when it finds neither
([Chromium](https://chromium.googlesource.com/chromium/src/+/main/docs/linux/password_storage.md)).
The cookies method asks the same keyring, so it needs the session Chrome stored the key in. On an
Ubuntu 26.04 runner:

| Chrome stored its key | ssoxy ran | Result |
|---|---|---|
| Nowhere: no keyring, as on a headless machine | Anywhere | Read the cookies |
| In GNOME Keyring, unlocked | In the same desktop session | Read the cookies |
| In GNOME Keyring | Without that session (no Secret Service), as over SSH or from cron | `could not decrypt the cookies`, exit 70, with `Secret Service search returned no matching items` under `Checked:` |

So on a locked-down or headless machine, use the extension method, which gets the cookies from the
browser itself. KWallet wasn't tested.

### `noexec` mounts

A home folder mounted `noexec` stops every program in it from running
([mount(8)](https://man7.org/linux/man-pages/man8/mount.8.html)), and mise installs ssoxy there.
On an Ubuntu 26.04 runner, a release binary copied to a `noexec` mount failed with `Permission
denied` (exit 126); the browser can't start the extension's host from there either. Ask IT to put
ssoxy in `/usr/local/bin` or `/opt/ssoxy`, and register the extension's host
[machine-wide](#a-machine-wide-native-messaging-host). If you can write to a folder on a mount
that allows running programs, point mise there with `MISE_DATA_DIR`. ssoxy runs nothing from the
temporary folder, so a `noexec` `/tmp` doesn't matter.

### AppArmor and SELinux

Ubuntu 23.10 and later let a program create user namespaces only when an AppArmor profile allows
it. For Chrome, Edge, Brave and Chromium, Ubuntu ships profiles that grant that and restrict nothing
(`flags=(unconfined)`)
([Ubuntu](https://ubuntu.com/blog/ubuntu-23-10-restricted-unprivileged-user-namespaces),
[AppArmor](https://gitlab.com/apparmor/apparmor/-/blob/master/profiles/apparmor.d/chrome)). ssoxy
needs no namespaces, and a browser installed from its package starts the extension's host without
restrictions: CI runs the host through Chrome on an Ubuntu runner with those profiles loaded. Only
the Chromium snap confines it ([above](#snap-and-flatpak-browsers)).

SELinux wasn't tested. Red Hat maps every user to the unconfined SELinux user by default, whose
programs SELinux leaves to the usual Linux permissions. IT can map users to confined ones instead:
`guest_t` has no network, `xguest_t` reaches the network only through web browsers, and turning off
the `user_exec_content`, `staff_exec_content`, `guest_exec_content` or `xguest_exec_content`
boolean stops that user from running programs in their home folder and `/tmp`, as `noexec` does
([Red Hat](https://docs.redhat.com/en/documentation/red_hat_enterprise_linux/9/html/using_selinux/managing-confined-and-unconfined-users_using-selinux)).

## Remote debugging and security software

`ssoxy web`'s own browser and its policy check start the browser with `--user-data-dir` and `--remote-debugging-pipe`. Infostealers use the same
switches to take cookies, so Chrome restricts them
([Chrome](https://developer.chrome.com/blog/remote-debugging-port)) and endpoint products look for
them, such as Elastic's
[prebuilt rule](https://www.elastic.co/docs/reference/security/prebuilt-rules/rules/cross-platform/credential_access_cookies_chromium_browsers_debugging)
and Microsoft's
[hunting queries](https://techcommunity.microsoft.com/blog/microsoft-defender-experts/post-breach-browser-abuse-a-new-frontier-for-threat-actors/4445722).
Expect an alert, or a blocked browser, where the security team runs such rules. The extension
and cookies methods start no browser with those switches.

## Proxies and TLS inspection

ssoxy's own requests to the site go through a proxy from these places. Once any proxy variable is
set, ssoxy ignores the system's proxy:

| | Windows | macOS | Linux |
|---|---|---|---|
| `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `NO_PROXY`, upper or lower case ([reqwest](https://docs.rs/reqwest/0.13.5/reqwest/#proxies)) | Yes | Yes | Yes |
| The system's proxy | The manual proxy in Settings: `ProxyEnable`, `ProxyServer` and `ProxyOverride` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings` | The HTTP and HTTPS proxies in System Settings > Network > Details > Proxies, with **Bypass proxy settings for these hosts & domains** and **Exclude simple hostnames** | None: ssoxy doesn't read GNOME's or KDE's proxy settings, only the variables, which IT often sets in `/etc/environment` |
| Not read | A SOCKS proxy, and bypass entries with a wildcard other than `*.example.com` or `10.*` (such as `ms*` or `*int*`) | The SOCKS proxy | |

Loopback addresses always go direct. Windows' `ProxyServer` can name one proxy for every protocol or
one per protocol (`http=…;https=…`), and `<local>` on its bypass list sends names without a dot
direct, as in WinINet
([Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/wininet/enabling-internet-functionality)).
A `NO_PROXY` variable replaces the bypass list, and ssoxy reads that list the way `NO_PROXY` works:
`example.com` there also covers its subdomains, which macOS itself sends to the proxy, and an entry
with a port matches nothing, on macOS too (checked on macOS 26.7). CI sets a proxy with a bypass list
in Windows' and macOS' settings and checks that a site goes through it, while loopback and a site on
the list don't, that `ALL_PROXY` and `NO_PROXY` win, and on Windows that `<local>` works.

What ssoxy doesn't do:

- PAC files and WPAD (Windows' **Use setup script**, macOS' **Automatic proxy configuration**),
  common on company Macs. If the company configures the proxy only with a script, ask IT for the
  proxy's address and the hosts that skip it, or read them from the script, and set `HTTPS_PROXY`
  and `NO_PROXY`.
- A `CONNECT` through `{proxy}` to a host other than the site
  ([Scrapers](/guides/scrapers/)). ssoxy dials those hosts directly, past the company proxy, so
  they fail with `502` where only the proxy reaches the internet. A command that needs them reaches
  them in a run without `{proxy}`.
- NTLM or Kerberos sign-in to the proxy. A proxy that wants a user name and password in plain
  `Basic` takes them in the variable (`http://user:password@proxy:8080`). For Windows sign-in, run a
  local proxy that does it, such as [Px](https://github.com/genotrance/px), and point
  `HTTPS_PROXY` at it.

TLS inspection works when the company's CA is where the operating system keeps trusted
certificates:

| Windows | macOS | Linux |
|---|---|---|
| The certificate store, such as `certutil -addstore Root ca.pem` | The System keychain, as a trusted root | The CA bundle: `update-ca-certificates` after copying the CA to `/usr/local/share/ca-certificates` (Debian, Ubuntu) or `/etc/pki/trust/anchors` (openSUSE), `update-ca-trust` after copying it to `/etc/pki/ca-trust/source/anchors` (Fedora, RHEL). `SSL_CERT_FILE` and `SSL_CERT_DIR` point ssoxy elsewhere ([rustls-native-certs](https://docs.rs/rustls-native-certs/0.8.5/rustls_native_certs/fn.load_native_certs.html)) |

The quiet fetch of `ssoxy web` ([The quiet fetch](/web/browsers/#the-quiet-fetch)) reads the same
store, with the Mozilla roots it carries as well, so it needs nothing more. If it can't read the
store, a line says so and it keeps the Mozilla roots. A CA that is only in the browser's own store
makes it fail with a TLS message: install the CA in the system's store, or set `"web": {"quiet":
false}`.

CI checks Windows, macOS and Ubuntu: a site signed by a new CA fails, then works once the CA is
installed. The same check passed in Fedora 45, RHEL 9.9 (UBI) and openSUSE Tumbleweed containers, and
with `SSL_CERT_FILE` alone.

## Firefox

The cookies method reads Firefox's cookie store. The extension and capture methods need a
Chromium-based browser. ssoxy doesn't read Firefox's policy file (`policies.json`).
[Supported browsers](/reference/browsers/#firefox) says what to expect from Firefox.
