#!/usr/bin/env bash
# Point the manifests in winget/ at a release: refresh-winget.sh 0.11.1
# Needs gh, sha256sum, sed. The hashes are those of the release's own assets, downloaded into a fresh
# temporary folder and never run.
set -euo pipefail
version="${1:?usage: refresh-winget.sh X.Y.Z}"
dir="$(cd "$(dirname "$0")/winget" && pwd)"
old="$(sed -n 's/^PackageVersion: //p' "$dir/FelipeSantos.Ssoxy.yaml")"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
gh release download "v$version" -R felipecrs/ssoxy --pattern '*windows*' -D "$tmp"
date="$(gh release view "v$version" -R felipecrs/ssoxy --json publishedAt -q '.publishedAt[:10]')"
x64="$(sha256sum "$tmp/ssoxy-x86_64-pc-windows-msvc.zip" | cut -d' ' -f1 | tr a-f A-F)"
arm="$(sha256sum "$tmp/ssoxy-aarch64-pc-windows-msvc.zip" | cut -d' ' -f1 | tr a-f A-F)"
sed -i \
  -e "s/^PackageVersion: .*/PackageVersion: $version/" \
  -e "s/^ReleaseDate: .*/ReleaseDate: $date/" \
  -e "s#/releases/download/v[^/]*/#/releases/download/v$version/#" \
  -e "s#/releases/tag/v[^/]*\$#/releases/tag/v$version#" \
  -e "/Architecture: x64/,/InstallerSha256/ s/InstallerSha256: .*/InstallerSha256: $x64/" \
  -e "/Architecture: arm64/,/InstallerSha256/ s/InstallerSha256: .*/InstallerSha256: $arm/" \
  "$dir"/FelipeSantos.Ssoxy*.yaml
if [ "$old" != "$version" ] && grep -nF "$old" "$dir"/FelipeSantos.Ssoxy*.yaml; then
  echo "refresh-winget.sh: $old is still in the manifests" >&2
  exit 1
fi
echo "winget manifests now at $version ($date): x64 $x64, arm64 $arm"
