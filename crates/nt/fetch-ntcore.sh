#!/bin/sh
# Downloads the pinned WPILib static libraries for build.rs and checks their SHA-256.
# Usage: fetch-ntcore.sh [x86-64] [arm64] [windows] [macos]    (default: the first two, for Linux)
set -eu

version=2026.2.2
repo=https://frcmaven.wpi.edu/artifactory/release/edu/wpi/first

here=$(cd "$(dirname "$0")" && pwd)
dir=$here/vendor
mkdir -p "$dir"
tmp=
trap '[ -z "$tmp" ] || rm -f "$tmp"' EXIT
[ $# -gt 0 ] || set -- x86-64 arm64
for arch in "$@"; do
    case $arch in windows) name=windowsx86-64 ;; macos) name=osxuniversal ;; *) name=linux$arch ;; esac
    for lib in ntcore wpinet wpiutil; do
        file=$lib-cpp-$version-${name}static.zip
        sha256=$(awk -v f="$file" '$2 == f { print $1 }' "$here/archives.sha256")
        [ -n "$sha256" ] || { echo "no pinned archive $file (x86-64, arm64, windows or macos?)" >&2; exit 1; }
        out=$dir/$file
        if [ -f "$out" ] && echo "$sha256  $out" | sha256sum -c - >/dev/null 2>&1; then
            echo "already have $out"
            continue
        fi
        url=$repo/$lib/$lib-cpp/$version/$file
        tmp=$(mktemp "$dir/download.XXXXXX")
        curl -fsSL --retry 5 --proto '=https' -o "$tmp" "$url"
        echo "$sha256  $tmp" | sha256sum -c - >/dev/null || { echo "SHA-256 mismatch: $url" >&2; exit 1; }
        mv "$tmp" "$out"
        tmp=
        echo "saved $out"
    done
done
