#!/bin/sh
# Inside the blur reference container: the candidate Tuna Desktop
# compositor, nested on Xvfb at 1920x1200, with the same GTK 4.24 clients
# blur.js runs under GNOME 51. At each scale in BLUR_SCALES it writes
# OUT/tuna-<scale>.png (the Xvfb frame), OUT/tuna-<scale>.json (the frost
# window's buffer rectangle and committed blur region, from the
# compositor's state) and OUT/tuna-<scale>-frost.log (WAYLAND_DEBUG).
set -eu
# A session bus of its own, inside this throwaway container.
[ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] || exec dbus-run-session -- "$0" "$@"
OUT="${OUT:-/out}"
BREF="${BREF:-/bref}"
COMPOSITOR="${COMPOSITOR:-/candidate/usr/bin/tuna-compositor}"
BLUR_SCALES="${BLUR_SCALES:-1 1.25 1.5}"
export DISPLAY="${DISPLAY:-:99}" GSK_RENDERER=gl GDK_BACKEND=wayland GSETTINGS_BACKEND=memory
export HOME="$OUT/tuna-home" XDG_RUNTIME_DIR="$OUT/tuna-runtime"
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
unset WAYLAND_DISPLAY
umask 077
pids=""
cleanup() {
    # shellcheck disable=SC2086
    [ -z "$pids" ] || kill $pids 2>/dev/null || true
}
trap cleanup EXIT INT TERM
Xvfb "$DISPLAY" -screen 0 1920x1200x24 >"$OUT/xvfb.log" 2>&1 &
xvfb=$!
for _ in $(seq 1 50); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.2; done
"$COMPOSITOR" --version >"$OUT/tuna-version.txt"
# wait_for TEST: poll the state file until the jq TEST holds (10 s).
wait_for() {
    for _ in $(seq 1 50); do
        jq -e "$1" "$TUNA_COMPOSITOR_STATE" >/dev/null 2>&1 && return 0
        sleep 0.2
    done
    echo "tuna: never saw $1" >&2
    return 1
}
for scale in $BLUR_SCALES; do
    name="tuna-$scale"
    rm -rf "$HOME" "$XDG_RUNTIME_DIR"
    mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
    export TUNA_COMPOSITOR_STATE="$OUT/$name-state.json"
    rm -f "$TUNA_COMPOSITOR_STATE"
    # No shell, as this gate measures: the frost window alone over the
    # stripes (run-shell.sh runs the candidate's GTK shell).
    "$COMPOSITOR" --backend winit --width 1920 --height 1200 --scale "$scale" \
        --shell-bin "$BREF/no-shell.sh" --socket tuna-blur >"$OUT/$name-compositor.log" 2>&1 &
    pids="$xvfb $!"
    wid=""
    for _ in $(seq 1 60); do
        wid="$(xdotool search --name Smithay 2>/dev/null | head -1 || true)"
        [ -z "$wid" ] || break
        sleep 0.2
    done
    [ -n "$wid" ]
    # The winit window opens at its own default size: fill the screen.
    xdotool windowsize "$wid" 1920 1200
    wait_for '.windows | length == 0'
    WAYLAND_DISPLAY=tuna-blur python3 "$BREF/blur-client.py" stripes >"$OUT/$name-stripes.log" 2>&1 &
    pids="$pids $!"
    wait_for '.windows | any(.app_id == "org.tuna.BlurProbe.Stripes")'
    sleep 1.5
    WAYLAND_DEBUG=client WAYLAND_DISPLAY=tuna-blur python3 "$BREF/blur-client.py" frost \
        >/dev/null 2>"$OUT/$name-frost.log" &
    pids="$pids $!"
    wait_for '.windows | any(.app_id == "org.tuna.BlurProbe.Frost" and .blur_region != null)'
    sleep 2
    scrot -o "$OUT/$name.png"
    jq --argjson scale "$scale" '{scale: $scale} + (.windows[] | select(.app_id == "org.tuna.BlurProbe.Frost")
        | {frost_buffer_rect: .buffer_rect, blur_region})' "$TUNA_COMPOSITOR_STATE" >"$OUT/$name.json"
    # shellcheck disable=SC2086
    kill ${pids#"$xvfb"} 2>/dev/null || true
    pids="$xvfb"
    sleep 1
done
echo "tuna blur done"
