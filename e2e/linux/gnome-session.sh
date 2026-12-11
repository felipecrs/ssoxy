#!/bin/sh
# The GNOME image's entrypoint: start a headless GNOME Shell on a virtual monitor as the test user
# and keep it running. in-session.sh runs commands inside it. GNOME Shell needs a system bus too (it
# asks it for the login manager), so the container starts one first, as root.
set -eu
mkdir -p /run/dbus
dbus-daemon --system --fork
# No logind runs here, and GNOME Shell asks it for the session only when this directory exists
# (`haveSystemd()` in js/misc/loginManager.js); the systemd package's install left it behind.
rm -rf /run/systemd/seats
# GNOME Shell starts XWayland on the first X client (the overlay window, tests/screen/overlay.rs), as
# on a real session; DISPLAY is not exported, so the browsers still use Wayland. (No apostrophes in
# the quoted script below.)
exec runuser -u "$SSOXY_E2E_USER" -- sh -c '
  export XDG_RUNTIME_DIR="/tmp/runtime-$(id -u)" XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME
  mkdir -p -m 0700 "$XDG_RUNTIME_DIR"
  # The session bus logs every service it starts; keep that out of the container log.
  exec dbus-run-session -- sh -c "
    gnome-shell --wayland --headless --virtual-monitor 1280x800 >\"\$XDG_RUNTIME_DIR/shell.log\" 2>&1 &
    until [ -S \"\$XDG_RUNTIME_DIR/wayland-0\" ]; do sleep 0.1; done
    export WAYLAND_DISPLAY=wayland-0
    env | grep -E \"^(DBUS_SESSION_BUS_ADDRESS|WAYLAND_DISPLAY|XDG_[A-Z_]+)=\" > /tmp/session.env.part
    mv /tmp/session.env.part /tmp/session.env
    wait" 2>>"$XDG_RUNTIME_DIR/session.log"'
