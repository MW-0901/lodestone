#!/bin/sh
# Installs the Rust that the Pi's program is built with, so there's one version to keep up to date.
# Usage: tools/ci/rust.sh [COMPONENT...]
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^ARG RUST_VERSION=//p' tools/device-build/Containerfile)
rustup toolchain install "$version" --profile minimal --no-self-update
rustup default "$version"
[ $# -eq 0 ] || rustup component add --toolchain "$version" "$@"
rustc --version
