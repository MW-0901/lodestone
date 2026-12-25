#!/bin/sh
# Builds Lodestone for the Raspberry Pi in a container, which sees the repo read-only.
# Usage: tools/device-build/build.sh [cargo build arguments]    (default: --release -p lodestone)
# LODESTONE_DEVICE_TARGET: cargo's target folder, default target/device. Don't share it with builds
# outside the container: their build scripts may not run in it.
# CONTAINER_ENGINE: default podman
set -eu

engine=${CONTAINER_ENGINE:-podman}
image=localhost/lodestone-device-build
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
out=${LODESTONE_DEVICE_TARGET:-$repo/target/device}
[ $# -gt 0 ] || set -- --release -p lodestone

"$repo/crates/napa/fetch-napa.sh" >&2
"$repo/crates/nt/fetch-ntcore.sh" arm64 >&2
mkdir -p "$out"
out=$(cd "$out" && pwd)
# Quick when nothing changed. No build context: the Containerfile copies nothing.
"$engine" build -q -t "$image" - <"$here/Containerfile" >&2
# label=disable: SELinux would otherwise block the mounts, or relabel the repo.
"$engine" run --rm --security-opt label=disable \
    -v "$repo:/src:ro" -v "$out:/target" -v lodestone-cargo-registry:/usr/local/cargo/registry \
    "$image" cargo build --locked "$@"
echo "built in $out/aarch64-unknown-linux-gnu" >&2
