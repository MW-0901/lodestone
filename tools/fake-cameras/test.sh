#!/bin/sh
# Tests config sync from Lodestar against three pretend cameras in containers. Needs podman.
# With --keep, they stay: SSH on ports 2201-2203 as cam with target/fake-cameras/key, and their
# pages on 5801-5803.
set -e
cd "$(dirname "$0")/../.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
work=target/fake-cameras
mkdir -p "$work"
[ -e "$work/key" ] || ssh-keygen -q -t ed25519 -N '' -C fake-cameras -f "$work/key"
cargo build -q -p lodestone
podman build -q -t localhost/lodestone-fake-camera tools/fake-cameras > /dev/null
i=1
for camera in "front 16 0" "back 16 180" "side 64 90"; do
    set -- "$1" $camera
    podman run -d --replace --name "lodestone-fake-$i" --security-opt label=disable \
        -p "127.0.0.1:220$i:22" -p "127.0.0.1:580$i:5800" -e NAME="$2" -e GAIN="$3" -e YAW="$4" \
        -v "$(realpath "$CARGO_TARGET_DIR/debug/lodestone"):/lodestone:ro" \
        -v "$(realpath "$work/key.pub"):/key.pub:ro" localhost/lodestone-fake-camera > /dev/null
    i=$((i + 1))
done
[ "$1" = --keep ] || trap 'podman rm -f -t 0 lodestone-fake-1 lodestone-fake-2 lodestone-fake-3 > /dev/null' EXIT
sleep 2
LODESTAR_TEST_CAMERAS=127.0.0.1:2201,127.0.0.1:2202,127.0.0.1:2203 LODESTAR_TEST_USER=cam \
    LODESTAR_TEST_KEY="$(realpath "$work/key")" \
    cargo test -q -p lodestar-core --test config -- --ignored --nocapture
