#!/bin/sh
# Downloads the pinned NAPA source archive for build.rs and checks its SHA-256.
set -eu

version=0.5.1
sha256=9cd6bcf817a3e97ac423222e0a48617242c2b401dd3df58207181dfef89354c5
url=https://files.pythonhosted.org/packages/0d/47/65ad460295fd32d8e16db4d3ad33f343c0f1c774ea97d5dcaf106ba56e6b/napa_vision-$version.tar.gz

dir=$(cd "$(dirname "$0")" && pwd)/vendor
out=$dir/napa_vision-$version.tar.gz
mkdir -p "$dir"
if [ -f "$out" ] && echo "$sha256  $out" | sha256sum -c - >/dev/null 2>&1; then
    echo "already have $out"
    exit 0
fi
tmp=$(mktemp "$dir/download.XXXXXX")
trap 'rm -f "$tmp"' EXIT
curl -fsSL --retry 5 --proto '=https' -o "$tmp" "$url"
echo "$sha256  $tmp" | sha256sum -c - >/dev/null || { echo "SHA-256 mismatch: $url" >&2; exit 1; }
mv "$tmp" "$out"
echo "saved $out"
