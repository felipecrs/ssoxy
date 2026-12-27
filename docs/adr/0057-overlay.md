# ADR 0057: An overlay card tells the user what ssoxy waits for

Status: accepted (2026-12-11). Amends [ADR 0008](0008-notifications.md) (the toast backends are gone: a
notice is a card) and [ADR 0011](0011-dialogs.md) (a sign-in that ssoxy can watch for is a card, not a
dialog; every question that needs a yes stays a dialog). Builds on
[ADR 0049](0049-wait-for-the-allow.md) (the wait for the extension's allow),
[ADR 0053](0053-say-when-no-cookie-looks-like-a-login.md) (the "no cookie looks like a login" hint),
[ADR 0051](0051-terminal-dashboard.md) (an agent gets no screen to drive) and
[ADR 0029](0029-cheap-to-maintain.md). Amended by [ADR 0095](0095-allow-from-the-card.md): the card
for a host outside `allow` has an **Allow** button.

## Context

When ssoxy needs the user (sign in, a captcha, allow a site in the extension) it shows an OS toast
(`notify.rs`: WinRT, `osascript`, D-Bus) or an OS dialog (`ask.rs`: TaskDialog, `osascript display
alert`, `zenity`/`kdialog`). The owner's words: they "look really bad", and they want "a persistent
notification/overlay, animated, following the extension design" that says "opening browser", keeps
waiting for the cookie, says "no cookie detected after whatever", lets the user open the sign-in
page from the same card, and ends in "a satisfying green animation". It may replace `notify`.

What there is today (read at `a0284a7c`):

| Where | What it says | Through |
|---|---|---|
| `expiry/login.rs` `renew` | "ssoxy opened {host} in {browser} to renew the session" | `notify::tell` |
| `expiry/login.rs` `guide` | "Sign in to {host}", Continue / Cancel, re-asked with "Still not signed in" | `ask::question` |
| `proxy/mod.rs`, `run.rs` | "needs you to log in", "failed", "got a {status}" | `notify::tell`/`desktop` |
| `webtools/src/tools.rs`, `tools/actions.rs`, `cli.rs` | "needs you" (a check in a page, a site to allow, ADR 0049) | `notify::tell` |
| `takeover.rs` | "Use the screen" / "Not now"; "Try again" (the capture method takes the keyboard) | `ask::question`, `notify::heads_up` |
| `webtools/src/tools/actions.rs` `ask_in_dialog` | "Go ahead" / "Not now" for an agent's action | `ask::question` |
| `capture/src/lib.rs` | "is done", what it copied | `notify::desktop` |

`--notify` and `--ask` (`auto`/`always`/`never`, `SSOXY_NOTIFY`, `SSOXY_ASK`), the top-level and
per-site `notify` and `ask` settings, the dashboard's Settings tab (`tabs/settings.rs`) and
`site/.../reference/dialogs-and-notifications.md` describe them. `crates/ui` is the capture method's
keyboard helpers and draws nothing; the extension's popup (ADR 0049) lists requests and is not touched.

## Decision

### 1. egui, rasterized on the CPU, in a window we make ourselves per OS

The owner chose egui. egui lays the card out, draws its text and shapes and does its hit-testing;
`egui_software_backend` rasterizes egui's meshes into an RGBA buffer on the CPU, so **no GPU, no OpenGL,
no Vulkan, no GTK and no WebKit is needed at run time**; and one small native file per OS puts that
buffer on screen and feeds the pointer and Esc back as egui input: a layered window on Windows
(`UpdateLayeredWindow`), an ARGB window over `x11rb` on Linux (which also reaches GNOME and KDE Wayland
through XWayland), an `NSPanel` over `objc2` on macOS. Neither `eframe` nor `winit` is used (see the
table: neither can present a per-pixel transparent software buffer).

`crates/overlay` (this change) is the part that decides and draws: the cards (`Phase`, a closed list of
`ButtonKind`), a `Scene` with its timing, the egui card (`Scene::frame` returns pixels, a size, the
clicks and whether the pointer is on something clickable), the JSON-lines protocol, and the golden
images. It opens no window. The window backends and the process are in the next part of this section.

### 2. Measured candidates

Everything below was built on this machine (Windows 11, Ryzen 7 5800X, Rust 1.100.1) and, for Linux,
in WSL (Ubuntu, Rust 1.99.1), with the repo's release profile (`opt-level = "z"`, fat LTO, `strip`,
`panic = "abort"`). No window was opened for this work, so **first-frame time and the idle CPU of a
live window were not measured**; the cost of drawing a frame into a buffer was. ssoxy's own release
`ssoxy.exe` is 13.8 MB today. "Size" is the whole binary of a stand-alone program that does only that
backend's job, an upper bound on the delta (ssoxy already holds `windows`, `serde` and the rest, but not egui).

The first question is the egui backend, since it decides whether a GPU is needed:

| egui backend | Size Win / Linux | Cold build | Crates | No GPU? | Per-pixel alpha | Verdict |
|---|---|---|---|---|---|---|
| `eframe` 0.38, glow | 3.82 MB / not built | 98 s | 134 | **No**: needs OpenGL 2+; Windows' built-in `opengl32` is 1.1 and a VM or a server has no driver. Its `default_fonts` are OFL and Ubuntu-font licensed and not in `deny.toml` | window transparency through the GL surface, per OS | Rejected |
| `eframe` 0.38, wgpu | 5.86 MB / not built | 156 s | 157 | **Only partly**: WARP gives a software D3D12 adapter on Windows, but Linux needs a Vulkan driver (lavapipe), which a container may lack | same | Rejected |
| **egui 0.34 + `egui_software_backend` 0.0.3**, own window | **3.41 MB** / **3.61 MB** | 113 s / 49 s | 50 | **Yes**: libc, libm, libgcc_s only | **Yes**: the buffer is premultiplied RGBA and our window takes it as it is | **Chosen** |
| egui + wgpu on a CPU adapter, or egui + our own mesh rasterizer | not built | | | yes | yes | The second is the fallback if the backend is ever abandoned (below) |

The backend is the youngest part: `egui_software_backend` is 0.0.3 (2026-03-29, one maintainer, 11,000
downloads) and is built on egui 0.34 while egui is at 0.38. It is MIT/Apache, and a vendored port to
egui 0.37 exists (`hdrshot-egui-backend`). Pin egui to 0.34 and the backend exactly; if it is
abandoned, a rasterizer for egui's textured, vertex-colored triangles is a few hundred lines
over `epaint`, and the golden images tell whether it draws the same.

The window layer, per OS, with what the other windowing candidates give (all measured the same way, as
stand-alone programs that draw a 360 x 96 card):

| Window layer | Size Win / Linux | Cold build Win / Linux | Needs at run time | Per-pixel alpha, topmost, no focus steal | Verdict |
|---|---|---|---|---|---|
| `winit` 0.30 + `softbuffer` 0.4.8 | 798 KB / 1.85 MB | 26 s / 44 s | libc, libm, libgcc_s | **No alpha on Windows and macOS**: `softbuffer` presents with `BitBlt` (`backends/win32.rs:189`) and `CGImageAlphaInfo::NoneSkipFirst` (`cg.rs:328`). winit has no layer-shell and no work area. `iced`'s software renderer presents through `softbuffer` (2.38 MB) and has the same limit | Rejected |
| **Win32 layered window** | **621 KB** / – | 31 s / – | none (`windows` is in the tree) | yes: `WS_EX_LAYERED`, `UpdateLayeredWindow` with premultiplied BGRA, `WS_EX_TOPMOST`, `WS_EX_TOOLWINDOW` (no taskbar), `SW_SHOWNOACTIVATE` | **Chosen for Windows** |
| **X11 over `x11rb`** (pure-Rust protocol) | – / **819 KB** | – / 12 s | **nothing but libc, libm, libgcc_s** (no libX11, no libxcb) | yes under a compositing manager: a depth-32 visual, `_NET_WM_WINDOW_TYPE_NOTIFICATION`, `_NET_WM_STATE_ABOVE`, input hint off | **Chosen for Linux** |
| Wayland layer-shell over `smithay-client-toolkit` 0.19 | – / 900 KB | – / 27 s | same three libs (`wayland-backend` is pure Rust) | yes on wlroots and KDE; **GNOME has no layer-shell** | Not in v1: XWayland covers the same compositors. sctk 0.21 changed its API; 0.19 was built |
| `NSPanel` over `objc2` | not measured (no Mac) | – | AppKit | `NSWindowStyleMask.nonactivatingPanel`, `setOpaque(false)`, a `CGImage` with premultiplied alpha as the layer's contents | **Chosen for macOS**, built and checked in CI |

Dropped without choosing: `slint` 1.19 is `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR
LicenseRef-Slint-Software-3.0`: GPL would make the binary GPL, and the royalty-free terms are not an OSI
licence and ask for attribution, which an MIT project cannot pass on to its users (not built).
`wry` 0.58 + `tao` 0.38 (570 KB, 63 s) needs WebView2 on Windows and GTK 3 + WebKitGTK on Linux. Not
built: `fltk`, `sdl2` (a C library), `minifb` (no alpha), `pixels`, `floem`, `xilem`, `makepad` (GPU),
`native-windows-gui` (Windows only).

**What egui costs.** A hand-drawn renderer (`tiny-skia` + `fontdue`, built first as the prototype this
ADR replaces) was 0.62 to 0.82 MB all in, with every wrap, truncation and hit-test written by hand. egui
is **about 2.6 MB more** (3.4 MB stand-alone, so roughly +25% on a 13.8 MB binary), for layout, text
wrapping with an ellipsis, shadows, and hit-testing and hover that come ready. The owner decided that
is worth it; the real delta in ssoxy is in Consequences.

The cost of a frame, with the real `Scene` (a waiting card, a 380 x 134 logical pixel window), the repo's
`z` profile:

| | 1x | 2x | Binary |
|---|---|---|---|
| egui + software backend, `opt-level = "z"` (**chosen**) | **0.76 ms/frame** | 1.55 ms | 3.42 MB |
| the same with the egui crates at `opt-level = 3` | 0.56 ms | 1.03 ms | 3.63 MB |
| first frame, a new context with its fonts (render only, no window) | 4.4 ms | | |
| peak working set for the whole run | 10.5 MB | | |

Raising the egui crates to 3 costs 220 KB for 0.2 ms, so the repo's profile stays as it is. (The
hand-drawn version was four times slower at `z` than at 3, which is why a profile override was
considered: `egui_software_backend` caches what did not change, so it is not needed.) At 30
frames a second the spinner is about 2% of a core at 1x and 5% at 2x; a still card asks for no frame at
all (`Scene::next_frame_in` returns `None`), so it costs nothing. Putting a frame on screen (the
`UpdateLayeredWindow` call) is not in these numbers.

#### Testing without a window

`Scene::frame` renders with `Context::run_ui` and a `RawInput` whose `time` is the scene's own injected
time, tessellates, and rasterizes into a `Vec<[u8; 4]>`: no window, no GPU, no clock and no sleep.
`egui_kittest` is not used: its snapshots render with wgpu, which needs an adapter, and its version
follows egui's (0.38, the backend's is 0.34). The golden PNGs (`tests/golden.rs`) compare pixels with a
tolerance of 3 per channel; the images written on Windows pass on Linux, so the rasterizer is
deterministic across the two. Pointer events are queued on the `Scene` and used by the next frame, as a
window backend sends them, so `tests/interaction.rs` clicks the buttons, the ×, and Esc through egui.

#### Fonts and animation

egui's `default_fonts` are off and `FontDefinitions::empty()` is given Inter, subset to Latin (22 KB a
weight, SIL OFL 1.1 with no reserved name, `crates/overlay/assets/Inter-LICENSE.txt`, shipped next to the binary in the
release archives): nothing depends on a font of the system. A glyph the font lacks is drawn as
`?` (the hostile-text golden image has one), after `text::clean` has escaped every control character.

Motion is an easing of the time since a phase began (`anim.rs`), evaluated at egui's input time, rather
than `animate_value_with_time`: that one keeps its state across frames, so a test could not ask for the
frame at 260 ms without stepping to it, and the filmstrips in the golden images are exactly that.

#### Dependencies

`cargo deny check licenses sources` passes with the new crates (egui MIT/Apache, `egui_software_backend`
MIT/Apache, `png` for the tests only). 62 crates, 50 of them new to the lock. Every version is at least
three days old: `.cargo/config.toml`'s `global-min-publish-age` made cargo pick them.

### 3. One overlay process for the user, spawned on demand

Alternatives: a window per `ssoxy` process (no IPC; five agents waiting on five sites show five
unrelated windows that cover each other and cannot stack) or one per-user process (IPC; one stack; one
place for the reduced-motion and theme lookups). **One per user.**

- It is `ssoxy overlay` (a hidden subcommand of the same binary, so nothing new to install or update).
  A process that wants a card connects; if nobody listens it starts `current_exe() overlay`, with its
  own absolute path and never a `PATH` lookup, with `SSOXY_OVERLAY_PROCESS=1` in its environment (it
  runs as the overlay only then, so a shim named like a tool that is given `overlay` still gets its
  argument), detached and without a console
  (`DETACHED_PROCESS | CREATE_NO_WINDOW`, a process group of its own elsewhere,
  `NSApplicationActivationPolicyAccessory`, so no Dock icon), and connects again for up to a second.
  On Windows it inherits no handle: with null stdio alone it still held a piped caller's end of the
  pipe, through the standard handles or a copy `cmd` keeps of a redirected stdout.
- The endpoint is built as the extension's native-host endpoint is (ADR 0036): a named pipe whose ACL
  names only the current user, `reject_remote_clients`, `first_pipe_instance` (so two overlays cannot
  both run) and the client's `check_owner` of the pipe on Windows; a socket in a `0700` directory,
  `0600`, with the peer's uid checked (`peer_cred`) elsewhere. The checks (the user's SID, the
  pipe's ACL, `check_owner`, `peer_uid`) moved from `crates/extension` into `crates/endpoint`, which
  both the extension's host and the overlay use. The Windows
  pipe is opened for **overlapped I/O**: a synchronous handle makes a write wait for a read that is
  waiting for the peer, which hung the first loopback test.
- It exits when it has had no card and no connection for 10 seconds, so a quiet machine has no
  process and the next wait does not pay the start-up twice in a row.
- It owns the window, the stack, the animation clock, the theme (Windows `AppsUseLightTheme`, macOS
  `AppleInterfaceStyle`, Linux the `color-scheme` setting of the XDG settings portal, which GNOME, KDE
  and the others answer, read with `gdbus` or `busctl`, then `gsettings`, then light) and reduced motion
  (Windows `SPI_GETCLIENTAREAANIMATION`, macOS `accessibilityDisplayShouldReduceMotion`, GNOME's
  `enable-animations` through the portal or `gsettings`, and `SSOXY_REDUCE_MOTION=1` anywhere). On Linux
  these programs run on a thread of their own with a second and a half each, so a desktop that hangs
  on them costs nothing. The place is a corner: bottom right on Windows and Linux, top right on macOS,
  inside the work area (`SPI_GETWORKAREA`, `NSScreen.visibleFrame`, on X11 the primary monitor's part
  of `_NET_WORKAREA`). Without a compositor (`_NET_WM_CM_S0` has no owner) the X11 window is drawn
  over the theme's ground instead of transparent, so the corners are square and not black.
- It draws only when something moves or changes (`Scene::next_frame_in`), an input or a message came,
  or the desktop's settings changed: a still card is drawn once, and the loop waits a second at a time
  where a wake-up can end the wait (Windows, X11) and looks every 50 ms where it cannot (macOS).
  When the window system goes away (the X connection closes) the loop ends with an error, the process
  exits and its clients fall back to stderr.

#### The protocol

`crates/overlay/src/protocol.rs`. One JSON object per line, at most 4 KiB, in each direction. `ssoxy`
sends `hello {v}`, then `show {card}` (a card with the id of one on screen replaces it: a wait moves
from phase to phase this way) and `close {id}`. The overlay sends `hello {v}`, `click {id, button}`,
`dismissed {id}` and `gone {id}` (a finished card left by itself). A message it does not know is
ignored, so a newer ssoxy can talk to an older overlay. A card is a host, a browser name, a phase
(`opening`, `renewing`, `waiting_sign_in`, `no_cookie`, `needs_you`, `allow_in_extension`, `done`,
`failed`, `timed_out` and `notice`, each with at most one short line of words, `notice` with a title
of its own) and buttons chosen from a closed list:
`open_sign_in`, `open_browser`, `open_page`, `stop_waiting`. **The label of a button is fixed in the
overlay**, so no sender can write one that says something else. A card's id is the sender's own, up to
64 of `A-Z a-z 0-9 - _ . :`; the overlay gives each its own name on the screen and reports a click
with the sender's id, whole. A sender makes it short and stable from the site (`signin-` and a hash of
the host), and keeps the host as the card's own words. A connection may have 8 cards and the screen
shows 4, with a "+N more waiting" pill for the rest; a sender that has 8 makes room for a card that
says how something ended (`done`, `failed`, `timed_out`, `notice`) by closing its oldest of those, and
is told no for another wait, so it writes the line on stderr. When a
connection ends, a card that shows a wait nobody continues fades out, and one that says how it ended
(`done`, `failed`, `timed_out`, `notice`) stays eight seconds at most, so `ssoxy stopped: ...` is
still readable after the process exited. A client that sends more than 50 messages a second or a
line over 4 KiB is hung up on; the client cuts a card's words to fit the line before it sends.

**Nothing waits for ever.** A client gives the overlay two seconds to greet it and to take each
message; one that does not is down (30 seconds, no second connection), and the wait goes on with the
line on stderr. The overlay tells each client through a thread of its own with a queue of 64 and the
same two seconds, so one that reads nothing is hung up on and never holds the window. No lock is held
across a connection or a write. The overlay keeps listening after a failed accept (it gives up after
twenty in a row and exits, to be started again), takes a lock on a file next to the socket so that of
two started together one exits, removes the socket when it exits, and does not exit while a client is
connecting.

**Who acts on a click:** the `ssoxy` process that showed the card, never the overlay. The overlay
reports `click` and the process, which knows the login URL from its own state, opens the page, stops
its wait or whatever the button means. The overlay never opens a page, runs a command or reads a file.

#### When the overlay is missing

No display (a service session, `DISPLAY` and `WAYLAND_DISPLAY` unset, an SSH shell, `CI`), a refused
connection, a dead overlay, a display that went away: **the wait goes on**, and what is on stderr
today stays on stderr (every message is still a line there, as in ADR 0008). A failure marks the
overlay down for 30 seconds. For a sign-in that is a card, the dialog asks instead, as before the
overlay.

#### GNOME on Wayland

GNOME's compositor has no always-on-top for a normal Wayland window and no layer-shell. The X11
backend through XWayland is a normal X11 client to mutter, which honours `_NET_WM_STATE_ABOVE` and the
window's position for it; XWayland is installed with GNOME on Ubuntu and Fedora. KDE and wlroots
compositors take the same path. If there is no XWayland the overlay says there is no display, and
stderr has the line. The window is `override-redirect`, so no window manager places it, decorates it
or gives it the focus (a managed window with the notification type was placed by the manager, which is
not ours to control), and carries the notification type, `_NET_WM_STATE_ABOVE` and `WM_HINTS` input
false for compositors that look at them; a click gives it the keyboard so that Esc works. The
e2e:wayland containers say whether it works (see "What the end-to-end tests assert"); a layer-shell
backend (F3) is the step after if XWayland falls short.

#### Where the card is used

- `notify::tell`, `desktop` and `heads_up` (what the toast backends showed) are `notice` cards. The
  toast backends (WinRT, `osascript display notification`, `notify-rust` over D-Bus) are removed, with
  `notify-rust`, `windows`' `Data_Xml_Dom` and `UI_Notifications` features and the
  `HKCU\Software\Classes\AppUserModelId` key. `--notify` keeps its name and its three values; `auto`
  is also off where there is no display. Nothing shows under `SSOXY_NO_OPEN`.
- `login::renew` shows `renewing` and, when the site renews the session, `done`.
- `login::guide` for a method that can read the session without the user (`renews_within` is set) and
  does not take the screen shows `waiting_sign_in` and **polls the session itself** every
  `polls_every`: no Continue to click. `no_cookie` appears after 30 seconds, `needs_you` when a read
  needs the user (a browser to quit), `done` when the session shows up, `timed_out` after ten minutes.
  The buttons open the sign-in page again (the process, not the overlay, opens it) and stop waiting,
  as do the × and Esc. The capture method takes the screen after Continue, which is a consent, so it
  keeps its dialog, and `--ask never` still means no login page opened by ssoxy and no dialog.
- The wait for the extension's allow (ADR 0049) is an `allow_in_extension` card that stays while
  ssoxy waits and says "Allowed" for a moment when the user clicks Allow in the extension: the card
  has no button for it, since only the user's click in the extension allows a site. Without an
  overlay it is the notice it was.

### 4. The card: states, motion, look

The look is the extension's (`ssoxy.css`: the same surface, border, accent, ok, warn and bad colors, light
and dark; a test reads the stylesheet and fails when the two differ), 12 px corners, a soft shadow, Inter,
ease-out motion and the extension's `--ok` green for success. Words are plain:

| Phase | Says | Moves |
|---|---|---|
| `opening` | "Opening Brave…" | spinner |
| `waiting_sign_in` | "Waiting for you to sign in to {host}", "0:42 · watching Brave for your sign-in", [Open sign-in page] [Stop waiting] | spinner whose arc breathes, a ring that spreads and fades every 1.6 s, the clock |
| `no_cookie` (ADR 0053) | "No sign-in cookie yet for {host}", "0:46 · ssoxy checked the cookies of {host} in Brave: no cookie looks like a login yet. Keep signing in there." | the same, amber |
| `needs_you` | "{host} needs you", the reason (a captcha, a consent page), [Open page] | pulse |
| `allow_in_extension` (ADR 0049) | "Allow {host} in the ssoxy extension", "Click the ssoxy icon in Brave, then Allow.", [Open browser] | pulse |
| `done` | "Signed in to {host}", "Cookies found. Carrying on." | the disc pops (ease-out-back), the check draws itself (ease-out), a soft ring leaves; the card leaves after 2 s |
| `failed` | "Could not read your session for {host}", the first line of ssoxy's error | the card shakes once, red |
| `timed_out` | "Stopped waiting for {host}", "Run the command again to retry." | amber |

Cards enter with a slide and a fade (220 ms) and leave with a fade (180 ms). With reduced motion on there
is no slide, spin, pulse, shake or ring: the spinner stands still, the check is there at once, and only
the clock changes. At most 4 cards show, fewer when they would be taller than a screen (a long host
makes a card that asks for it tall); the rest are a pill. Esc dismisses the front card.

**Keyboard and focus.** A card never takes the focus by itself: it is shown without activation
(`SW_SHOWNOACTIVATE`, an X11 input hint of false, a non-activating panel), so typing elsewhere goes
on. A click on a card does give it the focus, and then Esc closes it and Tab and Enter reach the
buttons. Nothing else can reach them, and a card that cannot take the focus cannot hear Esc:
that is the cost of not stealing it, and the reason `WS_EX_NOACTIVATE` is left off.

The golden images (`crates/overlay/tests/golden/`, 380 px wide at 1x) are the design as drawn:
`opening_dark`, `waiting_dark`, `no_cookie_dark`, `needs_you_dark`, `allow_in_extension_dark`,
`done_dark`, `failed_dark`, `timed_out_dark` and, in light, `waiting_light`, `needs_you_light`,
`done_light`, `failed_light`; `stack_dark`, `overflow_dark`, `waiting_dark_2x`, `waiting_dark_calm`
(reduced motion), `hostile_dark` (text from outside), and four filmstrips: `anim_success_dark`,
`anim_waiting_dark`, `anim_failed_dark`, `anim_enter_dark`. `tests/interaction.rs` clicks the buttons, the × and
Esc through egui's input.

### 5. Threat model: the overlay never approves

Today's `ask` dialogs are OS-owned: an agent that runs `ssoxy` cannot answer one, because it is a
window of the OS it cannot reach (ADR 0051 keeps a pseudo-terminal from becoming a screen it can
drive). The overlay is a window of ssoxy's own, in a process of the user's, over a socket that any
process of the user can open. So:

| Who or what | Can it do harm? |
|---|---|
| Another user | No: the pipe's ACL and the socket's directory name only the user, and the client checks who owns the endpoint before it talks (as the extension's does). |
| Any process of the same user, including an agent | It can connect and show a card, as it can show a toast or any window today. A card carries no URL, no command and no free label: only a host, one line of words and buttons from the closed list. A click is delivered to the connection that sent the card, so one process cannot receive another's click and cannot answer another's question. What the agent could show it can already do: open a page itself. It cannot make the overlay open anything: the overlay starts no program on a card's say-so. On Linux it runs `gdbus`, `busctl` and `gsettings`, read-only and with fixed arguments, to read the desktop's theme; they are found in `/usr/bin` and `/bin` only, never through `PATH`. This is the same trust as an agent writing a message on the terminal; it is not a boundary, and is not claimed as one. |
| A process that starts a fake overlay first | It gets the cards the real one would, which hold a host name and a phase. The client's owner check stops another user; a process of the same user could read ssoxy's log and the files in its folder just as well. The overlay is started from `current_exe()`, never `PATH`, and the endpoint comes from `SSOXY_HOME`, the variable that already redirects ssoxy's own state, so there is no new variable for a spoof to ride on. |
| Synthetic input (`SendInput`, `PostMessage`, an accessibility API) or a pseudo-terminal | It can press a button on a card. Every button navigates or stops waiting, and does what the sender already decided: the process that showed `open_sign_in` opens the login URL from its own state. There is no button that approves. |
| A flood | One connection: 8 cards and 4 KiB a line (both in the protocol already); and the overlay caps a client at 50 messages a second and itself at sixteen clients. The overlay's cost is bounded, and when it fails the wait goes on. |
| A card that lies about itself | The words are cleaned (`text::clean`: control characters, bidirectional overrides and zero-width characters become visible `\u{..}` escapes, one line, at most 400 characters; a glyph the font lacks is a `?`), and a test draws a hostile string. No cookie value, query or page text is ever sent (ADR 0044): a card's words are ssoxy's own. |

**The decision rule.** Progress, tracking and "open this page" move to the overlay. **Anything that
approves stays where it is**, an OS dialog or the extension's popup:

- the action-confirmation gate (`ask_in_dialog`, "Go ahead"), the allow list, and the question before
  the capture method takes the keyboard (`takeover.rs`, "Use the screen" and "Try again"). The overlay
  is no stronger than the OS here: an agent could click it, and the OS dialog it cannot;
- the sign-in guide's Continue for a method that takes the screen (`SignIn::takes_screen`), where
  Continue is the user's consent. For the others there is no Continue: ssoxy reads the session again
  by itself and the card turns green when it is there.

`--ask never` keeps its meaning and is not weakened: it still means ssoxy shows no question and never
waits on one. `--notify` stays the name of the switch for the card (`never` shows nothing but the stderr
line; `auto` turns it off on `CI`), because the card is what a notification now is and a rename would
break every script and config for no gain; its help and the docs say what it does now.

## Consequences

- A user sees one card that follows the wait, rather than a toast and then a dialog. The card can say
  "still waiting" and "no cookie yet" because the wait loop in `expiry/` has those facts.
- The binary grows by 1.5 to 3.3 MB, measured in the pull request's CI build job against the last
  master build (the stand-alone estimate was 3.4 MB, egui 2.6 MB of it). The toast backends it
  replaces (`notify-rust` and its D-Bus stack, WinRT's toast features) are already out of that number.

  | Target | master | overlay | Delta |
  |---|---|---|---|
  | x86_64 Linux | 17.17 MB | 20.47 MB | +3.31 MB |
  | aarch64 Linux | 14.30 MB | 16.11 MB | +1.81 MB |
  | x86_64 Windows | 13.79 MB | 16.97 MB | +3.18 MB |
  | aarch64 Windows | 12.90 MB | 14.89 MB | +1.99 MB |
  | x86_64 macOS | 12.83 MB | 16.04 MB | +3.20 MB |
  | aarch64 macOS | 10.30 MB | 11.76 MB | +1.46 MB |

  The release build jobs took 1 minute longer on Linux and 4 to 4.5 minutes longer on Windows and
  macOS than master's, with the new dependencies not in the build cache yet.
- The binaries built on a runner whose glibc is newer than the one they run on bind `acosf` and
  `atan2f` (egui's) to symbol versions that only glibc 2.43 has: the Linux e2e jobs that run a binary
  built on the runner in a container run on `ubuntu-24.04` for that. The release binaries link
  against glibc 2.28 as before.
- The overlay's window code can only be shown to work on a screen, which this work could not use. The
  three backends compile on their OS, and the loopback and serve tests run the process, the protocol
  and the endpoint end to end with a surface that opens no window. The window itself runs only in the
  Windows VM, the macOS runner and the two Wayland containers (`e2e/tests/screen/overlay.rs`).
- Esc closes a card once the user has clicked it. On macOS the panel is a subclass that answers `YES` to
  `canBecomeKeyWindow`, since a borderless panel cannot become key otherwise; being non-activating it
  still does not make ssoxy the active app.
- A sign-in that is watched is read at the method's own `polls_every`, as `renew` already did, so a
  method whose read can prompt (a keychain, a browser to quit) is not polled faster than it allows.

## What the end-to-end tests assert

`e2e/tests/screen/overlay.rs` starts the real `ssoxy overlay` through the client, shows a card for each
phase and checks what the desktop says: the window exists with the card's width; on Windows its class
and title, `WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW` and no `WS_EX_APPWINDOW`, and that it
is not the foreground window; on X11 an ARGB (depth 32), override-redirect window with the
notification type and `_NET_WM_STATE_ABOVE`; on macOS a window of the `ssoxy` process at layer 25.
Showing and changing cards does not move the keyboard focus (foreground window, X input focus,
`lsappinfo front`). A click sent as the OS's own input (`SendInput`, XTEST, `CGEventPost`) comes back as
`click`. A finished card leaves, and the overlay ends after ten idle seconds. Pixels are **not**
compared on a screen: a layered window over a wallpaper is no exact assertion, and the golden images
run in the normal suite. What a platform could not do prints `NOT ASSERTED: ...` and is listed in the
pull request.

## Known limits

- **Windows job objects.** mcpproxy runs a server in a job that nothing breaks away from and kills with
  the server. The overlay is started by `CreateProcess` with `DETACHED_PROCESS`, which keeps the
  console off but does not leave the job: under such a host the overlay dies with the first ssoxy that
  started it, and the next one starts another (a card flickers once). Measure: run `ssoxy web mcp`
  under mcpproxy, show a card, stop the server, and see whether `ssoxy overlay` is still there. If it
  is not, the way out is `CREATE_BREAKAWAY_FROM_JOB`, which fails where the job forbids it, so it would
  be tried first and without it after.
- **One overlay per `SSOXY_HOME`, not per desktop.** The endpoint's name is the user's (and the home's),
  so two desktops of one user (a remote session beside the console, fast user switching with the same
  runtime directory) share one overlay, which draws on the desktop that started it. Measure: log in
  twice as one user, run a command in each, and see where the cards show. The fix is the session's id
  (`WTSGetActiveConsoleSessionId`, `XDG_SESSION_ID`) in the name.
- **Clicks on Wayland.** XTEST does not reach an XWayland window in the Mutter and KWin containers, so
  the e2e cannot press a button there. A person's pointer does reach it; the unchecked part is only
  the test's input.

## What was not checked

- Anything on a real screen on this machine (no window may open here): first-frame time, the cost of
  presenting, idle CPU of a live window, per-pixel alpha, always-on-top and focus on each OS and
  compositor. The e2e jobs are the first run of the window code.
- A watching sign-in whose overlay dies half way shows its card again each time it looks, which starts
  an overlay if it can, and says so once on stderr while it cannot.
- Windows ARM.
- `softbuffer` or `winit` versions newer than 0.4.8 and 0.30, if they have changed alpha handling since.
- Whether GNOME on Wayland honours `_NET_WM_STATE_ABOVE` and a requested position for an XWayland window.
- The pointing-hand cursor over a button and Esc on a clicked card on macOS, and
  `AllowSetForegroundWindow` on a click on Windows (that the browser then comes to the front): both are
  written to the platform's documentation and were not seen working.
- On X11: the primary monitor's work area on a machine with more than one monitor, a desktop with no
  compositor (the opaque fallback), and the focus going back to the window that had it after a click.
  The e2e desktops have one monitor and a compositor.
- The settings portal's `enable-animations` for reduced motion: whether any desktop answers it was not
  checked; GNOME's `gsettings` is the fallback.
- The `smithay-client-toolkit` 0.21 layer-shell API (0.19 was built).
