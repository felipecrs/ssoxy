# ADR 0003: Ask the browser for cookies through its DevTools protocol

Status: proposed (2026-11-28), then merged. It has shipped as the `ssoxy-devtools` method since
v0.1.0. Superseded by ADR 0025 (2026-12-05), which dropped the method.

Note (2026-12-02): since ADR 0005 each method is a binary of its own, so `--devtools` is required
and never falls back to the cookie-database method, `ssoxy-cookies`. The code lives in
`crates/devtools`, with the CDP client and the policy check in `crates/cdp`. The policy check runs
before each read only until one passes, then never again in that process. Two items the Context
calls never to be built shipped elsewhere: ADR 0006 and ADR 0007 drive the screen (`ssoxy-ui`,
`ssoxy-capture`), and `ssoxy-cookies` has an opt-in `app-bound` build feature for App-Bound
Encryption.

## Context

ssoxy needs the cookies a browser would send to one site. The cookie-database method
(`ssoxy-cookies`) reads the browser's cookie database with `rookie-cookies`. On Windows that
mostly fails: Chrome and Edge keep the
database share-locked while they run, and Chrome 127 and later and Edge encrypt it with
App-Bound Encryption, which `rookie-cookies` can only defeat by impersonating SYSTEM. ADR 0002
asks the browser through an extension instead.

This record covers a third way: ask the browser itself, over the Chrome DevTools Protocol
(CDP), through the two channels the vendor provides and guards. Out of scope, and never to be
built: driving the user's screen or browser UI, attaching debugging switches to the user's
default profile, and anything that works around App-Bound Encryption or an organization's
policy.

## Decision

`ssoxy-devtools run` and `ssoxy-devtools cookies` take `--devtools running` or `--devtools dedicated`. The flag
is the whole selection: without it ssoxy reads the cookie database as before, and no mode
falls back to another.

- `running` connects to the user's running browser and everyday profile, through the
  browser's own consent flow. The user turns remote debugging on once at
  `chrome://inspect/#remote-debugging`; the browser then asks them to allow each connection.
- `dedicated` uses a separate profile that ssoxy owns, under the OS data directory
  (`%LOCALAPPDATA%\ssoxy\profiles\<browser>`, `~/Library/Application Support/ssoxy/...`,
  `~/.local/share/ssoxy/...`). The user logs in once with `ssoxy-devtools login <url> --browser
  <browser>`, which opens a plain window on that profile and waits for it to close. To read,
  ssoxy starts the browser on that profile with `--remote-debugging-pipe` and no window, asks,
  and quits it.

Both modes call `Storage.getCookies` on the browser target, map the result into the existing
`Cookie` type, keep only what `select_cookies` would send to the target, and drop the rest.
Cookie values never reach logs, errors or disk. Before each read, both check the two
enterprise policies below and stop if either disallows this.

The code is in `src/devtools/` with small hooks in `config.rs`, `cookies/mod.rs`, `run.rs` and
`expiry/login.rs` (an expired session in `dedicated` mode opens the dedicated profile, not the
default browser).

## Findings

### Chrome 136 and the default profile

From Chrome 136, `--remote-debugging-port` and `--remote-debugging-pipe` are ignored on the
default user data directory and work only together with `--user-data-dir` pointing elsewhere,
because "a non-standard data directory uses a different encryption key"
([Chrome blog, March 2025](https://developer.chrome.com/blog/remote-debugging-port)). In
Chromium's code this is `IsRemoteDebuggingAllowed` in
[`remote_debugging_server.cc`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/devtools/remote_debugging_server.cc).
The default-directory check is compiled in only with `GOOGLE_CHROME_BRANDING`, on Windows,
macOS and Linux, and the browser prints "DevTools remote debugging requires a non-default
data directory" when it refuses
([`browser_process_impl.cc`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/browser_process_impl.cc)).

- Chrome: refused on the default directory on all three OSes; allowed with a separate
  `--user-data-dir`.
- Edge: users report the same refusal on the default directory, and a Microsoft Q&A answer
  says Edge inherits it, though Microsoft has no document for it
  ([Microsoft Q&A](https://learn.microsoft.com/en-us/answers/questions/5976829/microsoft-edge-remote-debugging-is-not-working-whe)).
- Brave and plain Chromium are not Google-branded, so the upstream check does not apply to
  them unless the vendor adds one.

ssoxy never needs the default directory with these switches: `dedicated` always passes its
own directory, and `running` uses the consent flow instead. A separate directory also means
App-Bound Encryption does not apply there. On Windows with Chrome 158, a profile under a
custom `--user-data-dir` stored its cookies as `v10` (DPAPI) and its `Local State` had no
`app_bound_encrypted_key`.

### The consent flow for a running browser

Chrome 144 (stable on 2026-01-13) can start a debugging server in the running browser from
`chrome://inspect/#remote-debugging`. Every connection then shows an "Allow remote
debugging?" dialog, and while a session is open Chrome shows "Chrome is being controlled by
automated test software"
([Chrome blog, December 2025](https://developer.chrome.com/blog/chrome-devtools-mcp-debug-your-browser-session),
[DevTools for agents: auto-connect](https://developer.chrome.com/docs/devtools/agents/use-cases/auto-connect)).
The enterprise release notes list it as "Remote debugging server can be started using
chrome://inspect" for 144
([Chrome Enterprise and Education release notes](https://support.google.com/chrome/a/answer/12239814)).

How a client finds and uses it, from
[`remote_debugging_server.cc`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/devtools/remote_debugging_server.cc)
and Chrome's own client,
[`chrome-devtools-mcp`](https://github.com/ChromeDevTools/chrome-devtools-mcp/blob/main/src/BrowserManager.ts):

- The toggle is the Local State pref `kDevToolsRemoteDebuggingEnabled`. With it on, and no
  debugging switch on the command line, Chrome starts its server in "approval mode"
  (`kWithApprovalOnly`).
- The server writes `DevToolsActivePort` in the user data directory: the port on line 1, the
  browser endpoint path (`/devtools/browser/<id>`) on line 2. It reuses the port from an
  earlier file, else tries 9222, else any free port. The file can outlive the server.
- A client opens a WebSocket to `ws://127.0.0.1:<port><path>`. Chrome asks the user before it
  accepts. Each WebSocket gets its own dialog, by design
  ([chrome-devtools-mcp#1794](https://github.com/ChromeDevTools/chrome-devtools-mcp/issues/1794)).
  The HTTP discovery endpoints (`/json/version`) answer 404 in this mode
  ([probe on Chrome 154](https://kumak.dev/connect-to-existing-chrome-session/)).
- Edge has the same page at `edge://inspect/#remote-debugging`, and Brave at
  `brave://inspect/#remote-debugging`, according to people who tried them
  ([Edge 155](https://kumak.dev/connect-to-existing-chrome-session/),
  [Brave](https://github.com/triuzzi/brave-devtools-mcp)). Neither vendor documents it yet.

ssoxy reads `DevToolsActivePort`, prints a line asking the user to click Allow, waits up to
two minutes for the WebSocket handshake, reads, and closes the socket, which removes the
banner. CDP's default browser context is the profile the browser started with (checked with
`--profile-directory="Profile 2"`), so that is the profile `running` reads.

### Enterprise policies

Two policies apply, for both Chrome and Edge:

- `RemoteDebuggingAllowed`: when false, users may not use remote debugging
  ([Chrome](https://chromeenterprise.google/policies/#RemoteDebuggingAllowed),
  [Edge](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-policies/remotedebuggingallowed)).
  Chromium checks it before starting the pipe, the port, or the approval-mode server, prints
  "DevTools remote debugging is disallowed by the system admin." to stderr, and keeps running
  without a debugging channel. A policy change at run time stops the server and clears the
  toggle.
- `DeveloperToolsAvailability`: 2 means DevTools may not be used. Its description says it
  covers "direct Chrome DevTools Protocol (CDP) access (for instance, when launched with
  --remote-debugging-port or --remote-debugging-pipe)"
  ([definition](https://chromium.googlesource.com/chromium/src/+/main/components/policy/resources/templates/policy_definitions/Miscellaneous/DeveloperToolsAvailability.yaml),
  [Edge](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-policies/developertoolsavailability)).
  Chromium enforces it when a client attaches to a page, but lets the browser target through
  (`AllowInspectingTarget` returns true when the target has no profile,
  [`chrome_devtools_manager_delegate.cc`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/devtools/chrome_devtools_manager_delegate.cc)).
  So `Storage.getCookies` on the browser target would still work under this policy.

ssoxy respects both. Before each read it starts the same browser headless on a throwaway
profile over the pipe. If the browser prints the line above, the first policy is set. If it
then refuses to attach to an `about:blank` page, the second is. Either way ssoxy stops with a
message naming the policy and does nothing else. Both policies are machine or user policies,
so a throwaway profile shows them; a DevTools policy that applies only to a signed-in
account's profile is not seen this way. The check costs one short browser start: a whole
`dedicated` read took 0.9 s warm and 1.8 s cold on Windows.

### What CDP returns

Measured with Chrome 158 on Windows on a temporary profile, after a page set an HttpOnly
session cookie, a persistent cookie, and a `Partitioned` cookie:

- `Storage.getCookies` returns all three with their values decrypted, with `httpOnly`,
  `session`, and for the partitioned one `partitionKey: { topLevelSite, hasCrossSiteAncestor }`.
  Encryption at rest, App-Bound or not, is the browser's business; CDP answers from the
  network service's cookie store.
- `Network.getCookies`, which could narrow the answer to one URL, does not exist on the
  browser target ("'Network.getCookies' wasn't found"). Using it would mean attaching to a
  tab, so ssoxy takes the whole jar and keeps only the target's cookies.
- Partitioned cookies map to `partition_key` as the top-level site, and `select_cookies`
  sends them only when the target is in that site. Cookies with a cross-site ancestor are
  dropped, since a top-level request never carries them.

### The pipe

`--remote-debugging-pipe` reads commands from fd 3 and writes replies to fd 4
([`devtools_pipe.h`](https://chromium.googlesource.com/chromium/src/+/main/components/devtools/devtools_pipe/devtools_pipe.h)),
one JSON message per NUL byte, or CBOR with `--remote-debugging-pipe=cbor`
([`devtools_pipe_handler.cc`](https://chromium.googlesource.com/chromium/src/+/main/content/browser/devtools/devtools_pipe_handler.cc)).
Playwright launches Chromium this way by default, with the same framing
([`pipeTransport.ts`](https://github.com/microsoft/playwright/blob/main/packages/playwright-core/src/server/pipeTransport.ts)).
Unlike a port, a pipe reaches only the
process that started the browser, so no other local process, and no other user, can connect
to the dedicated profile.

- Unix: ssoxy creates two pipes and moves the child's ends to fds 3 and 4 between fork and
  exec (`pre_exec` with `fcntl` and `dup2`).
- Windows: there is no fd 3 to inherit from Rust's `Command`. Node gets there through the C
  runtime's handle table; Chromium also accepts `--remote-debugging-io-pipes=<read>,<write>`
  with inherited handle values
  ([`devtools_agent_host_impl.cc`](https://chromium.googlesource.com/chromium/src/+/main/content/browser/devtools/devtools_agent_host_impl.cc)).
  ssoxy marks the child's two handles inheritable and passes their values.

### The dedicated profile while its window is open

Chromium lets one browser process own a user data directory. A second start on the same
directory hands its command line to the first and exits, dropping its own debugging switch.
So ssoxy cannot read the dedicated profile while the `ssoxy-devtools login` window is open. It sees
the pipe close before any answer and says to close that window (measured: 0.7 s on Windows).
Connecting to that window instead would need it to have been started with a port, which any
local process could use.

`ssoxy-devtools login` itself starts the browser with no debugging switch. `--remote-debugging-pipe`,
`--headless` and `--enable-automation` each mark the browser as automated
(`navigator.webdriver`,
[`runtime_features.cc`](https://chromium.googlesource.com/chromium/src/+/main/content/child/runtime_features.cc)),
and some login pages refuse automated browsers.

### Session cookies across restarts

Chromium always writes session cookies to disk (`ProfileImpl::ShouldPersistSessionCookies`
returns true) but deletes them at startup unless it restores the last session or the last
exit was a crash (`ShouldRestoreOldSessionCookies`,
[`profile_impl.cc`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/profiles/profile_impl.cc)).
`--restore-last-session` forces that restore for a profile that is not new
([`startup_browser_creator.cc`](https://chromium.googlesource.com/chromium/src/+/main/chrome/browser/ui/startup/startup_browser_creator.cc)).
The user-facing equivalent is "Continue where you left off", the `RestoreOnStartup` setting.

ssoxy starts the dedicated profile with `--restore-last-session --no-startup-window`. Measured
on Chrome 158: the session cookie was gone after a plain restart and present after this one,
and no tab was reopened. The trade-off is that the dedicated profile keeps a login session
until the site expires it, as a browser set to continue where you left off does.

Brave turns this off on purpose: its `BraveCleanupSessionCookiesOnSessionRestore` feature
drops session cookies on restore unless the browser crashed or restarted itself
([brave-core `profile_impl.cc`](https://github.com/brave/brave-core/blob/master/chromium_src/chrome/browser/profiles/profile_impl.cc)).
Measured on Brave 1.100 (Chromium 158): only the persistent cookie survived. ssoxy leaves
that privacy choice alone, so with Brave, `dedicated` works only for sites that keep you
logged in with a persistent cookie. `running` is not affected.

### Chrome for Testing

Chrome for Testing keeps the old switch behavior on any directory and is meant for
automation ([Chrome blog](https://developer.chrome.com/blog/chrome-for-testing),
[downloads and JSON endpoints](https://googlechromelabs.github.io/chrome-for-testing/)).
Users never need it: `dedicated` works with the installed browser because it always uses its
own directory, and `running` needs the user's own browser by definition. The GitHub-hosted
runners already have Chrome on Linux, macOS and Windows, so CI uses that. `SSOXY_BROWSER_PATH`
points ssoxy at any other Chromium build, Chrome for Testing included.

## Costs

- `dedicated`: a second login, in a separate profile, with MFA again, and again whenever the
  site's session ends. The profile has no extensions, bookmarks or settings from the user's
  own, and the user has to close its window before ssoxy can use it. Its cookies are stored
  with DPAPI or the OS keyring like any non-default profile, so on Windows they are less
  protected at rest than the default profile's App-Bound cookies.
- `running`: the user must turn on remote debugging in the browser, which stays on until they
  turn it off, and click Allow on every read, including the re-read after an authentication
  failure. The browser shows its automation banner during the read. Chrome 144 or later.
- Both: each read starts a short-lived headless browser to check policies, and ssoxy receives
  the profile's whole cookie jar for a moment, not just the target's.

## Comparison

|                              | Cookie database (`ssoxy-cookies`) | Extension (ADR 0002) | `--devtools running` | `--devtools dedicated` |
|------------------------------|--------------------------|----------------------|----------------------|------------------------|
| Profile                      | the user's               | the user's           | the user's (the one it started with) | ssoxy's own |
| Windows Chrome/Edge, running | no (locked)              | yes                  | yes                  | yes                    |
| Windows App-Bound cookies    | only with SYSTEM impersonation | yes            | yes                  | not used there         |
| User action per read         | none (macOS: Allow in a Keychain prompt, or once with Always Allow) | see ADR 0002 | click Allow | none |
| One-time setup               | none                     | install the extension and its native host | toggle in chrome://inspect | `ssoxy-devtools login` |
| RemoteDebuggingAllowed and DevTools policies | do not apply | see ADR 0002   | checked, ssoxy stops | checked, ssoxy stops |
| Who else can connect         | does not apply           | see ADR 0002         | nobody: one approved socket | nobody: a pipe |

## Verified and not verified

Verified on Windows 11 with Chrome 158 and Brave 1.100: both modes end to end against the
fake upstream (`tests/devtools.rs`), the pipe on Windows, the restored session cookie, the
partitioned and HttpOnly cookies, the default browser context, the "window still open" error.
CI runs the same tests on Linux, macOS and Windows with the runners' Chrome, and on Linux
sets each policy in `/etc/opt/chrome/policies/managed` and checks that both modes stop.

Not verified:

- The consent dialog itself. Clicking it needs a person, so the `running` test starts the
  browser with `--remote-debugging-port=0`, which writes the same `DevToolsActivePort` file
  and serves the same browser endpoint without asking. What happens on Deny (ssoxy reports a
  failed handshake) and the two-minute wait were not observed.
- Edge (not installed on the test machine) and Vivaldi in either mode; Brave's
  `brave://inspect` toggle.
- Windows and macOS policy stores (registry, managed preferences); only the Linux JSON policy
  is tested, though the check asks the browser and does not read the store itself.
- Profile locking on macOS and Linux.
