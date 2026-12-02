#!/bin/sh
# Trusts the lab CA the way a user's machine trusts a corporate CA, then runs lab.mjs as an ordinary
# user: ssoxy reads the OS store (/etc/ssl/certs), Chromium on Linux its user NSS database.
set -eu
root=/caddy/caddy/pki/authorities/local/root.crt
i=0
until [ -s "$root" ]; do
  i=$((i + 1))
  [ "$i" -le 60 ] || { echo "Caddy never wrote the lab CA to $root" >&2; exit 1; }
  sleep 1
done
install -m 644 "$root" /usr/local/share/ca-certificates/ssoxy-lab.crt
update-ca-certificates >/dev/null
exec runuser -u node -- sh -c '
  set -eu
  mkdir -p "$HOME/.pki/nssdb"
  certutil -d "sql:$HOME/.pki/nssdb" -N --empty-password
  certutil -d "sql:$HOME/.pki/nssdb" -A -t C,, -n ssoxy-lab -i /usr/local/share/ca-certificates/ssoxy-lab.crt
  exec node /lab/lab.mjs "$@"
' lab "$@"
