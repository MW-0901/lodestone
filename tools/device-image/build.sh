#!/bin/sh
# Makes the image to flash onto a Luma: Raspberry Pi OS Lite, Lodestone and its camera driver.
# Needs podman, and qemu-user-static to run ARM programs. Doesn't need root.
# Usage: tools/device-image/build.sh [PROGRAM]    (default: what tools/device-build/build.sh made)
# The image is target/image/lodestone.img. test/run.sh starts it in QEMU.
set -eu

release=2026-12-24
sha256=32c714792587ada27dc9fb56fce9fe6f5232705d2321635ee6866078427e8e34
name=$release-raspios-trixie-arm64-lite.img.xz
url=https://downloads.raspberrypi.com/raspios_lite_arm64/images/raspios_lite_arm64-$release/$name

engine=${CONTAINER_ENGINE:-podman}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
work=$repo/target/image
program=$(realpath "${1:-$repo/target/device/aarch64-unknown-linux-gnu/release/lodestone}")

mkdir -p "$work/download"
cd "$work"
if ! echo "$sha256  download/$name" | sha256sum -c --quiet 2> /dev/null; then
    curl -fL --retry 5 -o "download/$name" "$url"
    echo "$sha256  download/$name" | sha256sum -c --quiet
fi
rm -f image.img
xz -dcT0 "download/$name" > image.img
"$engine" build -q -t localhost/lodestone-device-image - < "$here/Containerfile" > /dev/null
"$engine" run --rm --security-opt label=disable --device /dev/fuse --cap-add SYS_ADMIN \
    -v "$repo:/src:ro" -v "$work:/work" -v "$program:/lodestone:ro" \
    localhost/lodestone-device-image sh ${LODESTONE_TRACE:+-x} /src/tools/device-image/customize.sh
mv image.img lodestone.img
echo "$work/lodestone.img"
