#!/bin/sh
# Run a command inside the container's desktop session, as its user: `docker exec <container>
# in-session.sh <command>`. Waits for the desktop to be up, starts user.py (the stand-in for the
# user, see there) once, and prints what user.py did.
set -eu
if [ "$(id -u)" = 0 ]; then
  # Wait for the desktop before taking on its user: webtop's init still adjusts that account while
  # the container starts, and a process started earlier may not match the session's credentials.
  for _ in $(seq 600); do
    if [ -s /tmp/session.env ] || pgrep -x plasmashell >/dev/null; then break; fi
    sleep 0.2
  done
  exec runuser -u "$SSOXY_E2E_USER" -- "$0" "$@"
fi
# GNOME (gnome-session.sh) writes the session's environment; webtop's Plasma does not, so it is
# read off plasmashell.
for _ in $(seq 600); do
  if [ -s /tmp/session.env ]; then break; fi
  # Its environment is unreadable for a moment while it starts, so this is retried too.
  if pid=$(pgrep -n -u "$(id -u)" -x plasmashell) \
    && tr '\0' '\n' < "/proc/$pid/environ" 2>/dev/null \
      | grep -E '^(DBUS_SESSION_BUS_ADDRESS|WAYLAND_DISPLAY|XDG_[A-Z_]+)=' > /tmp/session.env.part; then
    mv /tmp/session.env.part /tmp/session.env
    break
  fi
  sleep 0.2
done
[ -s /tmp/session.env ] || { echo "in-session: the desktop did not start" >&2; exit 1; }
set -a
. /tmp/session.env
set +a
cd "$HOME"
log="$XDG_RUNTIME_DIR/user.log"
if ! pgrep -u "$(id -u)" -f /usr/local/bin/user.py >/dev/null; then
  # webtop's Plasma needs its desktop portals started again. KWin runs nested in another compositor
  # and starts them before webtop's startwm_wayland.sh tells D-Bus about KWin's own display, so they
  # sit on the outer one, which offers no remote desktop. And user.py answers the portal's dialog
  # through its accessibility tree, which a Qt application joins only while accessibility is on, or
  # with the variable below. Turning it on for the whole session would put every browser the tests
  # start on the bus, and hide what ssoxy itself must do to get there.
  # A test that asks too early fails with "Portal request didn't succeed with no information".
  # TODO: drop the wait once xdg-desktop-portal-kde waits for the compositor. Once webtop tells D-Bus
  # the display before KWin starts anything, the restart is only for the variable, which could then go
  # in the portal's D-Bus service file. Neither is reported yet (the user has to file them, at
  # bugs.kde.org and linuxserver/docker-webtop).
  if [ "$XDG_CURRENT_DESKTOP" = KDE ]; then
    dbus-update-activation-environment QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1
    # The frontend too, which could still hold the old KDE portal's bus name. By path: pgrep -x
    # compares only the first 15 characters of a process name.
    portals='libexec/xdg-desktop-portal(-kde)?( |$)'
    pkill -u "$(id -u)" -f "$portals" || true
    # pkill does not wait.
    for _ in $(seq 100); do
      pgrep -u "$(id -u)" -f "$portals" >/dev/null || break
      sleep 0.05
    done
    # A new KDE portal refuses a session until it has heard of KWin's screencast protocol, which it
    # asks for without waiting (initWayland in xdg-desktop-portal-kde 6.6.7). Ask until it allows
    # one; this also starts it. A refused session keeps its path, so each try takes a new one.
    try=0
    until gdbus call --session --timeout 1 --dest org.freedesktop.impl.portal.desktop.kde \
      --object-path /org/freedesktop/portal/desktop \
      --method org.freedesktop.impl.portal.RemoteDesktop.CreateSession \
      "objectpath '/ssoxy/request$try'" "objectpath '/ssoxy/session$try'" "''" '@a{sv} {}' \
      | grep -q '^(uint32 0,'; do
      try=$((try + 1))
      if [ "$try" = 100 ]; then
        echo "in-session: KDE's portal never allowed a remote desktop session" >&2
        # The log's reader runs through this script too: print it here, or it is lost.
        cat "$XDG_RUNTIME_DIR/session.log" >&2 || true
        exit 1
      fi
      sleep 0.1
    done
    [ "$try" = 0 ] || echo "in-session: KDE's portal allowed a remote desktop session after $try refusals"
  fi
  python3 /usr/local/bin/user.py "$log" 2>>"$XDG_RUNTIME_DIR/user.err" &
fi
status=0
"$@" || status=$?
echo "--- what user.py did at the desktop (each dialog it answered)"
cat "$log" 2>/dev/null || true
exit "$status"
