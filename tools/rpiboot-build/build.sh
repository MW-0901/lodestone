#!/bin/sh
# Builds Raspberry Pi's rpiboot, which makes a Luma's storage show up as a USB drive, into
# target/rpiboot/, for Linux and Windows. Lodestar comes with it. Needs podman, or CONTAINER_ENGINE=docker.
set -eu
engine=${CONTAINER_ENGINE:-podman}
here=$(cd "$(dirname "$0")" && pwd)
out=$(cd "$here/../.." && pwd)/target/rpiboot
mkdir -p "$out"
"$engine" build -q -t localhost/lodestone-rpiboot -f "$here/Containerfile" "$here" > /dev/null
"$engine" run --rm localhost/lodestone-rpiboot tar -C /out -c . | tar -x -C "$out"
echo "$out"
