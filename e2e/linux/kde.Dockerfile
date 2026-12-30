# KDE Plasma 6 on Wayland (KWin, with KDE's desktop portal), from linuxserver.io's webtop, for the
# The capture method's Linux end-to-end tests. Its own entrypoint starts the desktop. See
# docs/e2e-tests.md. Pulled from Docker Hub, which doesn't rate-limit GitHub-hosted runners
# (https://docs.github.com/en/actions/how-tos/write-workflows/choose-where-workflows-run/run-jobs-in-a-container#defining-the-container-image):
# GHCR, and lscr.io, which redirects there through Scarf's gateway, answered CI's pulls with 429 Too
# Many Requests.
FROM docker.io/linuxserver/webtop:ubuntu-kde@sha256:96fda11d7527e086b09ae497ab5e4c7a952da4366d0735d5d15bf51c99aed1db
# The tests drive the image's own Chromium (xtradeb's build): Google Chrome 158 aborts at start on
# this Plasma, as its Qt 6 shim cannot load Qt 6.10's Wayland platform plugin.
# TODO: drive Google Chrome here too once its Qt 6 abort is fixed; the Chromium issue is not filed
# yet (it needs the user's account on the Chromium tracker).
ENV SSOXY_E2E_BROWSER=chromium
# Chromium keeps its cookie key in the desktop's secret service, which a real login unlocks
# (kwallet-pam). Nothing unlocks it here, and the first page load waits for it forever, so the
# browser keeps the key in its profile instead, through the package's own flags directory.
RUN echo 'export CHROMIUM_FLAGS="$CHROMIUM_FLAGS --password-store=basic"' > /etc/chromium.d/ssoxy-e2e
ENV SSOXY_E2E_USER=abc
# The image starts the session with its output thrown away (line 177 of
# https://github.com/linuxserver/docker-webtop/blob/43574d93a89bb4abca22798c3a3806b563245eb0/root/defaults/startwm_wayland.sh),
# so why xdg-desktop-portal refused a request is in no log. Keep it where the xtask collects it; the
# grep fails the build if a new image no longer has that line.
RUN grep -q '^dbus-run-session .* > /dev/null 2>&1$' /defaults/startwm_wayland.sh \
  && sed -i '/^dbus-run-session /s|> /dev/null 2>&1$|>> "$XDG_RUNTIME_DIR/session.log" 2>\&1|' /defaults/startwm_wayland.sh
# user.py answers the portal's dialog through its accessibility tree, and a Qt application joins the
# accessibility bus only while accessibility is on, or with this variable. Turning it on for the
# whole session would put every browser the tests start on the bus too, and hide what ssoxy itself
# must do to get there, so only KDE's portal gets it, from its D-Bus service file, at its first start.
# Never restart the portal once the desktop is up: the first request after a restart can reach the old
# process's bus name, or the new one before it knows KWin's screencast protocol, and both fail with
# "Portal request didn't succeed with no information". The grep fails the build if a new image starts
# the portal another way.
RUN f=/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.kde.service \
  && grep -q '^Exec=/' "$f" \
  && sed -i 's|^Exec=|Exec=/usr/bin/env QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 |' "$f"
COPY in-session.sh user.py /usr/local/bin/
