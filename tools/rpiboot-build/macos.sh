#!/bin/sh
# Builds rpiboot on a Mac, into target/rpiboot/, from the same sources as build.sh. It needs
# nothing but Apple's command line tools.
set -eu
cd "$(dirname "$0")/../.."
pinned() { sed -n "s/^ARG $1=//p" tools/rpiboot-build/Containerfile; }
libusb=$(pinned LIBUSB)
out=$PWD/target/rpiboot
work=$PWD/target/rpiboot-build
[ ! -e "$work" ] || rm -rf "$work"
mkdir -p "$work/libusb" "$work/bin" "$out/storage"
cd "$work"

curl -fsSL --proto =https -o libusb.tar.bz2 \
    "https://github.com/libusb/libusb/releases/download/v$libusb/libusb-$libusb.tar.bz2"
echo "$(cd "$OLDPWD" && pinned LIBUSB_SHA256)  libusb.tar.bz2" | shasum -a 256 -c -
tar -xf libusb.tar.bz2 -C libusb --strip-components 1
export MACOSX_DEPLOYMENT_TARGET=11.0
(cd libusb && ./configure -q --prefix="$work/usr" --disable-shared --enable-static && make -s -j4 install)

git init -q usbboot
cd usbboot
git fetch -q --depth 1 https://github.com/raspberrypi/usbboot "$(cd "$work/../.." && pinned USBBOOT)"
git checkout -q FETCH_HEAD
# Stands in for pkg-config, which Macs don't have
cat > "$work/bin/pkg-config" <<EOF
#!/bin/sh
echo "-I$work/usr/include/libusb-1.0 $work/usr/lib/libusb-1.0.a -lobjc" \
    "-framework IOKit -framework CoreFoundation -framework Security"
EOF
chmod +x "$work/bin/pkg-config"
PATH="$work/bin:$PATH" make CFLAGS=-O2 rpiboot

cp rpiboot "$out/"
cp -L mass-storage-gadget64/boot.img mass-storage-gadget64/bootfiles.bin \
    mass-storage-gadget64/config.txt "$out/storage/"
cp LICENSE "$out/LICENSE.rpiboot"
cp LICENSE.firmware "$out/"
cp ../libusb/COPYING "$out/LICENSE.libusb"
if otool -L rpiboot | tail -n +2 | grep -v "/usr/lib/\|/System/"; then
    echo "rpiboot needs something that Macs don't have" >&2
    exit 1
fi
"$out/rpiboot" -h 2>&1 | grep -i usage
echo "$out"
