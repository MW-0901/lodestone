#!/bin/sh
# Writes what both programs show under Licenses: their own, and those of everything built into them.
# Run it after changing dependencies. CI fails if the files are out of date, or if a new dependency
# has a license that about.toml doesn't accept.
# Usage: tools/licenses/update.sh [--check]
set -eu

version=0.9.3
sha256=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4

here=$(cd "$(dirname "$0")" && pwd)
cd "$here/../.."
work=target/licenses
name=cargo-about-$version-x86_64-unknown-linux-musl
about=$work/$name/cargo-about
mkdir -p "$work"
if [ ! -x "$about" ]; then
    curl -fsSL --retry 5 --proto '=https' -o "$work/$name.tar.gz" \
        "https://github.com/EmbarkStudios/cargo-about/releases/download/$version/$name.tar.gz"
    echo "$sha256  $work/$name.tar.gz" | sha256sum -c - >&2
    tar -xzf "$work/$name.tar.gz" -C "$work"
fi

line="================================================================================"
part() { # TITLE FILE...
    printf '%s\n%s\n\n' "$line" "$1"
    shift
    for f in "$@"; do
        tr -d '\r' < "$f"
        echo
    done
}
crates() { # PROGRAM TARGET...
    program=$1
    shift
    for target in "$@"; do
        set -- "$@" --target "$target"
        shift
    done
    "$about" generate --locked --fail -c tools/licenses/about.toml \
        -m "crates/$program/Cargo.toml" "$@" \
        -o "$work/$program-crates.txt" tools/licenses/about.hbs
    tr -d '\r' < "$work/$program-crates.txt"
}

napa=crates/napa/licenses
web=crates/lodestone/web
{
    cat <<'TEXT'
Lodestone: AprilTag localization for FRC
Copyright (c) 2026 the Lodestone authors
https://github.com/MW-0901/lodestone

Lodestone is free software under the GNU General Public License, version 3 only. It comes with no
warranty. The license is in this file, after NAPA's notice.

Lodestone finds tags with NAPA, by Zachary Wilson: https://github.com/zwatx/NAPA

Everything else that's built into the program is listed below, with its license.

TEXT
    part "NAPA, the tag detector" $napa/napa/NOTICE $napa/napa/THIRD_PARTY_NOTICES
    part "GNU General Public License, version 3 (Lodestone and NAPA)" LICENSE
    part "OpenCV: ChArUco marker codes, lens and pose math" $napa/opencv/LICENSE \
        $napa/opencv/CALIB $napa/opencv/IPPE $napa/opencv/SQPNP
    part "WPILib: NetworkTables and field layouts" crates/nt/licenses/wpilib/*
    part "three.js, on the web page" $web/vendor/three.LICENSE
    part "camera-controls, on the web page" $web/vendor/camera-controls.LICENSE
    part "Inter, a font" $web/fonts/inter.LICENSE
    part "JetBrains Mono, a font" $web/fonts/jetbrains-mono.LICENSE
    part "Space Grotesk, a font" $web/fonts/space-grotesk.LICENSE
    part "Language runtimes" tools/licenses/runtime.txt
    crates lodestone aarch64-unknown-linux-gnu
} > "$work/lodestone.txt"

fonts=crates/lodestar/ui/fonts
{
    cat <<'TEXT'
Lodestar: sets up, tests and looks after Lodestone cameras
Copyright (c) 2026 the Lodestone authors
https://github.com/MW-0901/lodestone

Lodestar is free software under the GNU General Public License, version 3 only. It comes with no
warranty. The license is in this file.

Lodestar installs Lodestone on cameras. Lodestone finds tags with NAPA, by Zachary Wilson:
https://github.com/zwatx/NAPA

Everything that's built into Lodestar for Linux, Windows or macOS is listed below, with its license.
Lodestone has a list of its own, on the camera's System page.

TEXT
    part "GNU General Public License, version 3" LICENSE
    part "WPILib: NetworkTables and field layouts" crates/nt/licenses/wpilib/*
    part "Inter, a font" $fonts/inter.LICENSE
    part "Space Grotesk, a font" $fonts/space-grotesk.LICENSE
    part "Language runtimes" tools/licenses/runtime.txt
    crates lodestar x86_64-unknown-linux-gnu x86_64-pc-windows-msvc aarch64-apple-darwin
} > "$work/lodestar.txt"

for program in lodestone lodestar; do
    [ -s "$work/$program-crates.txt" ]
    if [ "${1:-}" = --check ]; then
        cmp "$work/$program.txt" "crates/$program/licenses.txt" || {
            echo "Out of date: run tools/licenses/update.sh and commit the result." >&2
            exit 1
        }
    else
        cp "$work/$program.txt" "crates/$program/licenses.txt"
    fi
done
