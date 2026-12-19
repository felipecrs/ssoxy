#!/bin/sh
# Runs site/public/install.sh against stand-ins for curl, packslip and gh, to see that it stops
# where it must: a changed archive, a failed check, a signature for another release. Offline and
# installs only into a throwaway HOME (docs/adr/0088-install-channels.md). CI runs it on Linux and
# macOS: `sh packaging/test/install-sh.sh`.
set -eu
script=$(cd "$(dirname "$0")" && pwd)/../../site/public/install.sh
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
mkdir "$root/bin" "$root/web"

# One archive that every platform name serves, holding a program that says "fake".
printf '#!/bin/sh\necho fake\n' >"$root/ssoxy"
chmod 755 "$root/ssoxy"
tar -czf "$root/web/archive" -C "$root" ssoxy
if command -v sha256sum >/dev/null 2>&1; then
  FAKE_HASH=$(sha256sum "$root/web/archive" | awk '{ print $1 }')
else
  FAKE_HASH=$(shasum -a 256 "$root/web/archive" | awk '{ print $1 }')
fi
export FAKE_HASH FAKE_WEB="$root/web" FAKE_LOG="$root/log" SSOXY_NO_OPEN=1

cat >"$root/bin/curl" <<'STUB'
#!/bin/sh
out=; url=
while [ $# -gt 0 ]; do
  case $1 in -o) out=$2; shift ;; -w) shift ;; -*) ;; *) url=$1 ;; esac
  shift
done
case $url in
  */releases/latest) echo https://github.com/felipecrs/ssoxy/releases/tag/v1.2.3 ;;
  */SHA256SUMS)
    for t in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu x86_64-apple-darwin aarch64-apple-darwin; do
      echo "$FAKE_HASH  ssoxy-$t.tar.gz"
    done >"$out" ;;
  */packslip.sigstore.json) echo '{}' >"$out" ;;
  *.tar.gz) cp "$FAKE_WEB/archive" "$out"; [ -z "${FAKE_TAMPER:-}" ] || printf x >>"$out" ;;
  *) exit 22 ;;
esac
STUB

cat >"$root/bin/packslip" <<'STUB'
#!/bin/sh
case $1 in
  --version) [ "${FAKE_PACKSLIP:-ok}" != broken ] ;;
  verify)
    echo "$*" >"$FAKE_LOG"
    [ "${FAKE_PACKSLIP:-ok}" != fail ] || { echo "verification failed" >&2; exit 1; }
    echo "ok: github.com/felipecrs/ssoxy ${FAKE_SIGNED:-1.2.3} published now" ;;
esac
STUB

cat >"$root/bin/gh" <<'STUB'
#!/bin/sh
case "$1 $2" in
  "auth status") [ "${FAKE_GH:-signedin}" = signedin ] ;;
  "attestation verify")
    case " $* " in
      *" --help "*) [ -n "${FAKE_GH_OLD:-}" ] || echo "      --source-ref string"; exit 0 ;;
    esac
    echo "$*" >"$FAKE_LOG"
    [ "${FAKE_GH_VERIFY:-ok}" = ok ] ;;
esac
STUB
chmod 755 "$root/bin/curl" "$root/bin/packslip" "$root/bin/gh"

failed=0
# check <name> <exit code> <installed: yes|no> <what the output says> <what the tool was given, or "">
# [VAR=value ...]: one run of the script, with the stand-ins set by the variables.
check() {
  name=$1 want=$2 installed=$3 says=$4 given=$5
  shift 5
  home=$(mktemp -d "$root/home.XXXXXX")
  : >"$FAKE_LOG"
  code=0
  env "$@" HOME="$home" PATH="$root/bin:$PATH" sh "$script" >"$home/out" 2>&1 || code=$?
  if [ -x "$home/.local/bin/ssoxy" ]; then got=yes; else got=no; fi
  if [ "$code" = "$want" ] && [ "$got" = "$installed" ] && grep -q -- "$says" "$home/out" &&
    { [ -z "$given" ] || grep -q -- "$given" "$FAKE_LOG"; }; then
    echo "ok: $name"
  else
    echo "FAILED: $name (exit $code, installed $got)"
    sed 's/^/    /' "$home/out"
    failed=1
  fi
}

check "no verifier installs and says so" 0 yes "not checked: who built it" "" FAKE_PACKSLIP=broken FAKE_GH=signedout
check "a changed archive stops at the checksum" 1 no "the SHA-256 of" "" FAKE_PACKSLIP=broken FAKE_GH=signedout FAKE_TAMPER=1
check "packslip is pinned to this repository" 0 yes "checked: signed packslip" \
  "--pin ps1_5cehwyp2ie72heizvy5yvxdo2i"
check "a failed packslip check stops the install" 1 no "packslip could not verify" "" FAKE_PACKSLIP=fail
check "a signature for another release stops the install" 1 no "another release than v1.2.3" "" FAKE_SIGNED=1.2.2
check "gh checks the workflow and the tag" 0 yes "checked: build provenance" \
  "--signer-workflow felipecrs/ssoxy/.github/workflows/ci.yaml --source-ref refs/tags/v1.2.3" FAKE_PACKSLIP=broken
check "a failed gh check stops the install" 1 no "gh could not verify" "" FAKE_PACKSLIP=broken FAKE_GH_VERIFY=fail
check "a gh without --source-ref is not used" 0 yes "not checked: who built it" "" FAKE_PACKSLIP=broken FAKE_GH_OLD=1
check "a pinned version" 0 yes "ssoxy v1.2.4" "" SSOXY_VERSION=1.2.4 FAKE_PACKSLIP=broken FAKE_GH=signedout
check "an unsafe version stops before any download" 1 no "is not a release version" "" "SSOXY_VERSION=1.2;rm" FAKE_PACKSLIP=broken FAKE_GH=signedout

exit "$failed"
