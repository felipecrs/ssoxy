# End-to-end tests

The tests in `e2e/` run the real `ssoxy` binary with `--method capture` against the fake upstream and drive a real
Chrome: read the page's request in DevTools (copied as cURL on Windows and macOS, from the Headers
pane on Linux), take its `Cookie` header, and replay it. The other methods' browser end-to-end tests
live in `crates/ssoxy/tests` and run in the normal suite; this harness is for the capture method, which needs
a real desktop, and for [the SSO lab](#the-sso-lab), which runs real MCP servers through
ssoxy's cookies method against real apps behind single sign-on. One test with its crate stays out
of the normal suite: `crates/extension/tests/store.rs` has Chrome, Edge, Brave and Chromium add a
public extension from their stores, as `ssoxy setup` does, and remove it again. It
changes what the user's own browsers add, so it runs only in CI, in the e2e-store workflow on
Linux, macOS and Windows runners: weekly, and from ci.yaml for pull requests and master pushes that
change the store code.

`e2e` and `xtask` are workspace members that are not default members, so a plain `cargo test` or
`cargo build` never touches them and their dependencies stay out of every shipping binary. The capture method
launches Chrome and injects keys, so it steals keyboard focus and needs an interactive desktop: Windows in a VM, macOS on a
hosted runner ([below](#macos)), or a Wayland desktop in a container on Linux
([below](#linux-wayland)). The tests refuse to run unless `CI` is set, so a stray
`cargo test -p ssoxy-e2e` on your desktop cannot hijack your keyboard.

The tests drive the binary with hooks a shipped one doesn't have: `--seed-cookie` (a cookie in place
of a browser's), the `probe` client and `SSOXY_ENDPOINT`. They are behind the `test-hooks` cargo
feature, which `cargo test` turns on for the `ssoxy` package and every build that runs the binary
passes (`cargo build -p ssoxy --features test-hooks`). A release build leaves them out, so
`ssoxy run --help` lists no flag that skips the browser.

Each task pulls the images it needs before it builds or starts anything: those its Dockerfiles name
in `FROM` and `COPY --from` for the stage it builds, the SSO lab's services and dockur's. It skips
an image Docker already has. It also tags each image pinned as `name:tag@digest` with `name:tag`, so
the build finds it without asking the registry; that moves a local `name:tag` you had, in a Docker
you share with other work too, to the pinned digest. A pull that fails on a registry's 429, a 5xx,
an EOF, a dropped connection or a timeout runs again after 10, 20 and 40 seconds, and says why each
time (in CI, also as a warning on the run). Any other failure stops the task, and a failed build or
test never runs again.

## How it works

- [dockur/windows](https://github.com/dockur/windows) runs Windows in a container, in a real console
  session, which is what the capture method needs: a focused window and working keyboard input. Its
  image is pinned by tag and digest in `e2e/src/consts.rs`. Renovate bumps both in a pull request of
  its own, at any time of the week, and the pull request merges itself once the VM suite has booted
  the new image (`renovate.json`).
- The capture method drives whatever Chrome it finds in a standard install location, so the VM image
  bakes Chrome in. While building the image, the xtask downloads Google Chrome's enterprise MSI into a
  folder shared with the host; `e2e/logon.ps1` checks that Google signed it (a valid Authenticode signature whose signer is Google LLC), installs it, then powers off, so Chrome is part of the
  image every later run starts from.
- While building the image, the xtask passes dockur a `COMMAND` that makes Windows run
  `e2e/logon.ps1` from the shared folder at every logon. If the tests are there, the script runs them
  and writes their output and exit code back; if not, it is the image build, so it installs Chrome and
  powers off.
- `xtask/` boots the VM with QEMU's `-snapshot`, so whatever a run writes to disk is discarded and
  every run starts clean, from the image that already has Chrome.
- The launch-mode cases run the capture method with a throwaway `--user-data-dir`, so each opens and
  closes its own Chrome window on a clean profile (the attach-mode case starts its own Chrome the
  same way). The fake upstream runs in the test process, so the whole exchange stays on the VM's
  loopback.

## Running them

You need Docker. On Windows the xtask drives it through WSL; on Linux it uses the system Docker
directly.

Run the tests. Each run boots a VM with 4 GB of RAM and takes a few minutes, and you can watch it at
<http://localhost:8006>.

```sh
mise run e2e
```

The first run also builds the VM's Windows image, which takes 10 to 30 minutes and about 7 GB of disk
in `~/.cache/ssoxy-e2e` (inside WSL on Windows). To rebuild it (for example to pick up a newer
Chrome), delete that folder. `SSOXY_E2E_CACHE` moves the cache elsewhere. Every boot must pass dockur the same `VERSION`: if it changes, dockur moves the image to a
`backups` folder and installs Windows again.

The task runs `cargo xtask e2e`, which builds `ssoxy` and the tests, then runs the tests in
the VM. Arguments after `--` go to the tests, so this runs only the first case below:

```sh
mise run e2e -- launch_captures_the_httponly_session_and_replays_a_post
```

`logon.ps1` is copied into the shared folder on every run, so changing it doesn't need a new image.

## The cases

All of them drive a real Chrome against the fake upstream (`crates/core/src/testkit.rs`). On
Windows, each capture run is then checked against clipboard history (Win+V), which
`e2e/logon.ps1` turns on. Before the first run, the tests copy a canary and fail unless history
lists it within 3 seconds, so a history that records nothing can't pass. After each run they list
history for 3 seconds, since history can list a copy late, and fail if ssoxy warned about history or
if an entry was added during the run: ssoxy deletes the browser's copies (the URL it typed, the
DevTools command), and nothing else in the VM copies.

The cases, in `e2e/tests/screen/capture.rs`, rely on `/login`, which sets an `HttpOnly` session
cookie and a persistent one, and POST through the proxy to `/echo`, which echoes the cookies and
method it received:

- `capture::launch_captures_the_httponly_session_and_replays_a_post` starts Chrome on a throwaway
  profile, so the capture's reload of `/login` carries both cookies. The POST must arrive with both,
  `HttpOnly` one included, and stderr must name the cookies without printing their values.
- `capture::attach_captures_from_the_running_browser_in_a_new_window` starts Chrome itself, logs in,
  and then runs `--attach`, which opens a new window in that running browser, captures there and
  closes it. The session cookie lives only in that browser's memory, which is the case attach mode
  is for. It captures on `/redirect`, which bounces to `/echo` on the same site, so it also checks
  that a capture URL that redirects still works.
- `capture::attach_drives_its_own_devtools_not_one_already_open` (macOS only) is the attach case
  with the user's own DevTools already open for the `/login` tab, undocked into a window of its own
  over the DevTools protocol. ssoxy's DevTools docks in its new window, and the capture must drive
  that one, not the user's, which shows another tab's requests.
- `capture::launch_copies_the_page_not_its_background_requests` captures on `/busy`, which logs in
  like `/login` and twice a second polls `/bg/poll` on its own origin, where one more cookie
  (`bg`) applies, and fetches from `localhost`, another origin. The capture must copy the page's own
  request: the POST must arrive with the session and without `bg`.
- `capture::launch_copies_the_page_when_devtools_keeps_its_log` does the same with DevTools'
  "Preserve log" on, written into the throwaway profile's `Preferences` before Chrome starts, so the
  log keeps the page's earlier background requests above its own row.
- `capture::a_browser_with_no_session_stops_with_a_clear_error` captures on `/echo` with a fresh
  profile. The copied request carries no cookies, so ssoxy must stop with its failure code and say so
  rather than start the command with an empty jar.
- `capture::launch_copies_the_navigation_not_a_fetch_of_the_same_url` (Linux only) captures on
  `/refetch`, which logs in like `/login` and then fetches its own URL once without credentials. Both
  requests show in the log under the same name, and the capture must copy the navigation's, so the
  POST arrives with the session.
- `capture::a_slow_page_is_read_once_it_loads` (Linux only) captures on `/slow`, which answers after
  3 seconds and sets no cookies. The capture must wait for the page, not judge the blank page the
  window opened on, so it ends with the no-session error, not as a redirect to another origin.

Each capture case prints how long `ssoxy` ran, browser start included, next to its stderr
(`--- ssoxy stderr (/login, 5.4s) ---`); pass `--nocapture` to see it on a passing run.

## Adding a case

Add a `#[test]` to `e2e/tests/screen/capture.rs`. Call `require_harness()` first (it returns early
off the harness), take `SCREEN_LOCK`, start the fake upstream, then call `capture_and_post()` with
the page to capture on and the mode's flags. It runs `ssoxy run --method capture` with the probe as the command,
which prints `STATUS <code>`, a blank line, then the body, so assert on that (`assert_replayed()`
checks the usual case). The capture steals global focus, so the lock serializes the cases; take it
before anything else that moves focus.

## Limitations

- Chrome is not version-pinned: the image installs the latest enterprise MSI, as no other suite
  pins Chrome either, and the first line of `tests.log` says which version the run used. Google publishes no versioned URL or hash for the MSI, and a hash pinned on the
  latest one went wrong at every release and failed every run until a bump merged. A Chrome release
  that breaks the capture method now fails the next run instead
  ([ADR 0071](adr/0071-the-e2e-vm-floats-chrome.md)). The signature check stands in for the hash: it
  covers the publisher and that the file was not altered, not the version.
- Only one local run can go at a time, since runs share the VM's container and cache.
- Clipboard history in the VM records nothing, not even a copy made in Notepad, until Suggested
  actions is off too (ADR 0007, "The clipboard"), so `e2e/logon.ps1` turns history on and Suggested
  actions off at logon. History reads the clipboard about a quarter of a second after it changes,
  and ssoxy clears most copies sooner, so a run usually has few or no copies to delete: the check
  catches a copy left behind, not every path of the cleanup.
- On Windows, Docker in WSL only stays up while a `wsl.exe` process is open. The xtask keeps one open
  while it runs, but a container started by hand dies shortly after the command returns.

## How CI runs the Windows cases

A hosted GitHub Windows runner cannot run these cases: the capture method injects keystrokes into the
launched Chrome window, and the runner will not deliver them even once the window is foregrounded
(which ssoxy confirms). So the normal CI only compiles and lints `e2e`/`xtask` on Windows.

They run instead in the same Windows VM, on an Ubuntu runner
(`.github/workflows/e2e-windows-vm.yml`). GitHub's hosted x64 Linux runners expose `/dev/kvm`, so the
VM gets a real console session where the keystrokes land. A Windows runner cross-builds the two
binaries (so no Windows-automation crate has to compile for Linux); the Ubuntu job enables KVM, puts
the VM's disk on the `/mnt` scratch mount (the runner's `/` is too small), and runs `mise run e2e`,
which takes the prebuilt binaries through `SSOXY_E2E_EXE` and `SSOXY_E2E_TEST_EXE`. The KVM capability is undocumented and x64-only, so the job fails fast if
`/dev/kvm` is missing.

### When the capture workflows run

ci.yaml calls the Windows VM, macOS and Wayland workflows, and its `changes` job picks which. A pull
request runs them only when it touches `crates/ui/`, `crates/capture/`, `e2e/` (not `e2e/sso/`),
their own workflow file, or the three files of core that drive the browser on screen: `takeover.rs`,
`ask.rs` and `browser.rs` (plus `xtask/` for the VM and Wayland, and `.cargo/config.toml` for the
VM), or `Cargo.lock`, which Renovate's lock file maintenance merges on its own. On every push to
master they run again for any change they exercise since the last master commit whose ci run passed,
the rest of core included, and for the build setup every suite uses (`mise.toml`, the root
`Cargo.toml`, `.mbx.toml`, `.cargo/config.toml`), so a core change that breaks them fails master's
run right after the merge instead of its pull request, and they keep running on later pushes until
one passes. The VM run takes about 21 minutes, longer than any other check, and held every review
round of a core pull request for 5 to 10 minutes after ci had finished. Each can also be started by
hand (`gh workflow run e2e-windows-vm.yml --ref <branch>`) before merging a risky core change. A
change to ci.yaml alone runs none of the five suites, e2e-sso and e2e-store included, so a pull
request that changes the `changes` job or the calls to the suites should start them by hand. Adding
ci.yaml to their paths would run the VM suite on about a quarter of pull requests.

## macOS

On macOS the same cases run directly on a hosted GitHub macOS runner on Apple silicon (`.github/workflows/e2e-macos.yml`), with no VM. That runner is a real Mac
with a logged-in desktop,
and its image already grants Accessibility to the runner agent and `/bin/bash` in the TCC database
([actions/runner-images](https://github.com/actions/runner-images/blob/main/images/macos/scripts/build/configure-tccdb-macos.sh)).
That is the one grant the capture method needs, to type and to read Chrome's accessibility tree. The
binary gets no grant of its own: macOS attributes it to the app that
started it, the runner here and your terminal on your own Mac. The job makes sure Chrome is in
`/Applications`, builds `ssoxy`, and runs `cargo test -p ssoxy-e2e` with `SSOXY_BIN` pointing at it (GitHub sets `CI`). If a case fails, it
uploads a screenshot of the desktop. It runs for the changes
[above](#when-the-capture-workflows-run).

The capture's attach case cannot read other apps' window titles there, so it waits a fixed 10
seconds for its own Chrome to load `/login`, checks that Chrome is still running, and prints the
Chrome processes.

`mise run e2e` always uses the Windows VM. To run the macOS cases by hand on a Mac, allow
Accessibility for your terminal and expect to lose the keyboard and mouse for a few minutes:

```sh
cargo build -p ssoxy --features test-hooks
CI=1 SSOXY_BIN="$PWD/target/debug/ssoxy" cargo test -p ssoxy-e2e
```

### Why not a macOS VM

[dockur/macos](https://github.com/dockur/macos), the macOS counterpart of the dockur/windows image
above, was considered for local runs and rejected:

- Its documentation permits it only on Apple hardware, as Apple's license requires, and most hosts
  with KVM are not Apple hardware.
- Its install is manual: Disk Utility, the macOS installer and Setup Assistant, clicked through in
  the browser. dockur/windows has the unattended install and logon command the xtask relies on;
  dockur/macos has neither.
- Accessibility cannot be granted ahead of time. The grant lives in the system TCC database, which
  System Integrity Protection guards, and dockur/macos ships its OpenCore configuration with SIP on
  (`csr-active-config` zeroed) and no setting to change it.

A hosted macOS runner has none of these problems, so that is where the macOS drivers are verified.

## Linux (Wayland)

On Linux the same cases, with two Linux-only ones, run in a Wayland desktop container, one image
per desktop, with the test binary and the binaries under test mounted in. No VM or KVM is needed: a
Wayland desktop runs in an ordinary container.

```sh
mise run e2e:wayland gnome   # or kde; arguments after the desktop go to the tests
```

On Windows the task builds the Linux binaries in WSL, with the repository's mise toolchain and a
target directory in `~/.cache/ssoxy-e2e/linux-target` there, and drives Docker in WSL; on Linux it
builds and runs them directly. CI runs both desktops in the e2e-wayland workflow on an Ubuntu runner.

- `e2e/linux/gnome.Dockerfile` is Ubuntu 26.04's GNOME Shell, headless on a virtual monitor, with
  xdg-desktop-portal-gnome and Google Chrome. linuxserver.io's webtop has no GNOME flavour, so this
  image is ours. Its entrypoint starts a system bus and the session; GNOME Shell asks logind for the
  session only when `/run/systemd/seats` exists, which the systemd package leaves behind with no
  logind running, so the entrypoint removes it.
- `e2e/linux/kde.Dockerfile` is linuxserver.io's webtop (`ubuntu-kde`):
  Plasma 6.6 with KWin on Wayland and xdg-desktop-portal-kde. Its own entrypoint starts the desktop.
  The cases drive the image's Chromium 156, xtradeb's build (`SSOXY_E2E_BROWSER=chromium`), because
  Google Chrome 158 aborts at start on that Plasma: its Qt 6 shim cannot load Qt 6.10's Wayland
  platform plugin. The browser keeps its cookie key in the profile (`--password-store=basic`, set in
  the package's `/etc/chromium.d`), because nothing unlocks KDE's secret service in a container and
  the first page load would wait for it forever.
- `e2e/linux/in-session.sh` runs a command inside the desktop session as its user: the xtask starts
  the container, then `docker exec`s the tests through it.
- `e2e/linux/user.py` stands in for the user at the desktop. On GNOME it first leaves the Activities
  overview a new session opens in, whose search box would otherwise have the keyboard. On both it
  answers the RemoteDesktop portal's dialog through the dialog's accessibility tree, as a screen
  reader user would: GNOME's needs "Allow Remote Interaction" turned on before "Share", KDE's has
  "Approve". It logs every dialog it answers, and the output ends with that log, so a run shows the
  dialog came up once and the restore token covered every later capture.
- Chrome's sandbox needs namespaces that Docker's default seccomp profile blocks, so the containers
  run with `--security-opt seccomp=unconfined`. Without it, Chrome died at start and the typed URL
  went to whatever had the focus, which in the KDE image was KRunner.
- Accessibility stays off for the session, as on a desktop with no screen reader, so a browser
  joins the accessibility bus only the way ssoxy or the case makes it: launch mode starts it with
  `ACCESSIBILITY_ENABLED=1`, and the attach-mode case starts its browser that way, standing in for a user who turned accessibility on. Only KDE's portal gets
  it on, through Qt's `QT_LINUX_ACCESSIBILITY_ALWAYS_ON`, so `user.py` can read its dialog:
  `in-session.sh` stops the portals, which are already running, and D-Bus starts them again with that
  variable. GNOME's portal dialog (GTK 4) is on the bus anyway.
- KDE needs that restart for a second reason: KWin, nested in webtop's own compositor, starts the
  portals before webtop's `startwm_wayland.sh` tells D-Bus about KWin's display, so they sit on the
  outer compositor, which offers no remote desktop. And a portal that has just started refuses a
  remote desktop session until it has heard of KWin's screencast protocol (xdg-desktop-portal-kde
  6.6.7), so `in-session.sh` asks it for one until it allows it, before any test runs. Both failures
  read "Portal request didn't succeed with no information".
- When a case fails, the xtask saves the desktop's log, the session's output (the portal's messages
  included) and `user.py`'s errors to `target/e2e-wayland-logs/<image>/` before the container goes,
  and CI prints and uploads them. Neither desktop lets an ordinary client take a screenshot.
- `SSOXY_E2E_UBUNTU_MIRROR` points the GNOME image at another Ubuntu mirror. On 2026-12-01
  `archive.ubuntu.com` timed out from containers, locally and on GitHub's runners, so CI passes the
  Azure mirror the runner itself uses. That mirror can be slow without failing: on 2026-12-30 and
  2026-12-31 two jobs in `westcentralus` got the package lists at 246 and 362 kB/s and the packages
  at about 85 and 120 kB/s, and ran out of their 30 minutes
  ([actions/runner-images#14823](https://github.com/actions/runner-images/issues/14823)). In the 29
  jobs that passed from 2026-12-29 to 2026-12-31 before this, the lists came at 10 to 29 MB/s and the
  packages at 4 to 45 MB/s. So the image gives the mirror 30 seconds for the lists and 180 for the
  packages (3 and 70 at most in those 29), then takes both from `archive.ubuntu.com` instead. The
  limits hold for any mirror set this way, not only CI's: on a slow link of your own, the image moves
  to `archive.ubuntu.com` too.

## The overlay card

`e2e/tests/screen/overlay.rs` runs in the same three places as the capture cases, the only places a
window may open: it starts the real `ssoxy overlay` through the client, shows a card for each phase, and
asserts what the desktop says about the window (topmost, no taskbar button, the card's width), that
showing it moved no focus, that a click sent as the OS's own input comes back as a `click`, that
**Allow** takes one only after its card has stood for a second (also once a second card has resized
the window), and that the overlay exits when idle. It prints `NOT ASSERTED: ...` for what a platform could not check (XTEST clicks may not reach an XWayland window; the Wayland sessions export no `DISPLAY`, so the case
uses `:0` and the XWayland authority file in the runtime directory, which the GNOME image has since
it stopped starting `gnome-shell --no-x11`). Pixels are checked against golden images in `crates/overlay/tests` without a window, not here.
See [ADR 0057](adr/0057-overlay.md).

## The SSO lab

`e2e/sso` checks the case ssoxy exists for: an MCP server reaching an app behind single sign-on with
the browser's session. It is a Docker Compose lab of real apps behind a realistic login, and a client
container that logs in through it in Chromium, or in Firefox with `SSOXY_LAB_BROWSER=firefox`, and
runs the official Grafana MCP server through `ssoxy`, built from the checkout, with the cookies method.

```sh
mise run e2e:sso                                   # the default scenarios
mise run e2e:sso -- sso-rotation-browser-closed    # only the named scenarios, slow ones included
SSOXY_LAB_BROWSER=firefox mise run e2e:sso         # logged in with Firefox, read with --browser firefox
```

On Windows the task builds `ssoxy` for Linux in WSL, with the same target directory as [the
Wayland cases](#linux-wayland), and drives Docker in WSL; on Linux it does both directly. It builds
it as the release does, with zig against glibc 2.28 (the `build:linux` task), so the build host's
glibc may be newer than the client's. It starts the lab, runs the client container, and takes the
lab down with its volumes afterwards, even when a scenario fails. Runs share the lab, so a second
run refuses to start while one is running. When one fails, it first saves every container's log to
`target/e2e-sso-logs/lab.log`, which CI uploads. CI runs the default scenarios in the e2e-sso
workflow on an Ubuntu runner, which ci.yaml calls for pull requests and master pushes that touch
core, the cookies method, the `ssoxy` crate, the lab or the xtask, and the Grafanas' again with Firefox.

Nothing is published on the host, so a person's own browser cannot sign in to it. `demo/` is a smaller
lab for that, one Compose file with Grafana and Dex over plain HTTP on `127.0.0.1` ([ADR
0087](adr/0087-the-demo-lab-is-one-file-on-loopback-http.md)); this one stays the one CI drives.
Every `*.lab.test` name resolves only inside the lab's network, to
Caddy, which serves TLS from its internal CA. The client trusts that CA the way a user's machine
trusts a corporate CA: in the system store, which ssoxy reads, in the user's NSS database, which
Chromium reads, and in the certificate database of Firefox's profile. Every service has a memory and CPU cap; together they stay under 2.3 GB and 2 cores.

| Service | What it is |
| --- | --- |
| `caddy` | TLS for every site, and the routing of the IAP stand-in |
| `dex` | The IdP, with static password users: `lab@lab.test`, and `long@lab.test` for Argo CD's split token, both with `password` |
| `oauth2-proxy`, `valkey` | The identity-aware proxy standing in for Google IAP, with its sessions in Valkey so signing out revokes them |
| `grafana-iap` | Grafana behind the IAP stand-in, signing users in from the IAP's JWT header (`auth.jwt`). It fetches Dex's keys over HTTPS and checks them against the lab CA, which `lab-ca` copies out of Caddy's data for it |
| `grafana` | Grafana with its own SSO login, under the sub path `/grafana`: generic OAuth against Dex, so the session is `grafana_session` |
| `prometheus` | A datasource with real data for both Grafanas, which also have a TestData datasource and an "SSO lab" dashboard |
| `client` | Chromium, Firefox ESR, `ssoxy`, `mcp-grafana` 2.7.0, `argocd-mcp` 0.9.0 for [Argo CD's lab](#argo-cd), the `vault` CLI 2.2.2 and `vault-mcp-server` 0.2.0 in [Vault's](#vault), and `client/lab.mjs`, which drives Chromium over CDP (Firefox over WebDriver BiDi) and is the MCP host, with the official TypeScript SDK's client (`@modelcontextprotocol/client`) |

### The IAP stand-in

Google IAP's documented behavior, and how the lab matches it with oauth2-proxy behind Caddy's
`forward_auth` (`caddy/Caddyfile`):

| | Google IAP | The lab |
| --- | --- | --- |
| Session cookie | `__Host-GCP_IAP_AUTH_TOKEN_<id>`: Secure, HttpOnly, SameSite=None, a session cookie. Google documents neither the name nor the attributes ([sessions](https://cloud.google.com/iap/docs/sessions-howto) covers only how sessions end); these come from third-party write-ups | `__Host-GCP_IAP_AUTH_TOKEN_LAB`, with the same attributes (`--cookie-expire=0`) |
| A request without a session | 401 for XHR (`X-Requested-With: XMLHttpRequest`), non-GET and non-HTML requests; a 302 to the Google sign-in for a page load ([FAQ](https://cloud.google.com/iap/docs/faq)) | The same split, made in Caddy: oauth2-proxy alone looks only at `Accept: application/json` |
| Who the user is, for the app | `x-goog-iap-jwt-assertion`, a JWT Google signs, and `x-goog-authenticated-user-email` ([identity](https://cloud.google.com/iap/docs/identity-howto)) | Dex's ID token in `x-goog-iap-jwt-assertion`, verified by Grafana against Dex's keys, and the email header |

The gaps: IAP signs its JWT with ES256 and its own keys (`https://www.gstatic.com/iap/verify/public_key-jwk`)
and an audience naming the backend service, where the lab has Dex's RS256 ID token for the
`oauth2-proxy` client; IAP's email header reads `accounts.google.com:<email>`, where the lab sends
the bare email; IAP removes its cookie before the request reaches the app, and the lab passes it on
(Grafana ignores it); IAP refreshes its sessions periodically, and the lab never does; and the lab has
no IAP re-authentication policy.

### The scenarios

Each starts from a logged-out Chromium on an ordinary profile with "Continue where you left off" on
(Firefox's "Open previous windows and tabs"), logs in through Dex's login form, and waits for the
session cookie to reach the browser's store on disk, which Chromium writes about 30 seconds after a
change and Firefox, for a session-only cookie, within 15. Then it starts `mcp-grafana` through
`ssoxy run --mcp --method cookies`, over stdio, as an MCP host set up by the recipes would.

- `iap` and `sso` list the tools and call the read ones on lab data (`search_dashboards`,
  `list_datasources`, `get_dashboard_summary`, `query_prometheus`), then a cheap write
  (`create_annotation`, read back with `get_annotations`). Then they sign out in the browser, which
  must remove the session cookie. The next call's answer must carry ssoxy's log-in message, ssoxy
  must also say on its stderr to log in, and it must keep running. After the browser logs in again,
  the same ssoxy process must work again without a restart.
- `session-cookies` checks where the IAP's session-only cookie is: while Chromium runs, after it
  quits, and after it starts again, once with Chromium's default startup and once with "Continue
  where you left off". The cookie must reach the disk while Chromium runs and stay there after it
  quits, and with "Continue where you left off" it must survive the restart and keep the browser
  logged in. What the default startup does after the restart is recorded, not checked.
- `sso-rotation-browser-closed` and `sso-rotation-browser-open` are slow (about 5 minutes each), so
  they run only when named. The `grafana` service rotates its session token every 2 minutes,
  Grafana's minimum, and leaves the rotating to the client: once the interval passes, API calls get
  a 401 `session.token.rotate`. The first closes the browser and calls through ssoxy across two
  rotation intervals, so ssoxy must rotate the token itself each time; then it records whether the
  browser is still logged in. The second keeps the browser on a Grafana dashboard while ssoxy calls
  every 20 seconds, so both rotate, each turning the other's token into the previous one. Both must
  keep working, and it counts each one's rotations.
- `sso-own-token` gives `mcp-grafana` a service account token of its own, from the `grafana`
  service's API, and ssoxy's token in `Proxy-Authorization` through `GRAFANA_EXTRA_HEADERS`. The
  annotation it creates must name the service account, not the lab user whose session ssoxy sends,
  and a search must work. Started without ssoxy's token, the same search must get a 403, which
  `mcp-grafana` shows without ssoxy's message.

A scenario still running after 5 minutes (15 for the slow ones) fails and ends the run, so a hang
still leaves the lab's logs.

### Argo CD

`compose.argocd.yaml` adds Argo CD and the official Argo CD MCP server, `argocd-mcp` 0.9.0. Run it with
`--argocd`:

```sh
mise run e2e:sso -- --argocd                                             # Argo CD's default scenarios
ARGOCD_SESSION_DURATION=6m mise run e2e:sso -- --argocd argocd-renewal   # one that needs short sessions
```

With `--argocd` the lab starts Caddy, Dex, the IAP stand-in and Argo CD, without the Grafanas: the
overlay replaces the client's `depends_on`, and `docker compose run` starts what the client depends
on. Apart from the one-off `argocd-init`, the caps add up to 2.8 GB and 3.6 cores, the client's
included. CI runs it as a second job of the e2e-sso workflow, in parallel with the Grafanas' job.

Argo CD needs a Kubernetes API for its own state, but not a cluster that runs pods. So `argocd-k3s`
is k3s's control plane alone, with no kubelet, and Argo CD's server, application controller and repo
server run as plain containers pointed at it, the way Argo CD's Procfile runs them for local
development ([running locally](https://argo-cd.readthedocs.io/en/stable/developer-guide/running-locally/)).
`argocd/init.sh` installs Argo CD's CRDs, its settings, its `default` project, and one application,
`guestbook` from `argocd-example-apps` at a fixed commit, whose pods stay Pending; Argo CD still
syncs it.
The same Argo CD has two sites: `https://argocd.lab.test`, with its own login (the local `admin` /
`password`, or SSO against Dex), and `https://argocd-iap.lab.test`, behind the IAP stand-in too.

Each scenario logs in through Argo CD's web UI and runs `argocd-mcp` through ssoxy's cookies method, the way
the Grafana scenarios do. Through it, `argocd`, `argocd-iap`, `argocd-split-token` and `argocd-sso`
list and get `guestbook`, then sync it and wait until Argo CD reports that sync as succeeded: `argocd-mcp` returns Argo CD's errors as ordinary
results, so a sync call that merely returns proves nothing.

The default scenarios:

- `argocd` logs in to Argo CD's own form as the local `admin`, then logs out in the browser, which
  revokes the token: like `iap` and `sso`, the next call's answer must carry ssoxy's log-in
  message, and the same ssoxy must work again after a new login.
- `argocd-iap` logs in as the local `admin` behind the IAP stand-in.
- `argocd-iap-own-token` signs in to the IAP stand-in only, and the tools bring the local `admin`'s
  API token. A loopback listener stands in for an `http_proxy` from the user's shell: it records
  what reaches it and answers 502. `argocd-mcp`, set up as [the Argo CD recipe](https://ssoxy.felipecrs.com/recipes/mcp-servers/argocd/) says, with
  ssoxy as its HTTP proxy through `{proxy}` and `http://ssoxy.invalid` as Argo CD's URL, must sync
  as `admin` while the listener gets nothing, and so must a call with `HTTP_PROXY` alone, `NO_PROXY`
  left as it is; without `NODE_USE_ENV_PROXY`, the call must fail at the DNS lookup of
  `ssoxy.invalid`. Then curl, with ssoxy's token in `Proxy-Authorization` and the admin's in
  `Authorization`, must read `admin`'s user info, get ssoxy's refusal without ssoxy's token, read it
  through `{proxy}` too, get Argo CD's JSON 401 as sent for a token Argo CD refuses, and exit 6
  ("Could not resolve host") with `--noproxy '*'`.
- `argocd-split-token` logs in through SSO against Dex as `long@lab.test`, whose ID token is over
  4 KB, so Argo CD splits it into `argocd.token` and `argocd.token-1`.

These run only when named:

- `argocd-sso` is `argocd-split-token` with an ordinary user, `lab@lab.test`.
- `argocd-session-cookies` is `session-cookies` for `argocd.token`, also a session cookie, with the
  same checks.
- `argocd-renewal` needs 6-minute sessions and takes about 9 minutes. It closes the browser after
  logging in and calls every 30 seconds for 8 minutes. That works past the browser token's expiry
  only if ssoxy keeps the tokens Argo CD renews with `Set-Cookie`.
- `argocd-logout-after-renewal` needs 6-minute sessions too and takes about 2 minutes. Once the
  browser's token is in its last 5 minutes, it makes one call through ssoxy, which gets a renewed
  token, then logs out in the browser. Argo CD must then reject the browser's token, and ssoxy's
  calls must keep working, before and after Chromium writes the logout to disk.

[The Argo CD recipe](https://ssoxy.felipecrs.com/recipes/mcp-servers/argocd/) has what they found.

### Vault

`compose.vault.yaml` adds HashiCorp Vault behind the IAP stand-in at `https://vault.lab.test`, the
way a company puts Vault behind Google IAP, and HashiCorp's Vault MCP server, `vault-mcp-server`
0.2.0, with the `vault` CLI. Run it with `--vault`:

```sh
mise run e2e:sso -- --vault                            # Vault's default scenarios
mise run e2e:sso -- --vault vault-no-authorization     # one that runs only when named
```

Like `--argocd`, it starts Caddy, Dex and the IAP stand-in without the Grafanas. `vault` is a dev
server (in-memory storage, unsealed at start). `vault/init.sh` sets it up with the dev root token
the way a team would: a `lab` policy that may read, write and list under `secret/lab` and nothing
under `secret/admin`, a token with that policy for the MCP server and the CLI (`lab-agent-token`),
Vault's OIDC auth method against Dex for `vault login -method=oidc`, and a few secrets. The client
image gets a `vault` stage with the CLI and the MCP server, so the other labs don't carry the
550 MB CLI. `vault-mcp` is the same MCP server deployed over Streamable HTTP behind the IAP
stand-in, at `https://vault-mcp.lab.test/mcp`, with the agent token in its environment. It listens
beyond localhost only with a TLS certificate of its own, so it shares Caddy's network namespace and
listens on localhost there. It keeps its default strict CORS, which works because ssoxy's bridge
sends no `Origin`. CI runs the default scenarios as a third job of the e2e-sso workflow.

Vault's clients send Vault's token in `X-Vault-Token` and nothing in `Authorization`, where ssoxy
wants its per-run token, so the lab sets `VAULT_HEADERS` to `{"Authorization":"Bearer {token}"}`
with `--env`, and Vault's Go client adds those headers to every request.

The default scenarios:

- `vault` runs `vault-mcp-server stdio` through `ssoxy run`: it lists the mounts and the
  secrets under `secret/lab`, reads one, writes one and reads it back. A read of `secret/admin/root`
  must come back as Vault's own `permission denied`, without ssoxy saying to log in. Then the
  `toolsAndExpiry` check: sign out of the IAP stand-in in the browser, and the same ssoxy must work
  again after a new login. The call after the logout must carry ssoxy's message to log in, which
  Vault's client prints from the `errors` list of ssoxy's JSON error.
- `vault-mcp` does the same through `ssoxy mcp https://vault-mcp.lab.test/mcp`.
- `vault-cli` runs `vault kv get`, `put` and `list` and the denied read through `ssoxy run`,
  and the same read without `VAULT_HEADERS`, where the CLI must print ssoxy's refusal.
  Then `vault login -method=oidc` through ssoxy: Chromium follows the Dex URL the CLI prints, Dex
  sends it back to the CLI on `localhost:8250`, and the token the CLI gets must read the lab's
  secrets. Last, after a sign-out, a read must print ssoxy's message to log in.

`vault-no-authorization` runs only when named. It records, and checks nothing, what the CLI and the
MCP server do through ssoxy without `VAULT_HEADERS`: with ssoxy's token in `VAULT_TOKEN`,
with Vault's token there and ssoxy's unused, with `--allow-anonymous`, and with ssoxy's token in
`VAULT_ADDR`'s user info, which Go's HTTP client sends as Basic auth.

[The Vault recipe](https://ssoxy.felipecrs.com/recipes/mcp-servers/vault/) has what they found.

### Adding an app

An app whose lab is too big to share one with the Grafanas gets an overlay of its own, as Argo CD
and Vault do: a `compose.<app>.yaml` that adds its services, overrides the client's `depends_on`, and
sets the client's `SSOXY_LAB` to the app's name, plus its `--<app>` flag in the xtask's list.
`lab.mjs`'s `main()` maps `SSOXY_LAB` to the app's descriptor and runs only that app's scenarios.
`caddy/Caddyfile` and `dex/config.yaml` have a comment where a new app plugs in.

- Behind the IAP stand-in: a site block in `caddy/Caddyfile` with `import iap <upstream>`, its name in
  Caddy's network aliases in `compose.yaml`, and its `/oauth2/callback` in the `oauth2-proxy`
  client's redirect URIs in `dex/config.yaml`. oauth2-proxy derives each site's callback from the
  request, so it needs no change.
- With its own SSO login: a static client for it in `dex/config.yaml`, and a plain `reverse_proxy`
  site.
- In `client/lab.mjs`: what its MCP server needs, next to `GRAFANA`, `ARGOCD` and `VAULT` (how to
  tell the page is logged in, the server's command, or the whole ssoxy command for a remote server
  as in `VAULT_MCP`, a cheap read to probe with, its tool checks, a readiness check, and the form
  ssoxy's expiry message takes if the client shows only part of it, as Vault's does); its sites in
  `SITES` (URL, session cookie, sign-out path, and a `signIn` step if the app has a login page of its
  own); and its scenarios in `SCENARIOS`. `login` fills Dex's form for any site, and
  `toolsAndExpiry` and `sessionCookies` work for any app.
