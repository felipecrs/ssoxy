# ssoxy on company machines

A company laptop adds rules ssoxy has to live with: no administrator rights, browser policies,
security software, application control and a corporate proxy. Each section below says which ssoxy
method still works and what to ask IT for, with the setting ready to paste. When a browser policy is
the problem, `ssoxy-extension install` and `ssoxy-extension run` also name the policy and the change
IT would make.

| Situation | Works without IT | Ask IT for |
|---|---|---|
| [No administrator rights](#no-administrator-rights) | Every method installs and runs per user | macOS: the Accessibility permission for `ssoxy-ui` and `ssoxy-capture` |
| [Managed Chrome or Edge](#managed-chrome-and-edge) | Depends on the policies; `install` names them | The policy change it prints |
| [Security software](#security-software) | `ssoxy-extension`, `ssoxy-cookies` (release build) | An exception, if it flags `ssoxy-devtools`, `ssoxy-browser` or the `app-bound` build |
| [Application control](#applocker-and-app-control-for-business) | Nothing it blocks | ssoxy in Program Files, or a hash rule |
| [Proxy and TLS inspection](#proxies-and-tls-inspection) | Windows' manual proxy, `HTTPS_PROXY` everywhere, the company CA | A local proxy for NTLM or Kerberos proxy sign-in |
| [Firefox](#firefox) | Not supported yet | |

## No administrator rights

mise installs ssoxy in your home folder, and a release archive can go there too. No method needs
administrator rights to run.

- `ssoxy-cookies` reads the cookie store of any supported browser on Linux and macOS. On Windows,
  Chrome and Edge encrypt cookies with App-Bound Encryption, which the release build can't read
  (see [App-Bound Encryption](#app-bound-encryption)), so use `ssoxy-extension` with them.
- `ssoxy-extension install` registers its native messaging host for your user only (`HKCU` on
  Windows, the browser's data folder in your home on macOS and Linux). Loading the extension
  unpacked needs Developer mode, which policies can turn off (next section).
- `ssoxy-browser` and `ssoxy-devtools --devtools running` use your browser's remote debugging,
  which you turn on yourself at `chrome://inspect/#remote-debugging` unless a policy forbids it.
  `--devtools dedicated` starts a browser profile of its own.
- `ssoxy-ui` and `ssoxy-capture` need the Accessibility permission on macOS for the app that runs
  them. Granting it there takes an administrator. IT can grant it with a Privacy Preferences Policy
  Control profile for that app's bundle ID and the `Accessibility` service
  ([Apple](https://support.apple.com/guide/deployment/privacy-preferences-policy-control-payload-dep38df53c2a/web)).

## Managed Chrome and Edge

`chrome://policy` (`edge://policy` in Edge) lists every policy in force. ssoxy reads the ones that
matter from where IT puts them: `HKLM` and `HKCU\SOFTWARE\Policies\<vendor>` on Windows,
`/Library/Managed Preferences` on macOS, and `/etc/opt/chrome/policies/managed`,
`/etc/opt/edge/policies/managed`, `/etc/chromium/policies/managed` or
`/etc/brave/policies/managed` on Linux. Policies the browser fetches from a cloud console (Chrome
Enterprise Core, the Microsoft Edge management service) never reach those places. ssoxy can't see
them, but `chrome://policy` can.

### The extension method

Each row is a policy `ssoxy-extension install` checks, with the fix it prints. All of them are in
Chrome's [policy list](https://chromeenterprise.google/policies/) and
[Edge's](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-policies).

| Policy | Effect | What IT changes |
|---|---|---|
| `ExtensionInstallBlocklist` contains `*`, or `ExtensionSettings` blocks `*` | No unpacked extension loads, even one on the allowlist | See [When extensions are blocked by default](#when-extensions-are-blocked-by-default) |
| `ExtensionInstallBlocklist` contains `mgdfnbnppokoknjioeopghebffgomfjk` | The extension can't load | Remove it |
| `ExtensionDeveloperModeSettings` is `1`, or `DeveloperToolsAvailability` is `2` while it's unset | No Developer mode, so no unpacked extension | `ExtensionDeveloperModeSettings` = `0` |
| `NativeMessagingBlocklist` contains `*` or `io.github.felipecrs.ssoxy` | The extension can't reach ssoxy | Add `io.github.felipecrs.ssoxy` to `NativeMessagingAllowlist` |
| `NativeMessagingUserLevelHosts` is `false` | Your own registration is ignored | Register the host machine-wide ([below](#a-machine-wide-native-messaging-host)) |
| `ExtensionSettings` lists the site under `runtime_blocked_hosts` | The extension can't read that site's cookies | Add the site to `runtime_allowed_hosts` in an entry for the extension |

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

A site under `runtime_blocked_hosts` needs an `ExtensionSettings` entry of the extension's own. It
replaces what the `*` entry says about hosts:

```json
{
  "ExtensionSettings": {
    "mgdfnbnppokoknjioeopghebffgomfjk": {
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
ssoxy-extension install --browser chrome --system
```

It writes the host manifest to `C:\Program Files\ssoxy\<browser>\NativeMessagingHosts` with a key
under `HKLM\SOFTWARE\<vendor>\NativeMessagingHosts` on Windows, and to the browser's folder under
`/Library` on macOS or `/etc` on Linux. Install `ssoxy-extension` itself somewhere every user can
read and no user can write, such as `C:\Program Files\ssoxy`: the manifest starts whatever file it
names, and `install --system` warns when that file is in a home folder. Each user still loads the
extension and runs `ssoxy-extension install --browser chrome` for the extension's files.
`ssoxy-extension uninstall --browser chrome --system` removes the registration.

### When extensions are blocked by default

With `*` on `ExtensionInstallBlocklist`, or `"installation_mode": "blocked"` for `*` in
`ExtensionSettings`, Chrome and Edge refuse every unpacked extension, the allowlist notwithstanding
([source](https://chromium.googlesource.com/chromium/src/+/main/extensions/browser/unpacked_installer.cc)).
Only a packed extension IT force-installs with `ExtensionInstallForcelist` gets in. Today that
doesn't work for ssoxy:

- A packed copy keeps the ID `mgdfnbnppokoknjioeopghebffgomfjk`, which ssoxy's native messaging host
  accepts, only when signed with the private key behind it. That key isn't in this repository.
- Outside the Chrome Web Store, Chrome force-installs only on Windows machines joined to Active
  Directory or Microsoft Entra ID or enrolled in Chrome Enterprise Core, and on Macs managed by MDM
  ([Chrome](https://chromeenterprise.google/policies/#ExtensionInstallForcelist)). Edge's rule is
  the same with the Edge Add-ons site
  ([Edge](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/extensioninstallforcelist)).

On such a machine, use `ssoxy-cookies` or `ssoxy-ui`, or ask IT to lift the default block.

A listing in the Chrome Web Store and Edge Add-ons would change this. IT could allow or force-install
the extension by its ID on any managed machine, users could install it without Developer mode, and
it would update on its own. The maintainer hasn't decided on it. To keep today's ID, the first upload
needs that same private key
([Chrome](https://developer.chrome.com/docs/extensions/reference/manifest/key)); without it the
store assigns a new ID, which the native messaging host would have to accept as well.

### The DevTools and browser methods

`ssoxy-devtools` and `ssoxy-browser` check these first and stop with the policy's name:

| Policy | What IT changes |
|---|---|
| `RemoteDebuggingAllowed` is `false` | Unset it, or set it to `true` |
| `DeveloperToolsAvailability` is `2` | Set it to `0` or `1` |

`ssoxy-capture` needs DevTools too, so `DeveloperToolsAvailability` = `2` stops it as well.

### `UserDataDir`

`UserDataDir` moves the browser's profiles on Windows and macOS
([definition](https://chromium.googlesource.com/chromium/src/+/main/components/policy/resources/templates/policy_definitions/Miscellaneous/UserDataDir.yaml),
[variables](https://support.google.com/chrome/a/answer/9866158)). ssoxy follows it to find a
running browser's DevTools port and, on macOS, to place the extension's host manifest.

Two things don't follow it yet:

- `ssoxy-cookies`: its cookie library looks only in the default folders.
  <!-- TODO: link the rookie-cookies issue once it is filed (draft in upstream-rookie-userdatadir.md). -->
- The policy beats `--user-data-dir`, so the headless browser `ssoxy-devtools` and `ssoxy-browser`
  start to check the policies, and the profile of `ssoxy-devtools --devtools dedicated`, open the
  managed profile instead of a throwaway one. CI checks that Chrome does this on macOS.

Under `UserDataDir`, use `ssoxy-extension`.

## Security software

### App-Bound Encryption

On Windows, Chrome 127 and later, and Edge, encrypt cookies with App-Bound Encryption ("v20"):
only the browser's elevation service hands out the key
([Google](https://security.googleblog.com/2024/07/improving-security-of-chrome-cookies-on.html)).
The release build of `ssoxy-cookies` leaves out the code that gets that key, so it stops and says
it can't read those cookies. `ssoxy-extension` gets them from the browser instead.

A build with the `app-bound` feature reads them from Chrome. Its cookie library starts a Chrome of
its own and injects code into it that asks the elevation service for the key, with no
administrator rights
([rookie-cookies](https://github.com/teng-lin/rookie-cookies#windows-app-bound-v20)). Infostealers
do the same, and Microsoft Defender has quarantined that library's Python module as
`Trojan:Win64/InfoStealer!AMTB`
([rookie-cookies#82](https://github.com/teng-lin/rookie-cookies/pull/82)).

ssoxy's own builds went through Microsoft Defender Antivirus in a fresh Windows 11 LTSC VM:
product 4.18.23110.3, signatures 1.463.581.0 from 2 December 2026, real-time protection,
behaviour monitoring and cloud protection on, sample submission off.

| Build of `ssoxy-cookies.exe` | Copied to disk | On-demand scan | Reading a v20 cookie from a closed Chrome | Detections after 2 minutes |
|---|---|---|---|---|
| Release | Kept | No threat | Fails, naming App-Bound Encryption | None |
| `--features app-bound` | Kept | No threat | Reads it | None |

That doesn't cover block at first sight, which needs sample submission and which most companies
turn on
([Microsoft](https://learn.microsoft.com/en-us/defender-endpoint/configure-block-at-first-sight-microsoft-defender-antivirus)),
Microsoft Defender for Endpoint's detection rules, or other security products. Ask the security team before running the
`app-bound` build on a company machine, or use `ssoxy-extension`.

### Remote debugging

`ssoxy-devtools --devtools dedicated` and the policy check of `ssoxy-devtools` and `ssoxy-browser`
start the browser with `--user-data-dir` and `--remote-debugging-pipe`. Infostealers use the same
switches to take cookies, so Chrome restricts them
([Chrome](https://developer.chrome.com/blog/remote-debugging-port)) and endpoint products look for
them, such as Elastic's
[prebuilt rule](https://www.elastic.co/docs/reference/security/prebuilt-rules/rules/cross-platform/credential_access_cookies_chromium_browsers_debugging)
and Microsoft's
[hunting queries](https://techcommunity.microsoft.com/blog/microsoft-defender-experts/post-breach-browser-abuse-a-new-frontier-for-threat-actors/4445722).
Expect an alert, or a blocked browser, where the security team runs such rules. `ssoxy-extension`
and `ssoxy-cookies` start no browser with those switches.

## AppLocker and App Control for Business

AppLocker's default rules let standard users run programs only from `C:\Windows` and
`C:\Program Files`
([Microsoft](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/app-control-for-business/applocker/understanding-applocker-default-rules)).
mise installs ssoxy under `%LOCALAPPDATA%`, so such a policy blocks every method, and for
`ssoxy-extension` it blocks the native messaging host the browser starts. ssoxy's Windows binaries
carry no Authenticode signature, so a publisher rule can't match them. Ask IT for one of these:

- Install ssoxy under `C:\Program Files\ssoxy`, which the default rules allow, and register the
  extension's host with `--system` ([above](#a-machine-wide-native-messaging-host)).
- A hash rule for each binary. A new release needs new rules:

  ```powershell
  Get-AppLockerFileInformation -Path "$env:LOCALAPPDATA\mise\installs\*\*\ssoxy-*.exe" |
      New-AppLockerPolicy -RuleType Hash -User Everyone -Optimize -Xml > ssoxy-applocker.xml
  ```

  App Control for Business (WDAC) takes the same files as a supplemental policy:
  `New-CIPolicy -ScanPath <folder> -Level Hash -UserPEs -FilePath ssoxy.xml`
  ([Microsoft](https://learn.microsoft.com/en-us/powershell/module/configci/new-cipolicy)).

## Proxies and TLS inspection

ssoxy's own requests to the site go through:

- `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`, upper or lower case, on every platform
  ([reqwest](https://docs.rs/reqwest/0.13.5/reqwest/#proxies)). They win over the system settings.
- On Windows, the manual proxy in Settings (`ProxyEnable`, `ProxyServer` and `ProxyOverride` under
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings`) when no variable is set.
- On macOS, only the variables for now: the system proxy reader ssoxy builds on skips the bypass
  list, so it would send internal sites to the proxy.
  <!-- TODO: read the macOS system proxy too once https://github.com/hyperium/hyper-util/pull/349 is merged and released. -->

What ssoxy doesn't do:

- PAC files and WPAD. If the company configures the proxy with a script, ask IT for the proxy's
  address, or read it from the script, and set `HTTPS_PROXY`.
- NTLM or Kerberos sign-in to the proxy. A proxy that wants a user name and password in plain
  `Basic` takes them in the variable (`http://user:password@proxy:8080`). For Windows sign-in, run a
  local proxy that does it, such as [Px](https://github.com/genotrance/px), and point
  `HTTPS_PROXY` at it.
- A Windows `ProxyServer` with one proxy per protocol (`http=…;https=…`), and the `<local>` entry
  in the bypass list, which Windows uses to skip single-label names and its own machine. Set
  `NO_PROXY=localhost,127.0.0.1,::1` and list such hosts in it, or set `HTTPS_PROXY`.
  <!-- TODO: drop the <local> advice once https://github.com/hyperium/hyper-util/pull/280 is merged and released (https://github.com/seanmonstar/reqwest/issues/2873). -->

TLS inspection works when the company's CA is where the operating system keeps trusted
certificates: the Windows certificate store, the macOS keychain, or Linux's CA bundle, which
`SSL_CERT_FILE` and `SSL_CERT_DIR` can point elsewhere
([rustls-native-certs](https://docs.rs/rustls-native-certs/0.8.5/rustls_native_certs/fn.load_native_certs.html)).
CI checks each: a site signed by a new CA fails, then works once the CA is installed, and Windows'
proxy setting and its bypass list are honored.

## Firefox

ssoxy reads Chromium browsers only. Firefox support is in the works, and this page will cover its
policies (`policies.json`) when it lands.
