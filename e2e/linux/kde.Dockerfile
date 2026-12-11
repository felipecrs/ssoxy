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
COPY in-session.sh user.py /usr/local/bin/
