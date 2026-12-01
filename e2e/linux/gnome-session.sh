#!/bin/sh
# Start a headless GNOME Shell on a virtual monitor, then run the command in that session as the
# test user. GNOME Shell needs a system bus too (it asks it for the login manager), so the
# container starts one first, as root.
set -eu
mkdir -p /run/dbus
dbus-daemon --system --fork
# No logind runs here, and GNOME Shell asks it for the session only when this directory exists
# (`haveSystemd()` in js/misc/loginManager.js); the systemd package's install left it behind.
rm -rf /run/systemd/seats
exec runuser -u tester -- sh -c '
  export XDG_RUNTIME_DIR="/tmp/runtime-$(id -u)" XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME
  mkdir -p -m 0700 "$XDG_RUNTIME_DIR"
  # The session bus logs every service it starts; keep that in a file and the command on stderr.
  exec 3>&2
  exec dbus-run-session -- sh -c "
    gnome-shell --wayland --headless --no-x11 --virtual-monitor 1280x800 >\"\$XDG_RUNTIME_DIR/shell.log\" 2>&1 &
    for _ in \$(seq 100); do [ -S \"\$XDG_RUNTIME_DIR/wayland-0\" ] && break; sleep 0.1; done
    export WAYLAND_DISPLAY=wayland-0
    # The user at this desktop: leaves the overview, answers the portal dialog (see user.py).
    python3 /usr/local/bin/user.py \"\$XDG_RUNTIME_DIR/user.log\" &
    \"\$@\" 2>&3 && exit
    code=\$?
    echo \"--- what user.py did at the desktop\"; cat \"\$XDG_RUNTIME_DIR/user.log\"
    exit \$code" sh "$@" 2>>"$XDG_RUNTIME_DIR/session.log"' sh "$@"
