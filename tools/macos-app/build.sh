#!/bin/sh
# Makes target/macos/Lodestar.app on a Mac. It has only the free local signature, so macOS asks
# before it opens a copy from a browser.
# Usage: tools/macos-app/build.sh LODESTAR [LODESTONE_AARCH64 [RPIBOOT_FOLDER]]
set -eu
lodestar=$(realpath "$1")
lodestone=${2:+$(realpath "$2")}
rpiboot=${3:+$(realpath "$3")}
cd "$(dirname "$0")/../.."
version=$(tools/ci/version.sh)
app=target/macos/Lodestar.app
[ ! -e "$app" ] || rm -r "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" target/macos/lodestar.iconset
install -m 755 "$lodestar" "$app/Contents/MacOS/lodestar"
[ -z "$lodestone" ] || install -m 644 "$lodestone" "$app/Contents/Resources/lodestone-aarch64"
[ -z "$rpiboot" ] || cp -R "$rpiboot" "$app/Contents/Resources/rpiboot"

for size in 16 32 128 256; do
    for scale in 1 2; do
        [ "$scale" = 1 ] && at= || at=@2x
        sips -z $((size * scale)) $((size * scale)) crates/lodestar/icons/icon.png \
            --out "target/macos/lodestar.iconset/icon_${size}x$size$at.png" > /dev/null
    done
done
iconutil -c icns -o "$app/Contents/Resources/lodestar.icns" target/macos/lodestar.iconset

minimum=$(vtool -show-build "$lodestar" | awk '$1 == "minos" { print $2; exit }')
[ -n "$minimum" ]
sed -e "s/SHORT_VERSION/${version%%-*}/" -e "s/MINIMUM_MACOS/$minimum/" \
    tools/macos-app/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --strict --verbose "$app"
