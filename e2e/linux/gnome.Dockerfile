# A headless GNOME Shell Wayland session with the desktop portal and Chrome, for the screen
# methods' Linux end-to-end tests. See docs/e2e-tests.md.
FROM ubuntu:26.04
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
       gnome-shell xdg-desktop-portal xdg-desktop-portal-gnome at-spi2-core dbus-daemon \
       ca-certificates curl fonts-dejavu-core python3-gi gir1.2-atspi-2.0 python3-dbus \
    && curl -fsSLo /tmp/chrome.deb https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends /tmp/chrome.deb \
    && rm -rf /tmp/chrome.deb /var/lib/apt/lists/*
RUN useradd --create-home --shell /bin/bash tester
COPY gnome-session.sh user.py /usr/local/bin/
ENTRYPOINT ["/usr/local/bin/gnome-session.sh"]
