#!/bin/sh
# Packs Lodestar into target/package/, with the program it installs on cameras and rpiboot, for flashing.
# Usage: tools/ci/package.sh LODESTAR LODESTONE_AARCH64 RPIBOOT_FOLDER
set -eu
lodestar=$(realpath "$1")
lodestone=$(realpath "$2")
rpiboot=$(realpath "$3")
cd "$(dirname "$0")/../.."
version=$(tools/ci/version.sh)
name=lodestar-$version-linux-x86_64
out=target/package
crates/napa/fetch-napa.sh
mkdir -p "$out/$name/licenses" "$out/$name/source" "$out/$name/rpiboot/storage"
install -m 755 "$lodestar" "$out/$name/lodestar"
install -m 755 "$lodestone" "$out/$name/lodestone-aarch64"
install -m 755 "$rpiboot/rpiboot" "$out/$name/rpiboot/rpiboot"
install -m 644 "$rpiboot/README.txt" "$rpiboot"/LICENSE.* "$out/$name/rpiboot/"
install -m 644 "$rpiboot"/storage/* "$out/$name/rpiboot/storage/"
install -m 644 LICENSE "$out/$name/LICENSE"
for program in lodestar lodestone; do
    install -m 644 "crates/$program/licenses.txt" "$out/$name/licenses/$program.txt"
done
# NAPA is under the GPL and isn't in this repository, so its source goes along with the program
install -m 644 crates/napa/vendor/napa_vision-*.tar.gz "$out/$name/source/"
if [ "$(uname -m)" = aarch64 ]; then
    [ "$("$out/$name/lodestone-aarch64" version | grep -cF "$version")" = 1 ]
    "$out/$name/lodestone-aarch64" licenses | cmp - crates/lodestone/licenses.txt
fi
tar -C "$out" --owner=0 --group=0 -czf "$out/$name.tar.gz" "$name"
rm -r "${out:?}/$name"
ls -l "$out"
