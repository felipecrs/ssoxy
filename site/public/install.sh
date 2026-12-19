#!/bin/sh
# Installs ssoxy for the current user, on Linux and macOS, with no sudo:
#
#   curl -fsSL https://ssoxy.felipecrs.com/install.sh | sh
#
# It downloads one release archive from GitHub, checks it, and copies `ssoxy` into ~/.local/bin. It
# never runs the program it installs, edits a shell profile, or asks for more rights than yours.
#
# Environment:
#   SSOXY_VERSION      a release to install, such as 0.16.0 (default: the latest)
#   SSOXY_INSTALL_DIR  where to put `ssoxy` (default: ~/.local/bin)
#
# What it checks, and what each check proves, is in "Release integrity" of
# https://github.com/felipecrs/ssoxy/blob/master/SECURITY.md. This file is
# site/public/install.sh in that repository.

set -eu

repo=felipecrs/ssoxy
# The fingerprint of this repository's packslip signer (SECURITY.md, "Release integrity").
pin=ps1_5cehwyp2ie72heizvy5yvxdo2i
docs=https://ssoxy.felipecrs.com/getting-started/install/

say() { printf '%s\n' "$*"; }
fail() {
  printf 'install.sh: %s\n' "$*" >&2
  exit 1
}

# The whole script is one function that runs on the last line, so a download that stops halfway
# runs nothing.
main() {
  command -v curl >/dev/null 2>&1 || fail "curl is required"
  command -v tar >/dev/null 2>&1 || fail "tar is required"
  [ -n "${HOME:-}" ] || fail "HOME is not set"

  case "$(uname -s)" in
    Linux) os=unknown-linux-gnu ;;
    Darwin) os=apple-darwin ;;
    MINGW* | MSYS* | CYGWIN*) fail "this is Windows: run install.ps1 in PowerShell instead ($docs)" ;;
    *) fail "there is no ssoxy build for $(uname -s) ($docs)" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) fail "there is no ssoxy build for $(uname -m) ($docs)" ;;
  esac
  # A shell run under Rosetta says x86_64 on an Apple silicon Mac.
  if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
    arch=aarch64
  fi
  # The Linux builds link glibc 2.28 or later. An older glibc is not detected here: the program then
  # names the symbol it lacks.
  if [ "$os" = unknown-linux-gnu ] && command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; then
    fail "the Linux builds need glibc, and this system uses musl: build ssoxy from source instead ($docs)"
  fi
  target=$arch-$os
  archive=ssoxy-$target.tar.gz

  if [ -n "${SSOXY_VERSION:-}" ]; then
    tag=v${SSOXY_VERSION#v}
  else
    # /releases/latest redirects to /releases/tag/<tag>. Resolving it once keeps the archive and
    # the checksums of one release even if a new one lands in between.
    tag=$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/$repo/releases/latest") ||
      fail "could not find the latest release (is github.com reachable?)"
    tag=${tag##*/}
  fi
  case $tag in
    v[0-9]*) ;;
    *) fail "'$tag' is not a release version" ;;
  esac
  case $tag in
    *[!0-9A-Za-z.+-]*) fail "'$tag' is not a release version" ;;
  esac
  url=https://github.com/$repo/releases/download/$tag

  dir=${SSOXY_INSTALL_DIR:-$HOME/.local/bin}
  tmp=$(mktemp -d) || fail "could not make a temporary folder"
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM

  say "ssoxy $tag, $target"
  curl -fsSL --retry 2 -o "$tmp/$archive" "$url/$archive" ||
    fail "could not download $url/$archive (no such release or build?)"
  curl -fsSL --retry 2 -o "$tmp/SHA256SUMS" "$url/SHA256SUMS" ||
    fail "could not download $url/SHA256SUMS"

  # A checksum fetched from the same place only catches a damaged or truncated download.
  expected=$(awk -v name="$archive" '$2 == name { print $1 }' "$tmp/SHA256SUMS")
  case $expected in
    '' | *[!0-9a-f]*) fail "SHA256SUMS has no digest for $archive" ;;
  esac
  if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$tmp/$archive" | awk '{ print $1 }')
  elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 "$tmp/$archive" | awk '{ print $1 }')
  else
    fail "sha256sum or shasum is required to check the download"
  fi
  [ "$actual" = "$expected" ] || fail "the SHA-256 of $archive is $actual, not the $expected the release lists. Nothing was installed."
  say "checked: SHA-256 matches the release's SHA256SUMS"

  # Who built it, and that the signature is for this release and not an older signed one. A failure
  # stops the install; a missing or broken tool (a mise shim with no version set) only says so.
  if command -v packslip >/dev/null 2>&1 && packslip --version >/dev/null 2>&1 </dev/null; then
    curl -fsSL --retry 2 -o "$tmp/packslip.sigstore.json" "$url/packslip.sigstore.json" ||
      fail "could not download $url/packslip.sigstore.json"
    if ! packslip verify "$tmp/packslip.sigstore.json" --pin "$pin" --artifact "$tmp/$archive" >"$tmp/verify.out" 2>&1 </dev/null; then
      cat "$tmp/verify.out" >&2
      fail "packslip could not verify $archive. Nothing was installed. The plain commands at $docs skip this check."
    fi
    grep -q "^ok: github.com/$repo ${tag#v} " "$tmp/verify.out" ||
      fail "the signature is for another release than $tag. Nothing was installed."
    say "checked: signed packslip, pinned to this repository and to $tag (packslip verify)"
  elif command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1 </dev/null && gh attestation verify --help 2>&1 | grep -q -- --source-ref; then
    if ! gh attestation verify "$tmp/$archive" -R "$repo" --signer-workflow "$repo/.github/workflows/ci.yaml" --source-ref "refs/tags/$tag" >"$tmp/verify.out" 2>&1 </dev/null; then
      cat "$tmp/verify.out" >&2
      fail "gh could not verify the build provenance of $archive. Nothing was installed. The plain commands at $docs skip this check."
    fi
    say "checked: build provenance from this repository's release workflow and $tag (gh attestation verify)"
  else
    say "not checked: who built it. Install packslip, or sign in to a recent gh, to check that too."
  fi

  mkdir -p "$dir" || fail "could not create $dir"
  tar -xzf "$tmp/$archive" -C "$tmp" ssoxy || fail "could not unpack $archive"
  # Copy beside the program and rename over it: a running ssoxy keeps working, and macOS does not
  # kill a binary that was overwritten in place.
  cp "$tmp/ssoxy" "$dir/.ssoxy.$$" || fail "could not write to $dir"
  chmod 755 "$dir/.ssoxy.$$"
  mv -f "$dir/.ssoxy.$$" "$dir/ssoxy" || {
    rm -f "$dir/.ssoxy.$$"
    fail "could not replace $dir/ssoxy"
  }
  say "installed: $dir/ssoxy"

  case ":$PATH:" in
    *":$dir:"*)
      first=$(command -v ssoxy || true)
      if [ -n "$first" ] && [ "$first" != "$dir/ssoxy" ]; then
        say "note: $first comes first on your PATH, so a new terminal runs that one."
      fi
      ;;
    *)
      say ""
      say "$dir is not on your PATH. Add it, then open a new terminal:"
      case "${SHELL:-}" in
        */fish) say "  fish_add_path $dir" ;;
        */zsh) say "  echo 'export PATH=\"$dir:\$PATH\"' >> ~/.zshrc" ;;
        *) say "  echo 'export PATH=\"$dir:\$PATH\"' >> ~/.bashrc" ;;
      esac
      ;;
  esac
  say ""
  say "Next, register the extension's host with your browser (chrome, edge, brave, brave-origin or chromium):"
  say "  ssoxy setup --browser chrome"
  say "then add the extension: https://ssoxy.felipecrs.com/getting-started/extension/"
}

main
