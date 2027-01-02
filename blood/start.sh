#!/bin/bash
# Builds the Blood desktop and starts it. From a Wayland desktop it opens as a window there.
#   ./start.sh [command]     the command starts inside it, in place of the top bar alone
set -eu
cd "$(dirname "$0")"
blood pkg lock >/dev/null
for p in wayland:server bar:bar launcher:launcher settings:settings; do
    blood build "${p%:*}.main" --release -o "out/tuna-blood-${p#*:}"
done
if [ $# -gt 0 ]; then
    exec out/tuna-blood-server --window "tuna-blood-bar & $1"
fi
exec out/tuna-blood-server --window
