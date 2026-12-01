# KDE Plasma 6 on Wayland (KWin, with KDE's desktop portal), from linuxserver.io's webtop, for the
# screen methods' Linux end-to-end tests. Its own entrypoint starts the desktop. See
# docs/e2e-tests.md.
FROM lscr.io/linuxserver/webtop:ubuntu-kde@sha256:85f86b0848860a7807c419ca893dd977d930601c9d9a29a46f5b10653fe7825c
# The image ships Debian's Chromium, which the tests drive here: Google Chrome 158 aborts at start
# on this Plasma, as its Qt 6 shim cannot load Qt 6.10's Wayland platform plugin.
# Chromium keeps its cookie key in the desktop's secret service, which a real login unlocks
# (kwallet-pam). Nothing unlocks it here, and the first page load waits for it forever, so the
# browser keeps the key in its profile instead, through Debian's own flags directory.
RUN echo 'export CHROMIUM_FLAGS="$CHROMIUM_FLAGS --password-store=basic"' > /etc/chromium.d/ssoxy-e2e
ENV SSOXY_E2E_USER=abc
COPY in-session.sh user.py /usr/local/bin/
ENV SSOXY_E2E_BROWSER=chromium
