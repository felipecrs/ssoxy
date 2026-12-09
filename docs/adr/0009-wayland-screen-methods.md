# ADR 0009: The screen methods on Linux, Wayland only

Status: accepted (2026-12-01). Partly superseded by ADR 0025 (2026-12-05): the Linux backend of `ssoxy-ui` went with `ssoxy-ui`, and the capture method keeps its Wayland backend. It shipped in v0.3.0, verified end to end on GNOME and KDE Plasma in containers. X11 is out of scope.

## Context

The screen methods (ADR 0006, ADR 0007) work through the browser's visible interface: they type
into the address bar or DevTools and read the result back. On Windows and macOS they inject keys
with `enigo`, read window titles from the system, and read the page off the clipboard.

Wayland takes all three away from an ordinary program, on purpose. A client cannot send input to
another client's window, cannot see which window has focus or what any other window is called, and
can read the clipboard only while one of its own windows has keyboard focus. What is left are the
desktop's own services on D-Bus, each designed with consent in mind:

- the XDG desktop portal's RemoteDesktop interface, which hands a program keyboard and pointer
  control after the desktop asks the user in a dialog;
- AT-SPI, the accessibility bus that screen readers such as Orca use, where applications publish
  their windows and widgets, including the window titles, which widget has focus, and its text;
- clipboard access through the portal (a RemoteDesktop session can include it) or through the
  `ext-data-control` protocol, which only some compositors offer.

The owner asked for Wayland only (no X11), working on the mainstream desktops (GNOME and KDE
Plasma), with no root and nothing to set up beyond a one-time consent.

## Decision

`ssoxy-ui` on Linux keeps the method of ADR 0006 (type `view-source:<url>`, confirm the page from the
window title, read the body, parse it as JSON) and swaps the means:

1. Keys go through the RemoteDesktop portal, keyboard only, as keysyms (`NotifyKeyboardKeysym`).
   The session asks to persist until revoked, and the portal's restore token is kept in
   `$XDG_STATE_HOME/ssoxy/<binary>.remote-desktop-token` (mode 0600), so the desktop's dialog shows
   once. Each read holds a session only while it runs.
2. Everything is read over AT-SPI: the browser window's title and whether it is the active window,
   the focused address bar and its text, and the view-source page's text. Nothing passes through
   the clipboard.

`ssoxy-capture` on Linux keeps the flow of ADR 0007 (open DevTools, show the Network panel, hard-reload,
find the page's request) with the same two pieces. Its one different step is the last: instead of
copying the request as cURL and reading the clipboard, it selects the request's row and reads its
`Cookie` header from DevTools' Headers pane over AT-SPI, so the session never touches the clipboard
either. ADR 0007's "On Linux (Wayland)" section has the details.

### Input: the RemoteDesktop portal, with keysyms

The portal is the one input path GNOME and KDE both offer to an unprivileged program, and the only
one with a consent step the desktop owns. ssoxy asks for the keyboard alone (`types = 1`), never
the pointer or a screen. It sends keysyms rather than keycodes: the desktop maps each keysym to a
key in the user's own layout, and `Ctrl+L` is Control plus whatever key makes `l`. With GNOME on a
German layout, where `/`, `:` and `y` sit on other keys than on a US one, all the e2e cases passed.
A layout without Latin letters cannot work on GNOME: Mutter types a keysym only if the active layout
has it (`pick_keycode_for_keyval_in_current_group_in_impl` drops the others with "No keycode found
for keyval"). With a Russian layout, the URL's letters never reached the address bar and `Ctrl+L`
did not focus it, so the read stopped with an error that names the layout as a likely cause. That
is the same Latin-layout limit the macOS backend has (ADR 0006). KDE on other layouts is not
tested.

Rejected:

| Option | Why not |
|---|---|
| libei through the portal's `ConnectToEIS` (`reis`, or `enigo`'s libei backend) | the same consent, plus a keymap to load and keysyms to translate in ssoxy; `enigo` marks its libei backend experimental. The portal's own `Notify*` calls already do the mapping in the desktop. |
| wlroots `virtual-keyboard` / `virtual-pointer` protocols | GNOME and KDE do not offer them, they need a keymap upload, and there is no consent step: any client may type. |
| `/dev/uinput` | needs root or a udev rule, and types into whatever has focus with no consent at all. |

### Reading: AT-SPI, not the clipboard

Chromium publishes its browser windows on AT-SPI, with the frame's name being the window title
(`view-source:127.0.0.1:<port>/plant - Google Chrome`, the same text the Windows and macOS backends
read, so `title_shows` is shared unchanged), the `active` state on the window that has focus, the
address bar as an `entry` with its text and selection, and the page's content, down to the
view-source table's `line-content` cells.

That gives ssoxy three guards no other platform has as directly:

- it checks that the browser's window is the active one before every burst of keys (its frame
  carries `active`), so it does not start typing into a terminal or chat window, and stops at the
  next burst if focus moves. A burst is sent whole: the URL is one burst, so focus that moves while
  it is typed is caught only before the next key, which is Enter;
- after `Ctrl+L` it waits for a focused `entry` outside any web document, with all its text
  selected, which is the address bar taking the shortcut, not a field a page draws;
- before Enter it reads the address bar's text back and presses Enter only on the exact URL. When
  history completes the URL inline, the completion is selected, and Delete drops it first.

The body is the text of the `line-content` cells, one per line, read through the Text interface,
which keeps whitespace as served (the accessible name collapses runs of spaces; the text does not).

The clipboard was measured and works: after `Ctrl+A`/`Ctrl+C`, the portal's `SelectionRead` on the
same RemoteDesktop session returned the body byte for byte on both GNOME and KDE. It is still not
used, because:

- KDE's clipboard manager, Klipper, runs by default and keeps a history of everything copied
  (KDE's handbook: "Clipboard is always saved"), so the body would land in a history file. The
  AT-SPI read leaves no copy anywhere.
- It would overwrite the user's clipboard on every read.
- `ext-data-control`, the protocol clipboard tools use, is missing on GNOME, where the usual
  workaround is a hidden window that briefly takes focus (wl-clipboard's).

### Chromium joins AT-SPI only when accessibility is on

Chromium decides once, at start, whether to publish itself on AT-SPI: it does if
`ACCESSIBILITY_ENABLED=1` (or `GNOME_ACCESSIBILITY`, `QT_ACCESSIBILITY`) is set, or if the
accessibility bus reports `org.a11y.Status.IsEnabled`, or if GNOME's `toolkit-accessibility` setting
is on (`AtkUtilAuraLinux::ShouldEnableAccessibility`). It then builds its tree lazily, once a client
asks for an object's attributes, as Orca does.

- Launch mode starts the browser with `ACCESSIBILITY_ENABLED=1`, so it needs nothing from the user.
- Attach mode drives the user's running browser, which is on AT-SPI only if accessibility was on
  when it started. If it is not there, ssoxy refuses before it asks the desktop for the keyboard,
  so no dialog shows, and says how to turn it on: `ACCESSIBILITY_ENABLED=1` in the browser's
  environment, or for the whole session `gsettings set org.gnome.desktop.interface
  toolkit-accessibility true` on GNOME, or `busctl --user set-property org.a11y.Bus /org/a11y/bus
  org.a11y.Status IsEnabled b true` on KDE Plasma and other desktops; then restart the browser.
  ssoxy never flips a session-wide setting itself.

### Consent, as measured

The first read of a run starts the portal session, and the desktop shows its dialog:

| Desktop | Dialog | What the user does | Remembered |
|---|---|---|---|
| GNOME 50 (xdg-desktop-portal-gnome) | "Remote Desktop" | turn on "Allow Remote Interaction", then "Share" (Share stays disabled until then) | "Remember This Selection", on by default |
| KDE Plasma 6.6 (xdg-desktop-portal-kde 6.6.7) | "Remote Control" | "Approve" | "Allow restoring on future sessions", on by default |

With the restore token, later sessions start without a dialog: in each e2e run, one dialog was
answered for all the reads of all the separate `ssoxy-ui` processes the cases start, and one for all
the captures of the `ssoxy-capture` processes, and deleting the token brought the dialog back, on
both desktops. A refused dialog stops the read with an error that says so. Each read or capture
starts its own session and ends it when done, so the desktop shows that it is being controlled only
while ssoxy types.

## Support

| Desktop | Status |
|---|---|
| GNOME 50 on Wayland, Google Chrome 158 | works; all `ssoxy-ui` and `ssoxy-capture` e2e cases pass in a container, locally and on CI |
| KDE Plasma 6.6 on Wayland, Chromium 156 | works; the same cases pass in linuxserver.io's webtop, locally and on CI |
| Sway, Hyprland, river, labwc and other wlroots compositors | not supported: their portals (`xdg-desktop-portal-wlr`, `-hyprland`) have no RemoteDesktop interface; Hyprland's is an open pull request. ssoxy stops with an error naming the missing portal. |
| COSMIC, Budgie, others with their own portal | not tested |
| X11 sessions | not supported |
| Browsers from Flatpak or Snap | not tested; their sandboxes change process IDs and paths ssoxy matches the browser by |

Edge, Brave and Vivaldi share Chromium's accessibility code and are expected to work the same way,
but only Chrome and Chromium were run.

## How it is tested

The cases in `e2e/tests/screen.rs` run unchanged on Linux, in a desktop container per desktop
(`cargo xtask e2e-wayland <gnome|kde>`, `mise run e2e:wayland`), and on CI in the e2e-wayland
workflow on an Ubuntu runner. No VM or KVM is involved: a Wayland desktop runs fine in an ordinary
container.

- KDE uses linuxserver.io's webtop (`ubuntu-kde`), as the owner suggested. Its Wayland stack is a
  real Plasma 6.6 session, KWin nested in webtop's own compositor, with xdg-desktop-portal-kde, so it
  exercises the same portal and AT-SPI path a Plasma user gets. Two things differ from a desktop
  install, both on the browser's side: Google Chrome 158 aborts at start there (its Qt 6 shim fails
  to load Qt 6.10's Wayland plugin; a Google support thread shows the same abort on a user's
  Ubuntu), so the KDE cases drive the image's Chromium 156 (xtradeb's build); and nothing unlocks KDE's secret service in a
  container, which a real login does, so the browser is told to keep its cookie key in the profile
  (`--password-store=basic`), or its first page load waits forever.
- Webtop has no GNOME flavour, and its other Wayland flavours run labwc or Sway, which have no
  RemoteDesktop portal, so GNOME runs in an image of its own: Ubuntu 26.04's GNOME Shell, headless
  on a virtual monitor, with xdg-desktop-portal-gnome and Google Chrome. GNOME Shell wants logind;
  the container has none, so it removes the `/run/systemd/seats` directory the systemd package left
  behind, and GNOME Shell falls back to its built-in stand-in.
- `e2e/linux/user.py` stands in for the user at the desktop: on GNOME it leaves the Activities
  overview a new session starts in, and on both it answers the portal's dialog through the dialog's
  own accessibility tree. It logs each dialog it answers, which is how the e2e output shows the
  dialog appeared once per run.

Measured while building this, and handled:

- A fresh GNOME session starts in the Activities overview, whose search box has the keyboard. A
  Chrome launched then never became the active window, and before the active-window check existed,
  the typed URL went into the overview's search instead.
- In the first KDE container, before seccomp was relaxed for Chrome's sandbox, Chrome died at start
  and the typed URL landed in KRunner. The active-window check is what stops that now.
- Keys reach the browser after the portal call returns, so the address bar is read until it holds
  the whole URL (within two seconds) rather than once.
- GNOME drops the first key a new RemoteDesktop session sends right away: the first `a` of a
  session never reached the page, every later key did. Losing the Control of `Ctrl+L` would type a
  bare `l` into the page, so each session spends its first key on a Control tap as it starts,
  before any window is looked at. A lone Control types nothing and, unlike Shift, switches no input
  method (fcitx and IBus engines toggle on a lone Shift). Without it, 2 of 7 GNOME reads needed
  `Ctrl+L` twice. KDE does not drop the key; the tap costs nothing there.
- A navigation that commits just after `Ctrl+L` resets the address bar, which left attach mode's
  second read waiting for a selection that never came. `Ctrl+L` is pressed again every two seconds
  until the address bar takes it.

## Consequences

- `ssoxy-ui` and `ssoxy-capture` are packaged for Linux (x86_64 and aarch64). They link `ashpd`
  and `zbus` 6 behind `cfg(target_os = "linux")`; `zbus` 6 is also what the desktop notifications
  (ADR 0008) use, so there is one D-Bus stack. The AT-SPI proxies are written
  against `zbus` directly, because the `atspi` crate is on `zbus` 5 and would add a second D-Bus
  stack.
- `ashpd`'s `remote_desktop` feature does not build without its `screencast` feature, so both are
  enabled until [ashpd#514](https://github.com/bilelmoussaoui/ashpd/issues/514) is fixed (a TODO in
  `crates/ui/Cargo.toml` tracks it).
- The restore token lets a later run start keyboard control without asking. Each binary keeps its
  own, so `ssoxy-ui` and `ssoxy-capture` each ask once. It is stored for this user only;
  SECURITY.md covers it.

## Sources

- XDG Desktop Portal, RemoteDesktop (`NotifyKeyboardKeysym`, `persist_mode`, `restore_token`) and
  Clipboard (`RequestClipboard`, `SelectionRead`):
  <https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.RemoteDesktop.html>,
  <https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Clipboard.html>
- Persistent remote desktop sessions in the portal: <https://github.com/flatpak/xdg-desktop-portal/pull/1004>;
  in KDE's portal, fixed in Plasma 6.1.1 and 6.6.6: <https://bugs.kde.org/show_bug.cgi?id=480235>,
  <https://bugs.kde.org/show_bug.cgi?id=517454>
- Hyprland's portal has no RemoteDesktop interface yet:
  <https://github.com/hyprwm/xdg-desktop-portal-hyprland/issues/252> and the open
  <https://github.com/hyprwm/xdg-desktop-portal-hyprland/pull/402>
- AT-SPI interfaces: <https://gitlab.gnome.org/GNOME/at-spi2-core/-/tree/main/xml>
- Chromium, when it joins AT-SPI: `AtkUtilAuraLinux::ShouldEnableAccessibility` in
  <https://chromium.googlesource.com/chromium/src/+/main/ui/accessibility/platform/atk_util_auralinux.cc>;
  that a client's attribute query builds the tree (`AtkGetAttributes` in
  `ui/accessibility/platform/ax_platform_node_auralinux.cc`), as measured in
  <https://github.com/trycua/cua/issues/4768>
- Chromium runs natively on Wayland by default since 140: <https://github.com/chromium/chromium/commit/8f2c7d1c8585203b30d8f8c893f24a269a3f5417>
- Klipper keeps clipboard history: <https://docs.kde.org/stable_kf6/en/plasma-workspace/klipper/>
- GNOME's compositor offers no data-control protocol to clipboard tools:
  <https://github.com/YaLTeR/wl-clipboard-rs/issues/39>, <https://github.com/bitwarden/clients/issues/13431>
- linuxserver.io webtop runs Wayland by default, with KWin nested for KDE:
  <https://www.linuxserver.io/blog/webtop-4-1-x11-is-dead-and-what-is-selkies-anyway>,
  <https://docs.linuxserver.io/selkies/developer-guide/architecture/>
- GNOME Shell picks logind only when `/run/systemd/seats` exists: `haveSystemd()` in
  <https://gitlab.gnome.org/GNOME/gnome-shell/-/blob/main/js/misc/loginManager.js>
- Google Chrome aborting on a missing Qt Wayland plugin, on a user's Ubuntu:
  <https://support.google.com/chrome/thread/383552103>
