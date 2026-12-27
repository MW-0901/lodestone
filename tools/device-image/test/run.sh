#!/bin/sh
# Starts the image from ../build.sh in QEMU, with a pretend camera that sees a moving tag.
# The kernel, the system and the camera driver are the image's own, on a generic ARM computer: QEMU
# has no Raspberry Pi 5. The image isn't changed. Needs podman, qemu-system-aarch64
# and qemu-img.
#
# The camera's page is on http://127.0.0.1:5800 and SSH on port 2222: user lodestone, password
# lodestone. SSH_PORT and PAGE_PORT change the ports. Everything it prints goes to
# target/image/test/console.log. Ctrl+C stops it.
set -eu
engine=${CONTAINER_ENGINE:-podman}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../.." && pwd)
work=$repo/target/image
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repo/target}"

cd "$repo"
cargo run -q -p lodestone-napa --example draw_tag > "$work/views"
qemu-system-aarch64 -M "virt,gic-version=3,dumpdtb=$work/computer.dtb" -cpu cortex-a76 -smp 4 -m 2G -nic none
"$engine" run --rm --security-opt label=disable -v "$repo:/src:ro" -v "$work:/work" \
    localhost/lodestone-device-image sh /src/tools/device-image/test/build.sh
cd "$work/test"
# The kernel's own options from the image, but talking to QEMU's serial port
options="$(tr -d '\n' < cmdline.txt | sed 's/console=[^ ]* *//g') console=ttyAMA0"
# Changes go to a second file. The disk is bigger than the image, as on a real camera: with little
# space left, Lodestone deletes old recordings.
qemu-img create -q -f qcow2 -b ../lodestone.img -F raw disk.qcow2 8G
exec qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a76 -smp 4 -m 2G -accel tcg,thread=multi \
    -display none -serial file:console.log -no-reboot \
    -dtb computer.dtb -kernel kernel -initrd startup.img -append "$options" \
    -drive file=disk.qcow2,format=qcow2,if=none,id=disk \
    -device virtio-blk-device,drive=disk \
    -netdev user,id=net,hostfwd=tcp:127.0.0.1:${SSH_PORT:-2222}-:22,hostfwd=tcp:127.0.0.1:${PAGE_PORT:-5800}-:5800 \
    -device virtio-net-device,netdev=net
