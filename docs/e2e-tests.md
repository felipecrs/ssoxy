# End-to-end tests

The tests in `e2e/` run the real `ssoxy-ui` binary against the fake upstream and drive a real Chrome,
so they check the screen method's clipboard read from the outside: navigate the address bar to
`view-source:<url>`, copy the body with the browser's own select-all, and read it back through the
proxy. The other methods' browser end-to-end tests live with their crates and run in the normal
suite; this harness is only for the screen method, which needs a real desktop.

`e2e` and `xtask` are workspace members that are not default members, so a plain `cargo test` or
`cargo build` never touches them and their dependencies stay out of every shipping binary. The screen
read launches Chrome and injects `Ctrl+L` / `Ctrl+A` / `Ctrl+C` (Cmd on macOS), so it steals keyboard
focus and needs an interactive desktop: Windows in a VM, or macOS on a hosted runner
([below](#macos)). The tests refuse to run unless `CI` is set, so a stray
`cargo test -p ssoxy-e2e` on your desktop cannot hijack your keyboard.

## How it works

- [dockur/windows](https://github.com/dockur/windows) runs Windows in a container, in a real console
  session, which is what the screen read needs: a focused window and working keyboard input.
- The screen method drives whatever Chrome it finds in a standard install location, so the VM image
  bakes Chrome in. While building the image, the xtask copies Google Chrome's enterprise MSI into a
  folder shared with the host; `e2e/logon.ps1` installs it, then powers off, so Chrome is part of the
  image every later run starts from.
- While building the image, the xtask passes dockur a `COMMAND` that makes Windows run
  `e2e/logon.ps1` from the shared folder at every logon. If the tests are there, the script runs them
  and writes their output and exit code back; if not, it is the image build, so it installs Chrome and
  powers off.
- `xtask/` boots the VM with QEMU's `-snapshot`, so whatever a run writes to disk is discarded and
  every run starts clean, from the image that already has Chrome.
- The tests run `ssoxy-ui` in launch mode with a throwaway `--user-data-dir`, so each case opens and
  closes its own Chrome window on a clean profile (the attach-mode cases start their own Chrome the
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

The task runs `cargo xtask e2e`, which builds `ssoxy-ui` and the tests, then runs the tests in the
VM. Arguments after `--` go to the tests, so this runs only the planted-body case:

```sh
mise run e2e -- reads_the_planted_body
```

`logon.ps1` is copied into the shared folder on every run, so changing it doesn't need a new image.

## The cases

All of them drive a real Chrome against the fake upstream (`crates/core/src/testkit.rs`):

- `reads_the_planted_body` fetches `/plant` and asserts the proxy returns a 200 and the planted JSON,
  so the whole chain works: address bar, `view-source`, the browser's copy, the clipboard read.
- `reports_logged_out_when_the_page_redirects_away` fetches `/redirect`, which bounces to `/echo`, a
  different resource that itself returns valid JSON. The settled-URL guard must notice the browser
  left the requested page and report a logged-out 401, never pass `/echo`'s body off as the answer.
- `reports_logged_out_when_the_page_redirects_to_another_host` reaches the fake upstream as
  `localhost`, so `/redirect` lands on another host (`127.0.0.1`), the way an expired session lands on
  a login page elsewhere. It must read as logged out, not time out.
- `attach_reads_the_page_it_asked_for_not_the_one_already_shown` starts Chrome, brings it to the
  front, and runs three `ssoxy-ui --attach` reads in its one tab: `/plant`, then `/slow` twice.
  `/slow` answers after 3 seconds with a body that changes on every request, and Chrome keeps the old
  page and its title until the new one commits. Each read must wait for the page it asked for: the
  first `/slow` must not read as logged out because the tab still shows `/plant`, and the second must
  not return the first one's body.
- `attach_refuses_when_the_browser_is_not_frontmost` (macOS only) starts Chrome, puts Finder in front,
  and runs `ssoxy-ui --attach`. It must refuse with a 502 rather than type the URL into Finder.
- `attach_refuses_a_window_without_an_address_bar` (macOS only) starts Chrome with only an `--app`
  window, the kind an installed web app opens, and runs `ssoxy-ui --attach`. The window passes the
  frontmost check but has no address bar, so it must refuse with a 502 rather than type the URL into
  the page.

## Adding a case

Add a `#[test]` to `e2e/tests/screen.rs`. Call `require_harness()` first (it returns early off the
harness), then read a path through `read_through_browser()`, which starts the fake upstream, runs
`ssoxy-ui`, and returns the probe's output. For another host name or attach mode, take `SCREEN_LOCK`
and call `read_as()` with a fake upstream's port instead; `start_chrome()` starts the Chrome an
attach-mode read drives and waits for it to be in front. The probe prints `STATUS <code>`, a blank line, then the
body, so assert on that. The screen read steals global focus, so a module-wide lock serializes the
cases; keep them on these helpers, and take the lock before anything else that moves focus.

## Limitations

- The screen method runs on Windows and macOS only, so these tests do too.
- They read small JSON bodies only; `view-source:` of a large page is slow, and the read is validated
  by a JSON parse.
- Chrome is not version-pinned: the image installs the latest enterprise MSI. The image is a
  rebuilt-rarely cache, so this is reproducible enough.
- Only one local run can go at a time, since runs share the VM's container and cache.
- On Windows, Docker in WSL only stays up while a `wsl.exe` process is open. The xtask keeps one open
  while it runs, but a container started by hand dies shortly after the command returns.

## How CI runs the live read

A hosted GitHub Windows runner cannot run this read: it injects keystrokes into the launched Chrome
window, and the runner will not deliver them even once the window is foregrounded (which the method
confirms). So the normal CI only compiles and lints `e2e`/`xtask` on Windows.

The live read runs instead in the same Windows VM, on an Ubuntu runner
(`.github/workflows/e2e-windows-vm.yml`). GitHub's hosted x64 Linux runners expose `/dev/kvm`, so the
VM gets a real console session where the keystrokes land. A Windows runner cross-builds the two
binaries (so no Windows-automation crate has to compile for Linux); the Ubuntu job enables KVM, puts
the VM's disk on the `/mnt` scratch mount (the runner's `/` is too small), and runs `mise run e2e`,
which takes the prebuilt binaries through `SSOXY_E2E_UI_EXE` and `SSOXY_E2E_TEST_EXE`. It is gated to
changes under `crates/ui/`, `e2e/` and `xtask/`, plus manual dispatch, because each run rebuilds the
Windows image. The KVM capability is undocumented and x64-only, so the job fails fast if `/dev/kvm` is
missing.

## macOS

On macOS the same cases, plus the two macOS-only attach cases, run directly on a hosted GitHub macOS
runner on Apple silicon (`.github/workflows/e2e-macos.yml`), with no VM. That runner is a real Mac
with a logged-in desktop,
and its image already grants Accessibility to the runner agent and `/bin/bash` in the TCC database
([actions/runner-images](https://github.com/actions/runner-images/blob/main/images/macos/scripts/build/configure-tccdb-macos.sh)).
That is the one grant the macOS read needs, to type and to read the window title. `ssoxy-ui` gets
no grant of its own: macOS attributes it to the app that started it, the runner here and your
terminal on your own Mac. The job makes sure Chrome is in `/Applications`, builds `ssoxy-ui`, and
runs `cargo test -p ssoxy-e2e` with `SSOXY_UI_BIN` pointing at it (GitHub sets `CI`). If the read
fails, it uploads a screenshot of the desktop. It runs only for changes under `crates/core/`,
`crates/ui/`, `e2e/`, `Cargo.lock` and its own workflow file.

`mise run e2e` always uses the Windows VM. To run the macOS cases by hand on a Mac, allow
Accessibility for your terminal and expect to lose the keyboard for about 20 seconds:

```sh
cargo build -p ssoxy-ui
CI=1 SSOXY_UI_BIN="$PWD/target/debug/ssoxy-ui" cargo test -p ssoxy-e2e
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

A hosted macOS runner has none of these problems, so that is where the macOS read is verified.
