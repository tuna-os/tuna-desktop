#!/usr/bin/env bash
set -euo pipefail
if [[ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]]; then
    exec dbus-run-session -- "$0" "$@"
fi

OUT="${OUT:-/out}"
BREF="${BREF:-/bref}"
SCRIPTS="${SCRIPTS:-/proof-scripts}"
COMPOSITOR="${COMPOSITOR:-/candidate/usr/bin/tuna-compositor}"
export DISPLAY="${DISPLAY:-:98}" GSK_RENDERER=gl GDK_BACKEND=wayland GSETTINGS_BACKEND=memory
export HOME="$OUT/background-effect-home" XDG_RUNTIME_DIR="$OUT/background-effect-runtime"
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
unset WAYLAND_DISPLAY
umask 077
mkdir -p "$OUT" "$HOME" "$XDG_RUNTIME_DIR"

pids=()
cleanup() {
    local pid
    for pid in "${pids[@]}"; do
        kill "$pid" 2>/dev/null || true
    done
    for pid in "${pids[@]}"; do
        wait "$pid" 2>/dev/null || true
    done
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

Xvfb "$DISPLAY" -screen 0 1920x1200x24 >"$OUT/background-effect-xvfb.log" 2>&1 &
pids+=("$!")
for _ in $(seq 1 50); do
    xdotool getdisplaygeometry >/dev/null 2>&1 && break
    sleep 0.2
done
xdotool getdisplaygeometry >/dev/null

"$SCRIPTS/tuna-background-effect-client-build" "$OUT/background-effect-client-build" \
    >"$OUT/background-effect-build.log" 2>&1 || {
    tail -n 40 "$OUT/background-effect-build.log" >&2
    exit 1
}

cd "$BREF"
"$COMPOSITOR" --backend winit --width 1920 --height 1200 --scale 1 \
    --shell-bin no-shell.sh --socket tuna-blur >"$OUT/background-effect-compositor.log" 2>&1 &
pids+=("$!")

wid=""
for _ in $(seq 1 60); do
    wid="$(xdotool search --name Smithay 2>/dev/null | head -1 || true)"
    [[ -n "$wid" ]] && break
    sleep 0.2
done
[[ -n "$wid" ]] || {
    tail -n 40 "$OUT/background-effect-compositor.log" >&2
    echo "background-effect: candidate compositor window did not appear" >&2
    exit 1
}
xdotool windowsize "$wid" 1920 1200
xdotool mousemove 0 0

for _ in $(seq 1 50); do
    [[ -S "$XDG_RUNTIME_DIR/tuna-blur" ]] && break
    sleep 0.2
done
[[ -S "$XDG_RUNTIME_DIR/tuna-blur" ]] || {
    tail -n 40 "$OUT/background-effect-compositor.log" >&2
    echo "background-effect: candidate Wayland socket did not appear" >&2
    exit 1
}

if WAYLAND_DISPLAY=tuna-blur "$SCRIPTS/tuna-background-effect-proof" \
    --client "$OUT/background-effect-client-build/tuna-background-effect-client" \
    --artifacts "$OUT/background-effect" \
    --capture-argv '["scrot","-o","{output}"]' \
    >"$OUT/background-effect-proof.log" 2>&1; then
    cat "$OUT/background-effect-proof.log"
else
    status=$?
    tail -n 40 "$OUT/background-effect-proof.log" >&2
    exit "$status"
fi
