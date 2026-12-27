#!/bin/sh
# Starts the image in QEMU with run.sh, and checks that Lodestone starts by itself and finds the
# pretend camera's tag. Takes a few minutes.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
log=$here/../../../target/image/test/console.log
page=http://127.0.0.1:${PAGE_PORT:-5800}
rm -f "$log"
"$here/run.sh" &
qemu=$!
trap 'kill $qemu 2> /dev/null || true' EXIT

waited=0
until curl -fsS -m 10 "$page/api/pipeline" 2> /dev/null | grep -q '"running": *true'; do
    if ! kill -0 $qemu 2> /dev/null || [ $waited -ge 1200 ]; then
        echo "Lodestone didn't start. The end of what the image said:" >&2
        tail -n 60 "$log" >&2
        exit 1
    fi
    sleep 3
    waited=$((waited + 3))
done
echo "Lodestone started"

tries=0
until curl -sN -m 10 "$page/api/events" 2> /dev/null | grep -qE '"id": *1[,}]'; do
    tries=$((tries + 1))
    if [ $tries -ge 12 ]; then
        echo "Lodestone didn't find the tag:" >&2
        curl -sS -m 10 "$page/api/pipeline" >&2 || true
        exit 1
    fi
done
echo "It found the tag"

tries=0
until grep -q "USB network: " "$log"; do
    tries=$((tries + 1))
    [ $tries -lt 100 ] || break
    sleep 3
done
if ! grep "USB network: works" "$log"; then
    echo "The network over USB doesn't work:" >&2
    tail -n 60 "$log" >&2
    exit 1
fi
