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
  # user.py answers the portal's dialog through its accessibility tree. A Qt application, such as
  # KDE's portal, joins the accessibility bus only while accessibility is on, or with this variable.
  # Turning accessibility on for the whole session would also put every browser the tests start on
  # the bus, and hide what ssoxy itself must do to get there, so only the KDE portal gets it: it
  # already runs, so it is stopped here, and D-Bus starts it again with the variable when the first
  # portal request comes.
  # By path: pgrep -x compares only the first 15 characters of a process name.
  portal=libexec/xdg-desktop-portal-kde
  if pgrep -u "$(id -u)" -f "$portal" >/dev/null; then
    dbus-update-activation-environment QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1
    pkill -u "$(id -u)" -f "$portal"
    # pkill does not wait. A request that comes while the old portal is still on the bus goes to it,
    # and the test that runs first fails with "Portal request didn't succeed with no information".
    for _ in $(seq 100); do
      pgrep -u "$(id -u)" -f "$portal" >/dev/null || break
      sleep 0.05
    done
  fi
  python3 /usr/local/bin/user.py "$log" 2>>"$XDG_RUNTIME_DIR/user.err" &
fi
status=0
"$@" || status=$?
echo "--- what user.py did at the desktop (each dialog it answered)"
cat "$log" 2>/dev/null || true
exit "$status"
