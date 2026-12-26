#!/bin/sh
# Opens target/macos/Lodestar.app, and checks that it keeps running and shows a window.
# Saves target/macos/lodestar.png.
set -eu
cd "$(dirname "$0")/../.."
open -n target/macos/Lodestar.app
sleep 15
pgrep -x lodestar > /dev/null || {
    echo "Lodestar isn't running" >&2
    find ~/Library/Logs/DiagnosticReports -name 'lodestar*' -exec head -c 6000 {} \; >&2
    exit 1
}
screencapture -x target/macos/lodestar.png
swift - <<'SWIFT'
import CoreGraphics
import Foundation
let all = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]
let ours = all.filter { ($0["kCGWindowOwnerName"] as? String)?.lowercased() == "lodestar" }
print(ours.map { $0["kCGWindowBounds"] ?? "" })
exit(ours.isEmpty ? 1 : 0)
SWIFT
pkill -x lodestar
