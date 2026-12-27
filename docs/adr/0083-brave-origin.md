# ADR 0083: Brave Origin is a browser of its own

Status: accepted (2026-12-17). Builds on ADR 0028 (one extension endpoint per browser), ADR 0029
(each method has one job) and ADR 0002 (the host can't tell which browser started it).

## Context

Brave Origin is Brave with features removed. It comes in two forms: an upgrade in place of an
installed Brave, which is the same install and the same folders as before (ssoxy already treats it
as Brave), and a standalone build that installs beside Brave. This is about the second.

What brave-core v1.101.66 (the tag of the Brave Origin 159.1.101.66 installed on the PC where this
was measured) and that install say about the standalone build:

| | Brave | Brave Origin | Source |
|---|---|---|---|
| Windows install folder | `...\BraveSoftware\Brave-Browser\Application` | `...\BraveSoftware\Brave-Origin\Application` | [`kProductPathName`](https://github.com/brave/brave-core/blob/v1.101.66/chromium_src/chrome/install_static/chromium_install_modes.h#L31-L37), "to allow side-by-side installation"; read from the disk |
| Windows user data | `%LOCALAPPDATA%\BraveSoftware\Brave-Browser\User Data` | `...\Brave-Origin\User Data` | the same constant |
| Linux user data | `~/.config/BraveSoftware/Brave-Browser` | `~/.config/BraveSoftware/Brave-Origin` | [`chrome_paths_linux.cc`](https://github.com/brave/brave-core/blob/v1.101.66/chromium_src/chrome/common/chrome_paths_linux.cc#L27-L29) |
| Linux package, launcher | `brave-browser` | `brave-origin`, `/opt/brave.com/brave-origin` | [`config.gni`](https://github.com/brave/brave-core/blob/v1.101.66/build/config.gni#L70-L80), [`chromium-browser.info`](https://github.com/brave/brave-core/blob/v1.101.66/chromium_src/chrome/installer/linux/common/brave-origin/chromium-browser.info) |
| macOS app, bundle ID | `Brave Browser.app`, `com.brave.Browser` | `Brave Origin.app`, `com.brave.Browser.origin` | [`BRANDING`](https://github.com/brave/brave-core/blob/v1.101.66/app/theme/brave_origin/BRANDING#L8) |
| Process name on Windows | `brave.exe` | `brave.exe` | measured |
| Extension's `brands`, `navigator.brave` | Brave, Chromium, `object` | the same | measured, headless, both 159 |
| Native messaging host lookup (Windows) | Chromium's key, else Chrome's | the same | measured below |
| Policy key (Windows), folder (Linux) | `Policies\BraveSoftware\Brave`, `/etc/brave/policies` | the same | [`user_data_dir.cc`](https://github.com/brave/brave-core/blob/v1.101.66/chromium_src/chrome/install_static/user_data_dir.cc#L36-L38), [`brave_main_delegate.cc`](https://github.com/brave/brave-core/blob/v1.101.66/app/brave_main_delegate.cc#L141-L170) |
| Native messaging folders (macOS, Linux) | Chrome's | Chrome's (user folder on Linux: its own data folder) | [`brave_main_delegate.cc`](https://github.com/brave/brave-core/blob/v1.101.66/app/brave_main_delegate.cc#L141-L170), with no case for Origin |

No Flathub or Snap package of Brave Origin exists (both answered 404 on 2026-12-17).

Measured on 2026-12-17 on Windows 11, headless (`--headless=new`) on throwaway user data folders, so
nothing of the real profiles was read or started:

- Brave Origin and Brave 159 answer the same to a page and to an extension: `brands` are Brave,
  Chromium and a random one, and `navigator.brave.isBrave()` is true. The unchanged extension
  therefore says `brave` in Brave Origin (`browserId()`, ADR 0028). The extension itself, loaded
  into both by `crates/extension/tests/brands.rs`, said `brave` in both.
- An extension of each browser asked Chromium for the host `io.github.felipecrs/ssoxy` and for one that
  is registered only under Chrome's key: both answered "forbidden" (the extension isn't in the
  host's `allowed_origins`, which means the host was found), and a host that isn't registered
  answered "not found". Brave Origin needs no key of its own, and finds a host that is only under
  Chrome's key. That it also reads Chromium's key first needs a write to the registry of the PC, and
  rests on [`launch_context_win.cc`](https://chromium.googlesource.com/chromium/src/+/refs/tags/159.0.8154.107/chrome/browser/extensions/api/messaging/launch_context_win.cc#L65-L83).
- Windows starts a host through `cmd.exe /d /s /c`, unless the `NativeHostsExecutablesLaunchDirectly`
  policy says to start it directly
  ([`launch_context_win.cc`](https://chromium.googlesource.com/chromium/src/+/refs/tags/159.0.8154.107/chrome/browser/extensions/api/messaging/launch_context_win.cc#L265-L286)).
  The host that the running Brave Origin of the PC started has `cmd.exe` as its parent and the
  `Brave-Origin\Application\brave.exe` as the parent of that.
- Brave Origin's `Local State` has the `os_crypt.encrypted_key` that DPAPI protects, with no
  `app_bound_encrypted_key`, so its cookies are "v10" ones, like Brave's.
  [rookie-cookies](https://github.com/teng-lin/rookie-cookies) 0.6.0 reads only the browsers in its
  own list, which has no Brave Origin and no way to add one. Its direct-path API
  (`extract_from_path`) reads any Chromium profile given the database and `Local State`.

## Decision

**Brave Origin is a `BrowserKind` of its own, `brave-origin`**, not a flavor of Brave. It has
another install folder, profile folder, launcher and bundle ID, and runs side by side with Brave:
a user can have both, with a session in each. Taking it for Brave would read the other one's
profile or start the other one's browser, and `--browser brave` could not name which one is meant.
The kind finds the install, the profile folder, the launcher and the screen reader's app name (its
`IDS_PRODUCT_NAME` is "Brave Origin"). It shares what the source says it shares: the policy
locations, the Keychain and keyring item, the Chrome Web Store, the `brave` scheme of `brave://`.

**The host tells the two apart by the program that started it, and the extension doesn't change.**
The extension says `brave` in both (ADR 0028), and Windows names both `brave.exe`. When the
extension says `brave`, the host takes the path of the program that started it (Windows: the parent
process, or the one behind a `cmd.exe`; Linux: `/proc/<ppid>/exe`; macOS: `proc_pidpath`) and says
`brave-origin` when the path has the layout of one of its installs, in any case and with `-Beta` or
another channel after the name: Windows `...\Brave-Origin\Application\brave.exe`, Linux the
executable's own folder `brave-origin` (`/opt/brave.com/brave-origin/brave`, the AUR's
`/opt/brave-origin-bin/brave`), macOS a `Brave Origin.app` bundle in the path. A folder named
`brave-origin` anywhere else above the file does not count. The rule is applied to any path string
whatever the OS: no real install has the shape of another OS's, so it does no harm. Anything it
can't learn, such as a sandbox hiding the process, leaves it as the extension said: `brave`. That is
the same call as before, so nothing that worked stops working. The host's `ready` answer names
`brave-origin`, the popup shows that name, and the endpoint is the one `--browser brave-origin`
looks for.

**`ssoxy setup --browser brave-origin` and `uninstall` act as for Brave, on the same places.**
Windows: its own manifest under ssoxy's data folder and the registry key Brave and Chromium read
(`HKCU\Software\Chromium\NativeMessagingHosts`); `uninstall` removes the key only when no other
browser that shares it still has a manifest. macOS and Linux (machine-wide): Chrome's folder, as
brave-core points it, which Brave, Brave Origin and Chrome share, and `uninstall` warns about the
others as it does for Brave and Chrome. Linux (user): Brave Origin's own data folder. The store
entry is the Chrome Web Store's, under the same `Google\Chrome` key as Brave's. That Brave Origin
reads that key is from the source and was not run.

**A browser has the host when it can read one, whoever set it up.** On Windows the `setup` check and
the dashboard count a manifest written for another browser whose key this one looks in: Chromium's
then Chrome's for Brave, Brave Origin and Chromium
([`launch_context_win.cc`](https://chromium.googlesource.com/chromium/src/+/refs/tags/159.0.8154.107/chrome/browser/extensions/api/messaging/launch_context_win.cc#L65-L83)),
and Edge's own before those two
([Microsoft](https://learn.microsoft.com/en-us/microsoft-edge/extensions/developer-guide/native-messaging)).
Before, Brave Origin connected through Brave's registration was "not registered" and listed as
missing. Such a browser isn't taken as set up, so nothing is missing for it unless `ssoxy web` uses
it. `uninstall` names the installed ones that no longer find the host; it doesn't keep a key for
them, which is the registration it was asked to remove.

**The cookies method reads Brave Origin with a small module of its own, in `crates/cookies`**, which
lists the profiles in `Local State`, keeps those with a `Network/Cookies` database, and reads each
through rookie-cookies's direct-path API with Brave's key (`brave` on macOS and Linux, `Local State`
on Windows). It shares the matching, the errors, the locked-database message and the `--profile` rules
with the rest of the method. Patching the dependency isn't ours to do, so the module has a `TODO`
that links the upstream request
([rookie-cookies#106](https://github.com/teng-lin/rookie-cookies/issues/106)), and goes when
rookie-cookies knows Brave Origin or lets a caller add a browser's folder. No such request existed
before it (searched 2026-12-17 for "brave origin", "custom browser" and "browser registry").

**The capture method keeps keys away from the other `brave.exe`.** It finds the browser's window by
the program's name and path, and now also by whether the path is Brave Origin's. Key presses for
Brave never go to a Brave Origin window, and the other way round.

**Not done:** Beta, Dev and Nightly of Brave Origin. Brave's aren't told apart either: the host of a
Beta is `brave`, the cookies method reads the stable folder, and that is the same here. Their
folders (`Brave-Origin-Beta`) do match the host's check, so the host says `brave-origin` for them.

## Consequences

- The extension isn't touched, so it needs no store review. Its popup knows nothing of Brave Origin:
  it names the browser `brave` while it isn't connected, so its hint reads `ssoxy setup --browser
  brave`, which works for Brave Origin on Windows and macOS (the same key and folder) and not on
  Linux, where Brave Origin's user folder is its own (`setup --browser brave-origin` writes it). Once connected, the popup says "brave-origin" because it
  shows the name the host gives. Making the popup say it earlier is a change of `sites.js` and
  `background.js`, to ship with the next store review.
- A user of the standalone Brave Origin who has `--browser brave` or `"browser": "brave"` set now
  gets "not connected in Brave" and must name `brave-origin`. Before this, the host called it
  `brave`. ssoxy is before 1.0, so no migration is owed.
- A host started by something other than the browser (a script, a test) is `brave` when the
  extension says it, as it was.
- The upgrade-in-place Brave Origin stays Brave, for it is the same files, so a user who has both
  forms has `brave` for one and `brave-origin` for the other.
- Brave Origin on macOS and Linux is written from the source, and run only on Windows: macOS's
  `Brave Origin.app`, its cookie key, Linux's launcher and its AT-SPI name are unverified. Beta,
  Dev and Nightly are unverified.
- `crates/extension/tests/brands.rs`, the weekly browser job, has a `brave-origin` case that expects
  the extension to say `brave`; no workflow installs Brave Origin yet.
