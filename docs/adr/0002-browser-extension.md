# ADR 0002: Get cookies from the running browser through a companion extension

Status: accepted (2026-11-28). Amended by ADR 0025 (2026-12-05), where it became `--method extension` of the one `ssoxy` binary; by ADR 0027 (2026-12-05), which made it the default on every OS; and by ADR 0028 (2026-12-05), which gives each browser its own endpoint. It shipped in v0.1.0.

## Context

ssoxy reads cookies straight from the browser's cookie database with `rookie-cookies`. That
works on Linux, works on macOS after a Keychain prompt, and barely works on Windows:

- Chrome and Edge keep the cookie database locked while they run, so ssoxy can only read it
  while the browser is closed. Closing the browser also drops session-only cookies.
- Chrome 127 and later, and Edge, encrypt cookies on Windows with App-Bound Encryption. The
  only way in from outside the browser is to impersonate SYSTEM through `lsass.exe`, which
  endpoint security flags. The default build leaves that code out, and even the opt-in build
  cannot read Edge.
- Chromium writes cookies to disk lazily, so a session refreshed a moment ago may not be there
  yet.

A company is also unlikely to approve a tool that opens another program's encrypted store,
and nothing in the browser lets an administrator allow or block it.

## Decision

Add an optional cookie source: a Manifest V3 extension (`extension/`) and a native messaging
host that is ssoxy itself. It ships as its own binary, `ssoxy-extension` (ADR 0005), so the user
picks it by installing it, and ssoxy never falls back from one source to another.

- The extension asks for `cookies`, `nativeMessaging`, `activeTab`, `alarms`, `scripting`,
  `tabGroups`, `declarativeNetRequest` (actions' guard, ADR 0022) and `storage` (its own tabs' list, ADR 0022), and declares host access to any site as optional. It reads cookies only for the
  sites the user allowed from its popup, and answers any other site with an error that says how
  to allow it.
- Its service worker connects to the host `io.github.felipecrs.ssoxy` with
  `chrome.runtime.connectNative`, which keeps both alive while the browser runs. The browser
  starts the host as `ssoxy-extension chrome-extension://<id>/`, so the host needs no wrapper script.
  A `chrome.alarms` alarm makes the extension connect each minute if it is not connected. It also
  wakes a stopped service worker, so a host fixed later, or a worker the browser stopped, needs no
  click in the browser.
- The host listens on a local endpoint for the current user only: a Unix socket in a 0700
  directory, or a named pipe whose ACL names only that user. The socket goes under
  `/run/user/<uid>` when the user owns that directory, as the XDG spec requires (older WSL versions
  mounted one owned by UID 1000 there for every user, [microsoft/WSL#9025](https://github.com/microsoft/WSL/issues/9025)),
  and under the cache directory in the home directory otherwise. It follows neither
  `XDG_RUNTIME_DIR` nor `XDG_CACHE_HOME`: the browser that starts the host and the program that
  runs ssoxy can have different environments, and both must find the same socket. `run` also
  tries the cache directory, where a host started before `/run/user/<uid>` existed listens, and
  a new host checks both before it listens. `ssoxy-extension run` connects, sends the
  target URL, and gets back what `chrome.cookies.getAll` returned, which goes through the
  same RFC 6265 selection and jar as the database path.
- The extension is built into the binary, so a release needs nothing else.
  `ssoxy-extension install --browser chrome|edge|brave|chromium` writes it to a folder of the
  user's (`ssoxy/extension` in the local data directory) for the browser's "Load unpacked", and
  writes the host manifest where that browser looks for it, and on Windows the `HKCU` registry key
  that points to it. `uninstall` removes the registration, and the folder once no browser is
  registered. Vivaldi is left out: it does not document where it looks for hosts, and third-party
  installers disagree on its Windows key.
- The host manifest names a link that mise keeps next to its versions when one resolves to the
  binary, not the versioned path: `mise upgrade` removes the old version after a grace period by
  default ([mise upgrade](https://mise.jdx.dev/cli/upgrade.html)), which would break the
  registration. It tries `global` first, which follows the version `mise use -g` selects
  ([jdx/mise#14271](https://github.com/jdx/mise/pull/14271), mise 2026.10.8), the one
  `ssoxy-extension run` gets in a terminal, then `latest`, the newest installed. Only links in
  mise's `installs/<tool>/` directory count: another user who can write next to a link elsewhere,
  such as in `/tmp`, could later point it at their own program.
  When the registered program is gone anyway, `run` says so and prints the `install` command that
  repairs it.
- The manifest has a fixed `key`, so the extension has the same ID wherever it is loaded and
  the host manifest can name it in `allowed_origins`. (2026-12-03: that holds for the unpacked
  extension only. Each store assigns its own ID, which the unpacked extension doesn't take, so the
  host has to list each store's ID too. See docs/web-store.md.)

## Reasons

### The browser hands out the cookies itself

`chrome.cookies` is a documented API. The browser gives an extension the cookies of the
sites the user granted it, already decrypted, with no file locks and nothing written to disk
first. There is no decryption, no privilege and no reading of another program's files, on any
OS, so the same path works for Chrome, Edge and Brave on Windows, macOS and Linux.

### It is something an administrator can see and control

Browser policy covers each piece: which extensions may be installed
(`ExtensionInstallAllowlist`, `ExtensionSettings`), which native hosts may run
(`NativeMessagingAllowlist`), and whether user-level hosts are allowed at all
(`NativeMessagingUserLevelHosts`). A company can approve or block this path on purpose. It has
no such control over a program that reads the cookie database.

### One endpoint per user, not per browser

ADR 0028 replaces this: the extension tells the host its browser, and each browser has its own
endpoint.

Edge looks up native hosts in Chrome's registry key when its own has none. Brave 158 on
Windows found the host under Chromium's key (`Software\Chromium`), which Edge also falls back
to, and not under `Software\BraveSoftware\Brave-Browser`. Where the host was registered does not
say which browser started it. The host therefore listens on one
endpoint per user, and the first browser profile that connects serves it. A second browser or
profile gets an error in its popup instead of a silent race. `--profile` does not apply.

## Costs

### It amends ADR 0001

ADR 0001 keeps ssoxy a wrapper with no resident process, service registration or autostart.
This path adds all three in a limited form: the native host runs as long as the browser runs
with the extension, `install` writes a registration, and the browser starts the
host when the extension loads. ssoxy still has no daemon of its own to start, stop or upgrade:
the browser owns the host's lifetime, and `ssoxy-extension run` stays a wrapper per command.

### It goes around App-Bound Encryption for the allowed sites

On Windows, App-Bound Encryption stops other programs running as the user from decrypting the
browser's cookies. The host hands the cookies of allowed sites to any process of the same user
that connects, while the browser runs. On Linux and macOS a process of the same user can
already read the cookie database, so nothing new is exposed there. The per-site grant, which
the user can remove at any time, is what limits it. SECURITY.md covers this.

### A second thing to build, ship and keep working

The extension is JavaScript with its own release and review, and the protocol between it and
ssoxy has to stay compatible across versions. The browser loads the extension from the folder
`install` wrote, so a new version of the extension takes effect only after `install` runs again
and the user reloads it. (2026-12-03: added from a store, the extension updates when the store
publishes a version, and `ssoxy-extension` when the user upgrades it. Either can be newer, so the
protocol has to stay compatible in both directions.)

### Review and approval

An extension that combines `cookies`, host access and `nativeMessaging` to give cookies to a
local program is exactly what store reviewers and security teams look hardest at. Until it
passes a store review or a company's own review, the only way to use it is to load it unpacked
in developer mode, which many companies turn off by policy. That is why it ships as a method
of its own that the user opts into. The trade-off is still better than the alternative: a
reviewer can read about two hundred lines of extension code and a host manifest, and can approve
or block each piece by policy, while reading the database needs either a closed browser or SYSTEM
impersonation.

## Alternatives considered

- A zip of the extension as a separate release asset. It would break ADR 0005's one asset per
  method, and the user would have to unpack it somewhere stable by hand. Embedding lets one
  command put it next to the registration. (2026-12-03: releases now attach
  `ssoxy-web-store.zip`, but only for the stores to take; `install` still writes the embedded copy.
  Its name contains no method's name, so each method's mise install still matches one archive per
  platform.)
- Registering mise's shim instead of a link. The shim starts mise first and resolves the version
  from mise's global configuration, which may not name `ssoxy-extension` at all. When it does, the
  `global` link already points at that version, with no mise in between.
- Copying the binary to a fixed path at install. The copy would keep serving an old version
  silently after every upgrade.
- Chrome's remote debugging protocol. It returns every cookie, but Chrome 136 and later refuse
  `--remote-debugging-port` on the default profile, and an open debugging port gives any local
  process full control of the browser. (2026-12-02: ADR 0003 ships it as `ssoxy-devtools`, since
  v0.1.0. The running browser asks before each connection through its approval dialog, or ssoxy
  reads a profile of its own over a pipe.)
- `chrome.runtime.sendNativeMessage`. The browser starts a new host for every message, so the
  host could not stay up to serve `ssoxy-extension run`.
- An extension that sends cookies to a local HTTP port. It needs no registration, but the
  extension could not tell ssoxy from any other program listening on that port. Native
  messaging lets the browser start the one program the user registered.
