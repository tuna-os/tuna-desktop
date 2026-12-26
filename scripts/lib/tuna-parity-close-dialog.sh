# shellcheck shell=sh
# The --close-dialog-only path of scripts/tuna-parity-capture (P-WM-11, #1035):
# the waits it retries, and what it prints when one fails. --keyring-prompt-only
# (P-SY-19, #2673) shares its overview wait and its failure report.
#
# Sourced. The caller sets OUT, WID, TUNA_COMPOSITOR_STATE, HUNG_PID and
# cleanup(), and traps EXIT with: close_dialog_exit $?
# Tested by scripts/lib/tuna-gnome-reference-tests.sh with a stubbed xdotool.

# Bounds in seconds: the hard one, one key press, the overview's own opening.
CLOSE_DIALOG_WAIT=20
CLOSE_DIALOG_KEY_WAIT=3
CLOSE_DIALOG_STARTUP_WAIT=10
# What the script is doing, for a command that fails without a cause.
CLOSE_DIALOG_STEP="setting up the session"
CLOSE_DIALOG_CAUSE=""

# close_dialog_fail <cause>: exit 1; close_dialog_exit reports the cause.
close_dialog_fail() {
    CLOSE_DIALOG_CAUSE="$1"
    exit 1
}

close_dialog_state() { jq -e "$1" "$TUNA_COMPOSITOR_STATE" >/dev/null 2>&1; }

# close_dialog_poll <seconds> <jq filter>: whether the state matches in time.
close_dialog_poll() {
    poll_end=$(($(date +%s) + $1))
    while :; do
        close_dialog_state "$2" && return 0
        [ "$(date +%s)" -lt "$poll_end" ] || return 1
        sleep 0.3
    done
}

# Send Escape until the startup overview closes, then Super_L once. Super
# toggles the overview, so it goes only to one the state says is open.
close_dialog_close_overview() {
    CLOSE_DIALOG_STEP="closing the startup overview"
    if ! close_dialog_poll "$CLOSE_DIALOG_STARTUP_WAIT" .overview_open; then
        [ -s "$TUNA_COMPOSITOR_STATE" ] || close_dialog_fail "the compositor never wrote its state"
        return 0
    fi
    for attempt in 1 2 3 4; do
        if [ "$attempt" -gt 1 ]; then
            echo "tuna-parity-capture: the overview is still open, Escape attempt $attempt"
            timeout -k 1 5 xdotool windowfocus --sync "$WID" || true
        fi
        xdotool key Escape || true
        close_dialog_poll "$CLOSE_DIALOG_KEY_WAIT" '.overview_open | not' && return 0
    done
    if close_dialog_state .overview_open; then
        echo "tuna-parity-capture: the overview is still open, trying Super"
        xdotool key Super_L || true
        # The caller's own wait is the one that fails.
        close_dialog_poll "$CLOSE_DIALOG_KEY_WAIT" '.overview_open | not' || true
    fi
}

# The welcome dialog's layer covers the whole output, so it would take the
# pointer motion that has to ping the Hung window.
close_dialog_check_welcome() {
    CLOSE_DIALOG_STEP="checking for the welcome dialog"
    if close_dialog_state 'any(.layers[]?; .namespace == "tuna-welcome")'; then
        close_dialog_fail "the welcome dialog is open and would cover the Hung window"
    fi
}

# Whether HUNG_PID still runs; an exited child may remain as a zombie.
close_dialog_client_runs() {
    kill -0 "$HUNG_PID" 2>/dev/null || return 1
    case "$(sed 's/.*) //; s/ .*//' "/proc/$HUNG_PID/stat" 2>/dev/null)" in Z|X) return 1 ;; esac
}

# Wait for the Hung window's focus while its process runs.
close_dialog_wait_focus() {
    CLOSE_DIALOG_STEP="waiting for the Hung window"
    focus_end=$(($(date +%s) + CLOSE_DIALOG_WAIT))
    while ! close_dialog_state '.focused_app_id == "tuna-test-hung"'; do
        if ! close_dialog_client_runs; then
            client_status=0
            wait "$HUNG_PID" || client_status=$?
            HUNG_PID=""
            close_dialog_fail "the Hung window's process exited with status $client_status before the window took focus"
        fi
        if [ "$(date +%s)" -ge "$focus_end" ]; then
            if close_dialog_state 'any(.windows[]; .app_id == "tuna-test-hung")'; then
                close_dialog_fail "the Hung window is mapped but never took focus"
            fi
            close_dialog_fail "the Hung window never mapped"
        fi
        sleep 0.3
    done
}

# close_dialog_provoke <x> <y>: move the pointer over the stopped window once
# a second until the dialog's layer appears. Motion pings the window, as in
# Mutter; the ping goes unanswered for check-alive-timeout (5 s).
close_dialog_provoke() {
    CLOSE_DIALOG_STEP="waiting for the close dialog"
    provoke_end=$(($(date +%s) + CLOSE_DIALOG_WAIT))
    offset=0
    while [ "$(date +%s)" -lt "$provoke_end" ]; do
        xdotool mousemove --window "$WID" $(($1 + offset)) "$2" || true
        offset=$(((offset + 5) % 15))
        close_dialog_poll 1 'any(.layers[]; .namespace == "tuna-close-dialog")' && return 0
    done
    close_dialog_fail "no close dialog for the stopped window"
}

# close_dialog_log <lines> <file>: its tail, indented so that nothing in it
# reads as a workflow command.
close_dialog_log() {
    [ -f "$2" ] || return 0
    echo "tuna-parity-capture: last $1 lines of $(basename "$2"):"
    tail -n "$1" "$2" | sed 's/^/  | /'
}

# close_dialog_exit <status>: the EXIT trap. After a failure it prints the
# logs and the state and takes a screenshot, then always cleans up, and ends
# with the cause. Nothing here changes the exit status.
close_dialog_exit() {
    set +e
    trap '' HUP INT TERM
    case "$1" in
        # Done, or stopped by a signal: nothing to diagnose.
        0|129|130|143) cleanup; exit "$1" ;;
    esac
    {
        close_dialog_log 60 "$OUT/nested.log"
        close_dialog_log 40 "$OUT/window-Hung.log"
        close_dialog_log 40 "$OUT/keyring-client.log"
        close_dialog_log 40 "$OUT/notify-client.log"
        echo "tuna-parity-capture: compositor state:"
        jq -c '{overview_open, focused_app_id, focused_rect,
            windows: [.windows[]? | {app_id, title, rect}],
            layers: [.layers[]?.namespace]}' "${TUNA_COMPOSITOR_STATE:-$OUT/compositor-state.json}" |
            sed 's/^/  | /'
        timeout -k 1 10 scrot -o "$OUT/close-dialog-failure.png" >/dev/null
        cause="${CLOSE_DIALOG_CAUSE:-$CLOSE_DIALOG_STEP failed with exit status $1}"
        values="$(jq -r '"overview_open=\(.overview_open) focused_app_id=\(.focused_app_id) windows=\(.windows | length) layers=\([.layers[]?.namespace] | if . == [] then "none" else join(",") end)"' \
            "${TUNA_COMPOSITOR_STATE:-$OUT/compositor-state.json}" 2>/dev/null)"
        cause="$(printf '%s (%s)' "$cause" \
            "${values:-overview_open=unknown focused_app_id=unknown windows=unknown layers=unknown}" | tr '[:cntrl:]' ' ')"
        cleanup
        echo "tuna-parity-capture: $cause"
        if [ -n "${GITHUB_ACTIONS:-}" ]; then
            # A workflow command reads % as an escape.
            printf '::error title=tuna-parity-capture::%s\n' "$(printf '%s' "$cause" | sed 's/%/%25/g')"
        fi
    } >&2
    exit "$1"
}
