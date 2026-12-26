#!/usr/bin/env bash
# Inside the blur reference container: Fedora's real Chromium or Firefox tears
# a tab off, drops it, reattaches it, cancels with Escape and exits mid-drag
# (scripts/tuna-toplevel-drag-proof, or its -firefox- sibling) on the
# candidate Tuna Desktop compositor, nested on an Xvfb of its own. With
# "scroll", Chromium's journey runs in scroll mode.
#
# Usage: run-toplevel-drag.sh SOURCE_REVISION SOURCE_STATUS_FILE [firefox|scroll]
# (the host's checkout: scripts/tuna-blur-parity reads both from git).
# Everything it writes is OUT/NAME*, NAME being toplevel-drag (Chromium),
# toplevel-drag-firefox or toplevel-drag-scroll; the proof's manifest, browser logs and screenshots
# are in OUT/NAME.
set -euo pipefail
usage="usage: $0 SOURCE_REVISION SOURCE_STATUS_FILE [firefox|scroll]"
proof=toplevel-drag flags=()
case "$#:${3:-}" in
    2:) name=toplevel-drag browser=/usr/bin/chromium-browser ;;
    3:firefox) name=toplevel-drag-firefox proof=$name browser=/usr/lib64/firefox/firefox ;;
    3:scroll) name=toplevel-drag-scroll browser=/usr/bin/chromium-browser flags=(--scroll) ;;
    *) echo "$usage" >&2; exit 2 ;;
esac
# A session bus of its own.
if [[ -z "${TOPLEVEL_DRAG_BUS:-}" ]]; then
    export TOPLEVEL_DRAG_BUS=1
    exec dbus-run-session -- "$0" "$@"
fi

OUT="${OUT:-/out}"
BREF="${BREF:-/bref}"
SCRIPTS="${SCRIPTS:-/proof-scripts}"
COMPOSITOR="${COMPOSITOR:-/candidate/usr/bin/tuna-compositor}"
BROWSER="${BROWSER:-$browser}"
# A passing journey takes about a minute (Firefox: about two).
PROOF_TIMEOUT="${PROOF_TIMEOUT:-300}"
export DISPLAY="${DISPLAY:-:97}" GSK_RENDERER=gl GDK_BACKEND=wayland GSETTINGS_BACKEND=memory
# Short paths: Unix socket names hold 107 bytes.
export HOME="$OUT/$name-home" XDG_RUNTIME_DIR="$OUT/$name-runtime"
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
export XDG_CACHE_HOME="$HOME/.cache"
unset WAYLAND_DISPLAY
umask 077
mkdir -p "$OUT" "$HOME" "$XDG_RUNTIME_DIR"

pids=()
# Why the harness itself gave up, repeated after the logs: tuna-blur-parity
# reports the last line as the cause when the proof left none.
failure=""
cleanup() {
    local pid
    for pid in "${pids[@]}"; do
        kill "$pid" 2>/dev/null || true
    done
    for pid in "${pids[@]}"; do
        wait "$pid" 2>/dev/null || true
    done
    # Not evidence; the proof removes the profile itself unless killed.
    rm -rf "${HOME:?}" "${XDG_RUNTIME_DIR:?}" "${OUT:?}/${name:?}"/profile* || true
}

failure_diagnostics() {
    local log
    for log in \
        "$OUT/$name-compositor.log" \
        "$OUT/$name"/browser*.log \
        "$OUT/$name-proof.log"; do
        if [[ -f "$log" ]]; then
            printf '\n--- last 40 lines of %s ---\n' "$log" >&2
            tail -n 40 "$log" >&2
        fi
    done
    if [[ -n "$failure" ]]; then
        printf '\n%s\n' "$failure" >&2
    fi
}

on_exit() {
    local status=$?
    trap - EXIT
    cleanup
    if [[ "$status" -ne 0 ]]; then
        failure_diagnostics
    fi
    exit "$status"
}
trap on_exit EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

Xvfb "$DISPLAY" -screen 0 1920x1200x24 >"$OUT/$name-xvfb.log" 2>&1 &
pids+=("$!")
for _ in $(seq 1 50); do
    xdotool getdisplaygeometry >/dev/null 2>&1 && break
    sleep 0.2
done
xdotool getdisplaygeometry >/dev/null || {
    failure="toplevel-drag: Xvfb did not start"
    exit 1
}

cd "$BREF"
export TUNA_COMPOSITOR_STATE="$OUT/$name-state.json"
rm -f "$TUNA_COMPOSITOR_STATE"
"$COMPOSITOR" --backend winit --width 1920 --height 1200 --scale 1 \
    --shell-bin "$BREF/no-shell.sh" --socket tuna-drag >"$OUT/$name-compositor.log" 2>&1 &
compositor_pid=$!
pids+=("$compositor_pid")

# The host window by the proof's own lookup: exactly one, owned by this PID.
wids=()
for _ in $(seq 1 60); do
    mapfile -t wids < <(xdotool search --all --onlyvisible --pid "$compositor_pid" --name '^Smithay' 2>/dev/null)
    [[ "${#wids[@]}" -gt 0 ]] && break
    sleep 0.2
done
[[ "${#wids[@]}" -eq 1 ]] || {
    failure="toplevel-drag: expected one window of compositor $compositor_pid, found ${#wids[@]}"
    exit 1
}
wid="${wids[0]}"
[[ "$(readlink -f "/proc/$compositor_pid/exe")" == "$(readlink -f "$COMPOSITOR")" ]] || {
    failure="toplevel-drag: process $compositor_pid is not $COMPOSITOR"
    exit 1
}
xdotool windowsize "$wid" 1920 1200

wait_for() {
    for _ in $(seq 1 50); do
        jq -e "$1" "$TUNA_COMPOSITOR_STATE" >/dev/null 2>&1 && return 0
        sleep 0.2
    done
    failure="toplevel-drag: compositor state never satisfied $1"
    return 1
}
wait_for '.windows | length == 0'

# Park the pointer away from the top-left hot corner, which would open the
# overview. A move to the same place sends no motion, so alternate until the
# compositor has it.
parked=""
for try in $(seq 1 50); do
    xdotool mousemove --window "$wid" "$((1916 - try % 2))" 1196
    sleep 0.2
    if jq -e '.pointer_position[0] > 1900 and .pointer_position[1] > 1180 and .overview_open == false' \
        "$TUNA_COMPOSITOR_STATE" >/dev/null 2>&1; then
        parked=1
        break
    fi
done
[[ -n "$parked" ]] || {
    failure="toplevel-drag: the pointer was not parked with the overview closed: $(
        jq -c '{pointer_position, overview_open}' "$TUNA_COMPOSITOR_STATE" 2>&1 || true)"
    exit 1
}

for _ in $(seq 1 50); do
    [[ -S "$XDG_RUNTIME_DIR/tuna-drag" ]] && break
    sleep 0.2
done
[[ -S "$XDG_RUNTIME_DIR/tuna-drag" ]] || {
    failure="toplevel-drag: candidate Wayland socket did not appear"
    exit 1
}

# SIGINT lets the proof stop its browser and write its manifest. The
# container runs as root, where Chromium's sandbox refuses to start; Firefox
# runs without its content sandbox too.
status=0
timeout --signal=INT --kill-after=60 "$PROOF_TIMEOUT" "$SCRIPTS/tuna-$proof-proof" "${flags[@]}" \
    --browser "$BROWSER" --browser-no-sandbox \
    --compositor-pid "$compositor_pid" --state "$TUNA_COMPOSITOR_STATE" \
    --artifacts "$OUT/$name" \
    --input-display "$DISPLAY" --wayland-display tuna-drag \
    --source-revision "$1" --source-status "$2" \
    >"$OUT/$name-proof.log" 2>&1 || status=$?
if [[ "$status" -eq 124 || "$status" -eq 137 ]]; then
    failure="toplevel-drag: the browser journey exceeded $PROOF_TIMEOUT seconds"
fi
[[ "$status" -eq 0 ]] || exit "$status"
cat "$OUT/$name-proof.log"
