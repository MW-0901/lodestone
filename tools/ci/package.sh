#!/bin/sh
# Packs Lodestar for Linux, Windows and macOS into target/package/, each with the program it installs
# on cameras, and rpiboot for flashing.
# Usage: tools/ci/package.sh FOLDER    (with what CI built, in a folder for each artifact)
set -eu
built=$(realpath "$1")
cd "$(dirname "$0")/../.."
version=$(tools/ci/version.sh)
out=target/package
lodestone=$built/lodestone-aarch64/lodestone
crates/napa/fetch-napa.sh

start() { # NAME: makes the folder, with what every system gets
    name=lodestar-$version-$1
    mkdir -p "$out/$name/licenses" "$out/$name/source"
    install -m 644 LICENSE "$out/$name/LICENSE"
    for program in lodestar lodestone; do
        install -m 644 "crates/$program/licenses.txt" "$out/$name/licenses/$program.txt"
    done
    # NAPA is under the GPL and isn't in this repository, so its source goes along with the program
    install -m 644 crates/napa/vendor/napa_vision-*.tar.gz "$out/$name/source/"
}
rpiboot() { # FROM TO PROGRAM...: copies the programs, and the files they send to a Luma
    from=$1 to=$2
    shift 2
    mkdir -p "$to/storage"
    for program in "$@"; do install -m 755 "$from/$program" "$to/$program"; done
    install -m 644 "$from/README.txt" "$from"/LICENSE.* "$to/"
    install -m 644 "$from"/storage/* "$to/storage/"
}
zipped() {
    (cd "$out" && zip -qry "$name.zip" "$name")
    rm -r "${out:?}/$name"
}

start linux-x86_64
install -m 755 "$built/lodestar-x86_64/lodestar" "$out/$name/lodestar"
install -m 755 "$lodestone" "$out/$name/lodestone-aarch64"
rpiboot "$built/rpiboot" "$out/$name/rpiboot" rpiboot
if [ "$(uname -m)" = aarch64 ]; then
    [ "$("$out/$name/lodestone-aarch64" version | grep -cF "$version")" = 1 ]
    "$out/$name/lodestone-aarch64" licenses | cmp - crates/lodestone/licenses.txt
fi
tar -C "$out" --owner=0 --group=0 -czf "$out/$name.tar.gz" "$name"
rm -r "${out:?}/$name"

start windows-x86_64
install -m 644 "$built/lodestar-windows/lodestar.exe" "$out/$name/Lodestar.exe"
install -m 644 "$built"/lodestar-windows/*.dll "$out/$name/"
install -m 644 "$lodestone" "$out/$name/lodestone-aarch64"
rpiboot "$built/rpiboot" "$out/$name/rpiboot" rpiboot.exe wdi-simple.exe
zipped

start macos-arm64
unzip -q "$built/lodestar-macos/Lodestar.app.zip" -d "$out/$name"
cmp "$lodestone" "$out/$name/Lodestar.app/Contents/Resources/lodestone-aarch64"
[ -x "$out/$name/Lodestar.app/Contents/Resources/rpiboot/rpiboot" ]
zipped
ls -l "$out"
