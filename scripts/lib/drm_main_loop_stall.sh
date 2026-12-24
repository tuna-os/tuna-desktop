#!/bin/sh
# Hold a DRM session's main loop (crates/compositor/src/drm/main_loop_stall.rs)
# for tuna-drm-smoke's D-CURSOR-STALL and D-CURSOR-CONSTRAINED (#1931).
# Sourced. The caller sets STALL_FILE (the session's TUNA_PROOF_STALL_FILE),
# STALL_LOG (the compositor's log) and COMP_PID.
#
# The log keeps the lines of every earlier stall, so a line counts only when
# there are more of it than before the request.

# stall_count LINE: how often the compositor logged exactly LINE.
stall_count() {
    grep -cxF "$1" "$STALL_LOG" || true
}

# stall_logged LINE COUNT SECONDS: within SECONDS the log has LINE more than
# COUNT times.
stall_logged() {
    stall_deadline=$(($(date +%s) + $3))
    until [ "$(stall_count "$1")" -gt "$2" ]; do
        kill -0 "$COMP_PID" 2>/dev/null || return 1
        [ "$(date +%s)" -le "$stall_deadline" ] || return 1
        sleep 0.05
    done
}

# stall_start MS SECONDS: ask for a stall of MS; it began within SECONDS.
stall_start() {
    stall_begun="tuna-compositor: proof: main loop stall begin $1"
    stall_ended='tuna-compositor: proof: main loop stall end'
    stall_begins="$(stall_count "$stall_begun")"
    stall_ends="$(stall_count "$stall_ended")"
    # Renamed into place, so the compositor never reads half a request.
    echo "$1" >"$STALL_FILE.new"
    mv "$STALL_FILE.new" "$STALL_FILE"
    stall_logged "$stall_begun" "$stall_begins" "$2"
}

# stall_over: the stall last started has ended.
stall_over() {
    [ "$(stall_count "$stall_ended")" -gt "$stall_ends" ]
}

# stall_wait_end SECONDS: it ends within SECONDS.
stall_wait_end() {
    stall_logged "$stall_ended" "$stall_ends" "$1"
}
