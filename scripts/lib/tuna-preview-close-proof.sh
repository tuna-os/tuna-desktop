#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --preview-close-only run
# (#1530). Requires that harness's private bus, GTK shell and helpers (pass,
# fail, cstate, $PY, $ROOT, $ARTIFACTS, $CSTATE, $WID, $SOCKET_NAME,
# $x11_display).
#
# GNOME 51's window preview close button (windowPreview.js): hovering a
# preview shows a round close button on its top-right corner, and a click on
# it asks the window to close (`_deleteAll`: `meta_window_delete`, so
# xdg_toplevel.close or WM_DELETE_WINDOW), never activating the window or
# leaving the overview. The pointer is real X11 input through the nested
# window and moves there as a hand does, from the preview onto the button.

# Pointer position as the proof last left it.
PC_X=0
PC_Y=0

# The pointer to X Y in ten steps.
pc_glide() {
    pc_from_x="$PC_X"
    pc_from_y="$PC_Y"
    pc_step=1
    while [ "$pc_step" -le 10 ]; do
        xdotool mousemove --window "$WID" \
            $((pc_from_x + ($1 - pc_from_x) * pc_step / 10)) \
            $((pc_from_y + ($2 - pc_from_y) * pc_step / 10))
        sleep 0.03
        pc_step=$((pc_step + 1))
    done
    PC_X="$1"
    PC_Y="$2"
}

# Wait for TEXT in the shell's log after byte offset MARK.
pc_log_wait() {
    pc_log_end=$(($(date +%s) + 6))
    until tail -c +"$(($1 + 1))" "$LOG" | grep -q -- "$2"; do
        [ "$(date +%s)" -le "$pc_log_end" ] || return 1
        sleep 0.2
    done
}

# Hover window ID's preview and leave it: GNOME 51 fades the caption and
# close button in and out over 200 ms (windowPreview.js showOverlay,
# hideOverlay), and only hides them after the pointer has been away for
# 750 ms (WINDOW_OVERLAY_IDLE_HIDE_TIMEOUT).
pc_hover_fade() {
    pc_centre="$(jq -r --argjson id "$1" \
        '[.previews[] | select(.id == $id)][0].rect // empty | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
    [ -n "$pc_centre" ] || fail G-OVERVIEW-HOVER-FADE "no preview to hover"
    pc_mark="$(wc -c <"$LOG")"
    pc_hover_mark="$pc_mark"
    # In one motion: a glide from the bottom edge crosses the preview below,
    # whose fade in would be read as this one's, and whose fade out then
    # looks like this preview's overlay going too early.
    PC_X="${pc_centre% *}"
    PC_Y="${pc_centre#* }"
    xdotool mousemove --window "$WID" "$PC_X" "$PC_Y"
    cstate ".preview_hovered == $1" "preview hovered" ||
        fail G-OVERVIEW-HOVER-FADE "the pointer on a preview did not hover it"
    { pc_log_wait "$pc_mark" "grid-anim preview-overlay in start from=0.0000 ms=200" &&
        pc_log_wait "$pc_mark" "grid-anim preview-overlay in done"; } ||
        fail G-OVERVIEW-HOVER-FADE "hovering a preview did not fade its overlay in over 200 ms"
    # The close button ends out and up from the resting corner.
    pc_log_wait "$pc_mark" "grid-anim preview-travel in done close=[1-5],-[1-5]" ||
        fail G-OVERVIEW-HOVER-FADE "the close button did not travel with the growing window"
    pc_mark="$(wc -c <"$LOG")"
    # In one motion: a glide could cross another preview, which ends the
    # delay at once.
    PC_X=$((WIDTH / 2))
    PC_Y=$((HEIGHT - 20))
    pc_left="$(date +%s%N)"
    xdotool mousemove --window "$WID" "$PC_X" "$PC_Y"
    sleep 0.2
    pc_hovered="$(jq '.preview_hovered' "$CSTATE")"
    pc_outs="$(tail -c +"$((pc_mark + 1))" "$LOG" | grep -c "grid-anim preview-overlay out" || true)"
    # A read this late, on a loaded runner, could itself be past the timeout.
    pc_ms=$((($(date +%s%N) - pc_left) / 1000000))
    { [ "$pc_hovered" = "$1" ] && [ "$pc_outs" = 0 ]; } || {
        # Whose overlays faded: a fade-out need not be this window's.
        pc_trace="$(tail -c +"$((pc_hover_mark + 1))" "$LOG" |
            sed -n 's/.*grid-anim preview-overlay //p' | paste -s -d '|' - | sed 's/|/ | /g')"
        fail G-OVERVIEW-HOVER-FADE "leaving a preview hid its overlay before the 750 ms idle timeout (read $pc_ms ms after the pointer left: the window is $1, hovered preview $pc_hovered, fade-outs traced $pc_outs; overlay trace since the hover began: ${pc_trace:-none})"
    }
    { pc_log_wait "$pc_mark" "grid-anim preview-overlay out start from=1.0000 ms=200" &&
        pc_log_wait "$pc_mark" "grid-anim preview-overlay out done"; } ||
        fail G-OVERVIEW-HOVER-FADE "leaving a preview did not fade its overlay out over 200 ms"
    pc_log_wait "$pc_mark" "grid-anim preview-travel out done close=0,0" ||
        fail G-OVERVIEW-HOVER-FADE "the close button did not travel back with the shrinking window"
    pass G-OVERVIEW-HOVER-FADE "a preview's caption and close button fade in and move with the window on hover and, 750 ms after the pointer leaves, out and back over 200 ms"
}

# Hover window ID's preview, then move onto its close button and click it.
# NAME labels the artifacts.
pc_click_close() {
    pc_id="$1"
    pc_name="$2"
    pc_centre="$(jq -r --argjson id "$pc_id" \
        '[.previews[] | select(.id == $id)][0].rect // empty | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
    [ -n "$pc_centre" ] || fail G-OV-CLOSE "the overview shows no preview of the $pc_name window"
    pc_glide "${pc_centre% *}" "${pc_centre#* }"
    cstate ".preview_hovered == $pc_id and .preview_close != null" "$pc_name preview hovered" ||
        fail G-OV-CLOSE "hovering the $pc_name preview did not show its close button"
    # Let the caption and close button fade in (200 ms), as a user sees it.
    sleep 0.5
    pc_button="$(jq -r '.preview_close | "\(.[0] + .[2] / 2) \(.[1] + .[3] / 2)"' "$CSTATE")"
    pc_glide "${pc_button% *}" "${pc_button#* }"
    # The time a hand takes to aim before it clicks.
    sleep 0.6
    cp "$CSTATE" "$ARTIFACTS/preview-close-$pc_name-aimed.json"
    scrot "$ARTIFACTS/preview-close-$pc_name-aimed.png" >/dev/null 2>&1 || true
    pc_held="$(jq -r '.preview_hovered' "$CSTATE")"
    xdotool click 1
}

preview_close_proof() {
    PC_PIDS=""
    PC_CONFIRM="$ARTIFACTS/preview-close-confirm.log"
    : >"$PC_CONFIRM"
    : >"$ARTIFACTS/preview-close-apps.log"
    pc_open="$(jq '.windows | length' "$CSTATE")"
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
        Close-Native '#3584e4' >>"$ARTIFACTS/preview-close-apps.log" 2>&1 &
    PC_NATIVE_PID=$!
    PC_PIDS="$PC_PIDS $!"
    cstate ".windows | length == $((pc_open + 1))" "native window mapped" ||
        fail G-OV-CLOSE "the Wayland window never mapped"
    WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_CONFIRM_CLOSE="$PC_CONFIRM" "$PY" \
        "$ROOT/scripts/lib/tuna-test-window.py" Close-Unsaved '#2ec27e' \
        >>"$ARTIFACTS/preview-close-apps.log" 2>&1 &
    PC_UNSAVED_PID=$!
    PC_PIDS="$PC_PIDS $!"
    cstate ".windows | length == $((pc_open + 2))" "unsaved window mapped" ||
        fail G-OV-CLOSE "the window with unsaved changes never mapped"
    cstate '.x11_display != null' "xwayland" 30 || fail G-OV-CLOSE "XWayland display never advertised"
    x11_display="$(jq -r '.x11_display' "$CSTATE")"
    # xev takes WM_DELETE_WINDOW and exits on it.
    DISPLAY="$x11_display" xev -name "Tuna Close Probe" >"$ARTIFACTS/preview-close-xev.log" 2>&1 &
    PC_X11_PID=$!
    PC_PIDS="$PC_PIDS $!"
    cstate "(.windows | length) == $((pc_open + 3)) and any(.windows[]; .x11_window_id != null)" "X11 window mapped" ||
        fail G-OV-CLOSE "the XWayland window never mapped"
    native_id="$(jq '[.windows[] | select(.app_id == "tuna-test-close-native")][0].id' "$CSTATE")"
    unsaved_id="$(jq '[.windows[] | select(.app_id == "tuna-test-close-unsaved")][0].id' "$CSTATE")"
    x11_id="$(jq '[.windows[] | select(.x11_window_id != null)][0].id' "$CSTATE")"
    # Let the startup and map animations settle.
    sleep 1.5
    PC_X=$((WIDTH / 2))
    PC_Y=$((HEIGHT - 20))
    xdotool mousemove --window "$WID" "$PC_X" "$PC_Y"
    xdotool key Super_L
    cstate ".overview_open and .overview_progress == 1 and (.previews | length) == $((pc_open + 3))" "overview" ||
        fail G-OV-CLOSE "Super did not open the overview with the three windows' previews"
    sleep 0.5
    scrot "$ARTIFACTS/preview-close-overview.png" >/dev/null 2>&1 || true

    pc_hover_fade "$native_id"

    # --- A Wayland window: xdg_toplevel.close, and it goes. ---------------
    pc_click_close "$native_id" native
    pc_end=$(($(date +%s) + 10))
    while kill -0 "$PC_NATIVE_PID" 2>/dev/null && [ "$(date +%s)" -lt "$pc_end" ]; do sleep 0.2; done
    cp "$CSTATE" "$ARTIFACTS/preview-close-native-after.json"
    kill -0 "$PC_NATIVE_PID" 2>/dev/null &&
        fail G-OV-CLOSE "clicking the Wayland preview's close button did not close the window (pointer on the button hovered preview $pc_held, the window is $native_id; overview_open=$(jq .overview_open "$CSTATE"), focused=$(jq .focused "$CSTATE"))"
    cstate ".overview_open and (any(.windows[]; .id == $native_id) | not) and (any(.previews[]; .id == $native_id) | not)" "native preview gone" ||
        fail G-OV-CLOSE "the closed Wayland window's preview stayed, or the overview closed"
    [ "$(jq '.focused' "$CSTATE")" != "$native_id" ] ||
        fail G-OV-CLOSE "the close button activated the window it closed"
    pass G-OV-CLOSE-WAYLAND "the hovered preview's close button closes a Wayland window (xdg_toplevel.close); the overview stays open and the window is never activated"

    # --- An XWayland window: WM_DELETE_WINDOW. ---------------------------
    sleep 0.5
    pc_click_close "$x11_id" x11
    pc_end=$(($(date +%s) + 10))
    while kill -0 "$PC_X11_PID" 2>/dev/null && [ "$(date +%s)" -lt "$pc_end" ]; do sleep 0.2; done
    cp "$CSTATE" "$ARTIFACTS/preview-close-x11-after.json"
    kill -0 "$PC_X11_PID" 2>/dev/null &&
        fail G-OV-CLOSE "clicking the XWayland preview's close button did not close the window (pointer on the button hovered preview $pc_held, the window is $x11_id)"
    grep -q 'WM_DELETE_WINDOW\|ClientMessage' "$ARTIFACTS/preview-close-xev.log" ||
        fail G-OV-CLOSE "the X11 window exited without a WM_DELETE_WINDOW client message"
    cstate ".overview_open and (any(.windows[]; .id == $x11_id) | not)" "X11 preview gone" ||
        fail G-OV-CLOSE "the closed X11 window stayed, or the overview closed"
    pass G-OV-CLOSE-X11 "the close button closes an XWayland window through WM_DELETE_WINDOW; the overview stays open"

    # --- Unsaved changes: the app asks, nothing is forced. ----------------
    sleep 0.5
    pc_click_close "$unsaved_id" unsaved
    pc_end=$(($(date +%s) + 10))
    until grep -q '^dialog$' "$PC_CONFIRM" || [ "$(date +%s)" -ge "$pc_end" ]; do sleep 0.2; done
    grep -q '^close-request$' "$PC_CONFIRM" ||
        fail G-OV-CLOSE "clicking the close button never reached the app with unsaved changes (pointer on the button hovered preview $pc_held, the window is $unsaved_id)"
    grep -q '^dialog$' "$PC_CONFIRM" || fail G-OV-CLOSE "the app never asked to save its changes"
    # GNOME (windowPreview.js addDialog): a dialog that attaches after the
    # close request is taken for a close confirmation, so the overview
    # leaves for the window and its question.
    cstate "(.overview_open | not) and any(.windows[]; .parent_window_id == $unsaved_id)" "save dialog shown" 10 ||
        fail G-OV-CLOSE "the save-changes dialog did not bring its window out of the overview"
    sleep 0.5
    cp "$CSTATE" "$ARTIFACTS/preview-close-unsaved-after.json"
    scrot "$ARTIFACTS/preview-close-unsaved-dialog.png" >/dev/null 2>&1 || true
    kill -0 "$PC_UNSAVED_PID" 2>/dev/null ||
        fail G-OV-CLOSE "the app with unsaved changes was closed without its answer"
    any_unsaved="$(jq "any(.windows[]; .id == $unsaved_id)" "$CSTATE")"
    [ "$any_unsaved" = true ] || fail G-OV-CLOSE "the window with unsaved changes went before its answer"
    pass G-OV-CLOSE-CONFIRM "the close button asks an app with unsaved changes to close; its save-changes dialog is honoured and, as in GNOME, the overview leaves for it"
    # Answer it: Close Without Saving, then the window goes.
    xdotool key Tab Return
    pc_end=$(($(date +%s) + 10))
    while kill -0 "$PC_UNSAVED_PID" 2>/dev/null && [ "$(date +%s)" -lt "$pc_end" ]; do sleep 0.2; done
    for pc_pid in $PC_PIDS; do
        kill "$pc_pid" 2>/dev/null || true
    done
    grep -q panicked "$LOG" && fail G-NOPANIC "panic in nested log"
    pass G-OV-CLOSE "the overview's preview close button closes Wayland and XWayland windows and honours a save-changes dialog, without activating the window"
}
