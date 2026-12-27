#!/bin/sh
# Turns Raspberry Pi OS Lite into the image for a Luma. Runs in the container that build.sh starts:
# /work/image.img is the image, /lodestone the program, /src the repository.
set -eu
main() { # read whole before it starts, so that editing this file can't disturb it
image=/work/image.img
os=/mnt
part() { sfdisk -d "$image" | sed -n 's/.*start= *\([0-9]*\), size= *\([0-9]*\).*/\1 \2/p' | sed -n "$1p"; }

echo "Making room"
truncate -s +512M "$image"
echo ', +' | sfdisk -q --no-reread -N 2 "$image"
set -- $(part 2)
offset=$(($1 * 512))
dd if="$image" of=/work/root.ext4 bs=4M iflag=skip_bytes,count_bytes skip=$offset count=$(($2 * 512)) conv=sparse status=none
e2fsck -fp /work/root.ext4 > /dev/null || [ $? -eq 1 ]
resize2fs /work/root.ext4 > /dev/null 2>&1
fuse2fs -o fakeroot,allow_other /work/root.ext4 $os
mkdir /tmp/home
trap 'umount -l $os/proc $os/dev $os/etc/resolv.conf $os 2>/dev/null || true' EXIT

echo "Installing git"
mount -t proc proc $os/proc
mount --rbind /dev $os/dev
touch $os/etc/resolv.conf
mount --bind /etc/resolv.conf $os/etc/resolv.conf
# The manual pages' index takes longest and nobody needs it
echo 'man-db man-db/auto-update boolean false' | chroot $os debconf-set-selections
rm -f $os/var/lib/man-db/auto-update
# Nothing may start in here
printf '#!/bin/sh\nexit 101\n' > $os/usr/sbin/policy-rc.d
chmod +x $os/usr/sbin/policy-rc.d
in_os() { chroot $os /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C DEBIAN_FRONTEND=noninteractive "$@"; }
in_os apt-get update -qq
in_os apt-get install -y -qq --no-install-recommends git > /dev/null
in_os apt-get clean
rm -rf $os/var/lib/apt/lists/* $os/usr/sbin/policy-rc.d
umount $os/etc/resolv.conf

echo "Building the camera driver"
kernel=$(ls $os/usr/lib/modules | grep -- '-rpi-2712$')
cp -a $os/usr/src/linux-* /usr/src/
cp -a $os/usr/lib/linux-kbuild-* /usr/lib/
mkdir -p /tmp/driver
cp /src/driver/Makefile /src/driver/lodestone-ov9282.patch /tmp/driver/
make -s -C /tmp/driver KDIR="/usr/src/linux-headers-$kernel"
aarch64-linux-gnu-strip --strip-debug /tmp/driver/ov9282.ko
xz -f --check=crc32 /tmp/driver/ov9282.ko
# In the place of the usual one, so that the kernel loads it by itself, once
install -m 644 /tmp/driver/ov9282.ko.xz "$os/usr/lib/modules/$kernel/kernel/drivers/media/i2c/"
# Another kernel wouldn't have it
in_os apt-mark hold linux-image-rpi-2712 linux-image-rpi-v8 raspi-firmware > /dev/null

echo "Adding the user lodestone"
in_os groupmod -n lodestone pi
in_os usermod -l lodestone -d /home/lodestone -m -s /bin/bash pi
sed -i 's/^pi:/lodestone:/' $os/etc/subuid $os/etc/subgid
echo 'lodestone:lodestone' | in_os chpasswd
rm -f $os/etc/ssh/sshd_config.d/rename_user.conf
echo 'lodestone - rtprio 50' > $os/etc/security/limits.d/lodestone-rt.conf
echo lodestone > $os/etc/hostname
sed -i 's/raspberrypi/lodestone/' $os/etc/hosts

echo "Installing Lodestone"
install -d -o 1000 -g 1000 $os/home/lodestone/.lodestar
install -o 1000 -g 1000 -m 755 /lodestone $os/home/lodestone/.lodestar/lodestone
sha256sum /lodestone | cut -d' ' -f1 > $os/home/lodestone/.lodestar/package
chown 1000:1000 $os/home/lodestone/.lodestar/package
install -m 755 /src/tools/device-image/files/start-lodestone $os/usr/local/bin/
install -m 644 /src/tools/device-image/files/lodestone.service $os/etc/systemd/system/
install -m 755 /src/tools/device-image/files/usb-network $os/usr/local/bin/
install -m 644 /src/tools/device-image/files/usb-network.service $os/etc/systemd/system/
in_os systemctl enable -q lodestone.service ssh.service usb-network.service
# These ask for a user name, look for settings to apply, and update the bootloader
in_os systemctl disable -q userconfig.service
in_os systemctl mask -q rpi-eeprom-update.service 2> /dev/null
touch $os/etc/cloud/cloud-init.disabled

echo "Making the system read-only"
files=/src/tools/device-image/files
disk=$(sfdisk -d "$image" | sed -n 's/^label-id: 0x//p')
sed "s/DISK/$disk/" $files/fstab > $os/etc/fstab
install -m 755 $files/grow-home $files/ssh-keys $files/remember-time $os/usr/local/bin/
install -m 644 $files/grow-home.service $files/fill-home.service $files/ssh-keys.service $files/remember-time.service \
    $os/etc/systemd/system/
in_os systemctl enable -q grow-home.service fill-home.service ssh-keys.service remember-time.service
mkdir -p $os/etc/systemd/system/systemd-fsck@.service.d
printf '[Unit]\nAfter=grow-home.service\n' > $os/etc/systemd/system/systemd-fsck@.service.d/grow-home.conf
echo 'HostKey /run/ssh-keys/ssh_host_ed25519_key' > $os/etc/ssh/sshd_config.d/lodestone.conf
# Services make these if they aren't there
mkdir -p $os/var/lib/systemd/linger $os/var/lib/udisks2
ln -sf /etc/machine-id $os/var/lib/dbus/machine-id
ln -sf ../proc/self/mounts $os/etc/mtab
# NetworkManager writes the file in /run, and leaves the link alone
printf '[main]\nrc-manager=unmanaged\n' > $os/etc/NetworkManager/conf.d/lodestone.conf
ln -sf /run/NetworkManager/resolv.conf $os/etc/resolv.conf
# Empty: a new one every start, and no "first start", which would want to write
: > $os/etc/machine-id
# In memory only
mkdir -p $os/etc/rpi/swap.conf.d
printf '[Main]\nMechanism=zram\n' > $os/etc/rpi/swap.conf.d/lodestone.conf
# These are for a system that changes
in_os systemctl disable -q rpi-resize.service regenerate_ssh_host_keys.service sshswitch.service \
    console-setup.service keyboard-setup.service
in_os systemctl mask -q apt-daily.timer apt-daily-upgrade.timer dpkg-db-backup.timer \
    e2scrub_all.timer e2scrub_reap.service fstrim.timer logrotate.timer man-db.timer 2> /dev/null
# What's in /home goes on its own partition
cp -a $os/home/. /tmp/home/
rm -r $os/home/lodestone
install -d -m 700 /tmp/home/.system /tmp/home/.system/ssh
chmod 711 /tmp/home/.system

echo "Putting it back together"
umount $os/proc
umount -l $os/dev
umount $os
trap - EXIT
e2fsck -fy /work/root.ext4 > /work/e2fsck.log 2>&1 || [ $? -eq 1 ] || { cat /work/e2fsck.log; exit 1; }
dd if=/work/root.ext4 of="$image" bs=4M oflag=seek_bytes seek=$offset conv=notrunc status=none
rm /work/root.ext4
# Small: it grows on the first start
truncate -s +128M "$image"
echo "$(($1 + $2)), +, 83" | sfdisk -q --no-reread -a "$image"
set -- $(part 3)
truncate -s $(($2 * 512)) /work/home.ext4
mke2fs -q -t ext4 -b 4096 -J size=32 -L home -E lazy_itable_init=0 -d /tmp/home /work/home.ext4
dd if=/work/home.ext4 of="$image" bs=4M oflag=seek_bytes seek=$(($1 * 512)) conv=notrunc status=none
rm /work/home.ext4
set -- $(part 1)
boot="$image@@$(($1 * 512))"
export MTOOLS_SKIP_CHECK=1
mtype -i "$boot" ::config.txt | sed 's/^camera_auto_detect=1/# &/; s/^dtoverlay=dwc2,dr_mode=host/# &/' | cat - /src/tools/device-image/files/config.txt > /tmp/config.txt
mcopy -o -i "$boot" /tmp/config.txt ::config.txt
# "resize" would give the system the whole disk, and rewrite the boot files on the first start.
# After a crash of the kernel, it restarts in 5 seconds.
mtype -i "$boot" ::cmdline.txt | tr -d '\n' | sed 's/ resize\b//; s/$/ panic=5\n/' > /tmp/cmdline.txt
mcopy -o -i "$boot" /tmp/cmdline.txt ::cmdline.txt
echo "kernel $kernel"
}
main
