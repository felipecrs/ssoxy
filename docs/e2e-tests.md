# End-to-end tests

The tests in `e2e/` run the real `ssoxy-ui` and `ssoxy-capture` binaries against the fake upstream
and drive a real Chrome. For `ssoxy-ui` they check the clipboard read from the outside: navigate the
address bar to `view-source:<url>`, copy the body with the browser's own select-all, and read it back
through the proxy. For `ssoxy-capture` they check the DevTools capture: copy the page's request as
cURL, read the `Cookie` header off the clipboard, and replay it. The other methods' browser
end-to-end tests live with their crates and run in the normal suite; this harness is only for the
screen methods, which need a real desktop.

`e2e` and `xtask` are workspace members that are not default members, so a plain `cargo test` or
`cargo build` never touches them and their dependencies stay out of every shipping binary. The screen
read launches Chrome and injects `Ctrl+L` / `Ctrl+A` / `Ctrl+C`, so it steals keyboard focus and
needs an interactive Windows desktop. The tests refuse to run unless `CI` is set, so a stray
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
  closes its own Chrome window on a clean profile. The fake upstream runs in the test process, so the
  whole exchange stays on the VM's loopback.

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

The task runs `cargo xtask e2e`, which builds `ssoxy-ui`, `ssoxy-capture` and the tests, then runs
the tests in the VM. Arguments after `--` go to the tests, so this runs only the planted-body case:

```sh
mise run e2e -- reads_the_planted_body
```

`logon.ps1` is copied into the shared folder on every run, so changing it doesn't need a new image.

## The cases

All of them drive a real Chrome against the fake upstream (`crates/core/src/testkit.rs`). For
`ssoxy-ui`:

- `reads_the_planted_body` fetches `/plant` and asserts the proxy returns a 200 and the planted JSON,
  so the whole chain works: address bar, `view-source`, the browser's copy, the clipboard read.
- `reports_logged_out_when_the_page_redirects_away` fetches `/redirect`, which bounces to `/echo`, a
  different resource that itself returns valid JSON. The settled-URL guard must notice the browser
  left the requested page and report a logged-out 401, never pass `/echo`'s body off as the answer.

For `ssoxy-capture` (in `e2e/tests/screen/capture.rs`), the cases rely on `/login`, which sets an
`HttpOnly` session cookie and a persistent one, and POST through the proxy to `/echo`, which echoes
the cookies and method it received:

- `capture::launch_captures_the_httponly_session_and_replays_a_post` starts Chrome on a throwaway
  profile, so the capture's reload of `/login` carries both cookies. The POST must arrive with both,
  `HttpOnly` one included, and stderr must name the cookies without printing their values.
- `capture::attach_captures_from_the_running_browser_in_a_new_window` starts Chrome itself, logs in,
  and then runs `--attach`, which opens a new window in that running browser, captures there and
  closes it. The session cookie lives only in that browser's memory, which is the case attach mode
  is for. It captures on `/redirect`, which bounces to `/echo` on the same site, so it also checks
  that a capture URL that redirects still works.
- `capture::a_browser_with_no_session_stops_with_a_clear_error` captures on `/echo` with a fresh
  profile. The copied request carries no cookies, so ssoxy must stop with its failure code and say so
  rather than start the command with an empty jar.

## Adding a case

Add a `#[test]` to `e2e/tests/screen.rs`. Call `require_harness()` first (it returns early off the
harness), then read a path through `read_through_browser()`, which starts the fake upstream, runs
`ssoxy-ui`, and returns the probe's output. The probe prints `STATUS <code>`, a blank line, then the
body, so assert on that. The screen read steals global focus, so a module-wide lock serializes the
cases; keep them using `read_through_browser()` rather than launching Chrome another way.

## Limitations

- `ssoxy-ui` is Windows only on this branch, so its cases run only in the VM. `ssoxy-capture`'s
  cases also run on macOS, on a hosted runner (below).
- They read small JSON bodies only; `view-source:` of a large page is slow, and the read is validated
  by a JSON parse.
- Chrome is not version-pinned: the image installs the latest enterprise MSI. The image is a
  rebuilt-rarely cache, so this is reproducible enough.
- Only one local run can go at a time, since runs share the VM's container and cache.
- On Windows, Docker in WSL only stays up while a `wsl.exe` process is open. The xtask keeps one open
  while it runs, but a container started by hand dies shortly after the command returns.

## ssoxy-capture on macOS

`.github/workflows/e2e-macos-capture.yml` runs the three `capture::` cases directly on a hosted macOS
runner, with no VM: it is Apple hardware with a logged-in desktop, and its image grants Accessibility
to the runner agent and `/bin/bash`, which typing into Chrome and reading its accessibility tree need.
It builds `ssoxy-capture`, sets `SSOXY_CAPTURE_BIN`, and runs
`cargo test --package ssoxy-e2e -- 'capture::'`. On a failure it uploads a screenshot of the desktop.
The attach case cannot read other apps' window titles there, so it waits a fixed 10 seconds for its own
Chrome to load `/login`, checks that Chrome is still running, and prints the Chrome processes.

## How CI runs the live read

A hosted GitHub Windows runner cannot run this read: it injects keystrokes into the launched Chrome
window, and the runner will not deliver them even once the window is foregrounded (which the method
confirms). So the normal CI only compiles and lints `e2e`/`xtask` on Windows.

The live read runs instead in the same Windows VM, on an Ubuntu runner
(`.github/workflows/e2e-windows-vm.yml`). GitHub's hosted x64 Linux runners expose `/dev/kvm`, so the
VM gets a real console session where the keystrokes land. A Windows runner cross-builds the three
binaries (so no Windows-automation crate has to compile for Linux); the Ubuntu job enables KVM, puts
the VM's disk on the `/mnt` scratch mount (the runner's `/` is too small), and runs `mise run e2e`,
which takes the prebuilt binaries through `SSOXY_E2E_UI_EXE`, `SSOXY_E2E_CAPTURE_EXE` and
`SSOXY_E2E_TEST_EXE`. It is gated to changes under `crates/ui/`, `crates/capture/`, `e2e/` and
`xtask/`, plus manual dispatch, because each run rebuilds the Windows image. The KVM capability is undocumented and x64-only, so the job fails fast if `/dev/kvm` is
missing.
