#!/bin/sh
# Prepares the test computer, in the container that run.sh starts: /work is target/image, with
# the finished image in it, and /src the repository.
set -eu
image=/work/lodestone.img
out=/work/test
linux=6.18.65
boot="$image@@$((16384 * 512))"
export MTOOLS_SKIP_CHECK=1
rm -rf $out
mkdir -p $out/startup

echo "Taking the kernel and the startup files from the image"
mcopy -i "$boot" ::kernel_2712.img ::initramfs_2712 ::cmdline.txt $out/
gzip -dc $out/kernel_2712.img > $out/kernel

echo "Building the drivers for the test"
root=$(sfdisk -d $image | sed -n 's/.*img2 *: *start= *\([0-9]*\).*/\1/p')
disk="$image?offset=$((root * 512))"
kernel=$(debugfs -R 'ls -p /usr/lib/modules' "$disk" 2>/dev/null | cut -d/ -f6 | grep -- '-rpi-2712$')
case $kernel in $linux+*) ;; *) echo "test/build.sh is for Linux $linux, but the image has $kernel" >&2; exit 1 ;; esac
for name in "headers-$kernel" "headers-$linux+rpt-common-rpi"; do
    debugfs -R "rdump /usr/src/linux-$name /usr/src" "$disk" 2>/dev/null
done
debugfs -R "rdump /usr/lib/linux-kbuild-$linux+rpt /usr/lib" "$disk" 2>/dev/null
cp -r /src/tools/device-image/test/camera /src/tools/device-image/test/virtio /src/tools/device-image/test/usb /tmp/
source=https://raw.githubusercontent.com/gregkh/linux/v$linux/drivers
for f in virtio/virtio virtio/virtio_anchor virtio/virtio_ring virtio/virtio_mmio block/virtio_blk net/virtio_net; do
    [ -e /work/download/$linux-${f##*/}.c ] || curl -fsSL --retry 5 -o /work/download/$linux-${f##*/}.c $source/$f.c
    cp /work/download/$linux-${f##*/}.c /tmp/virtio/${f##*/}.c
done
[ -e /work/download/$linux-dummy_hcd.c ] ||
    curl -fsSL --retry 5 -o /work/download/$linux-dummy_hcd.c $source/usb/gadget/udc/dummy_hcd.c
cp /work/download/$linux-dummy_hcd.c /tmp/usb/dummy_hcd.c
for d in camera virtio usb; do
    make -s -j4 -C /usr/src/linux-headers-$kernel M=/tmp/$d modules
done
cp -r /src/tools/device-image/test/startup $out/
cp /tmp/camera/*.ko /tmp/virtio/*.ko /tmp/usb/*.ko $out/startup/qemu/
gzip -1c /work/views > $out/startup/qemu/views.gz
(cd $out/startup && find . | cpio -o -H newc --quiet) > $out/extra.cpio
# The kernel only finds a second archive at a multiple of 4 bytes
truncate -s %512 $out/initramfs_2712
cat $out/initramfs_2712 $out/extra.cpio > $out/startup.img

echo "Making the device tree"
dtc -q -I dtb -O dts $out/../computer.dtb > /tmp/computer.dts
cat /src/tools/device-image/test/computer.dts >> /tmp/computer.dts
dtc -q -I dts -O dtb -o $out/computer.dtb /tmp/computer.dts
