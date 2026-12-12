# A headless GNOME Shell Wayland session with the desktop portal and Google Chrome, for the screen
# methods' Linux end-to-end tests. See docs/e2e-tests.md.
FROM docker.io/library/ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd
# Another Ubuntu mirror, when given. On GitHub's runners the default archive timed out from
# containers, so CI passes the Azure mirror the runner itself uses.
ARG UBUNTU_MIRROR
RUN if [ -n "$UBUNTU_MIRROR" ]; then \
      sed -Ei "s#http://(archive|security)\.ubuntu\.com/ubuntu/?#$UBUNTU_MIRROR#" /etc/apt/sources.list.d/ubuntu.sources; \
    fi \
    && apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
       gnome-shell xwayland xdg-desktop-portal xdg-desktop-portal-gnome at-spi2-core dbus-daemon \
       ca-certificates curl fonts-dejavu-core python3-gi gir1.2-atspi-2.0 python3-dbus \
    && curl -fsSLo /tmp/chrome.deb https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends /tmp/chrome.deb \
    && rm -rf /tmp/chrome.deb /var/lib/apt/lists/*
ENV SSOXY_E2E_USER=tester
RUN useradd --create-home --shell /bin/bash "$SSOXY_E2E_USER"
COPY gnome-session.sh in-session.sh user.py /usr/local/bin/
ENTRYPOINT ["/usr/local/bin/gnome-session.sh"]
