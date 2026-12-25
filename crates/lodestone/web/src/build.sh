#!/bin/sh
# Rebuild app.css after changing index.html / app.js / pose3d.js classes, and
# refresh the vendored 3D libraries in web/vendor (committed, so the coprocessor
# needs no internet). Needs Node.
#   crates/lodestone/web/src/build.sh
set -eu
D=$(cd "$(dirname "$0")" && pwd)
B=${TAILWIND_DIR:-$HOME/.cache/lodestone-tailwind}
if [ ! -d "$B/node_modules/tailwindcss" ]; then
  mkdir -p "$B" && cd "$B" && npm init -y >/dev/null && npm install --silent tailwindcss@3.4.17 @tailwindcss/forms@0.5.9
fi
cd "$B" && NODE_PATH="$B/node_modules" npx tailwindcss -c "$D/tailwind.config.js" -i "$D/input.css" -o "$D/../app.css" --minify

# 3D view libraries (pinned)
V=${VENDOR_DIR:-$HOME/.cache/lodestone-web-vendor}
if [ ! -d "$V/node_modules/camera-controls" ]; then
  mkdir -p "$V" && cd "$V" && npm init -y >/dev/null && npm install --silent three@0.170.0 camera-controls@2.9.0
fi
mkdir -p "$D/../vendor"
cp "$V/node_modules/three/build/three.module.min.js" "$D/../vendor/"
cp "$V/node_modules/three/LICENSE" "$D/../vendor/three.LICENSE"
cp "$V/node_modules/camera-controls/dist/camera-controls.module.min.js" "$D/../vendor/"
cp "$V/node_modules/camera-controls/LICENSE" "$D/../vendor/camera-controls.LICENSE"
