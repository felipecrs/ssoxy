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
  # Qt applications, such as KDE's portal dialog, join the accessibility bus only while it is on.
  busctl --user set-property org.a11y.Bus /org/a11y/bus org.a11y.Status IsEnabled b true
  python3 /usr/local/bin/user.py "$log" 2>>"$XDG_RUNTIME_DIR/user.err" &
fi
status=0
"$@" || status=$?
echo "--- what user.py did at the desktop (each dialog it answered)"
cat "$log" 2>/dev/null || true
exit "$status"
