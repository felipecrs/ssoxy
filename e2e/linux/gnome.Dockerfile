# A headless GNOME Shell Wayland session with the desktop portal and Google Chrome, for the screen
# methods' Linux end-to-end tests. See docs/e2e-tests.md.
FROM docker.io/library/ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd
# Another Ubuntu mirror, when given. On GitHub's runners the default archive timed out from
# containers, so CI passes the Azure mirror the runner itself uses.
ARG UBUNTU_MIRROR
# A region's Azure mirror can trickle for as long as a job runs, and apt only gives up on a mirror
# that sends nothing. So the given mirror gets limits (normally the lists take 3 s and the packages
# 70 s at most), and past one apt takes both from the image's own archive.ubuntu.com instead.
# After a download that finished in time, no `apt-get update` may run before the install: this base
# image deletes the downloaded packages after each one (/etc/apt/apt.conf.d/docker-clean).
# TODO: remove the limits and the fallback once the Azure mirror no longer serves slow nodes
# (https://github.com/actions/runner-images/issues/14823).
RUN packages='gnome-shell xwayland xdg-desktop-portal xdg-desktop-portal-gnome at-spi2-core dbus-daemon \
              ca-certificates curl fonts-dejavu-core python3-gi gir1.2-atspi-2.0 python3-dbus' \
    && sources=/etc/apt/sources.list.d/ubuntu.sources \
    && if [ -z "$UBUNTU_MIRROR" ]; then apt-get update; else \
      sed -Ei "s#http://(archive|security)\.ubuntu\.com/ubuntu/?#$UBUNTU_MIRROR#" $sources || exit; \
      { timeout 30 apt-get update \
        && timeout 180 apt-get install -y --no-install-recommends --download-only $packages; } \
      || { sed -i "s#$UBUNTU_MIRROR#http://archive.ubuntu.com/ubuntu/#" $sources && apt-get update; }; \
    fi \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $packages \
    && curl -fsSLo /tmp/chrome.deb https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends /tmp/chrome.deb \
    && rm -rf /tmp/chrome.deb /var/lib/apt/lists/*
ENV SSOXY_E2E_USER=tester
RUN useradd --create-home --shell /bin/bash "$SSOXY_E2E_USER"
COPY gnome-session.sh in-session.sh user.py /usr/local/bin/
ENTRYPOINT ["/usr/local/bin/gnome-session.sh"]
