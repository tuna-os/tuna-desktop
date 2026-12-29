#!/bin/sh
# Sourced by tuna-gtk-shell-proof, also used by its focused --qs-edit-only
# run. Requires that harness's private bus, nested window, GTK shell,
# AT-SPI and assertion helpers (pass, fail, showing, cstate, $PY, $ROOT,
# $ARTIFACTS, $CSTATE, $WID, $WIDTH).

qs_dump() {
    qs_dump_out="$ARTIFACTS/$1"
    shift
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$qs_dump_out" 20 "$@"
}
qs_toggle_showing() {
    jq -e --arg n "$2" 'any(.[]; .name == $n and .showing and .role == "toggle button")' "$1" >/dev/null
}
qs_tray_shows() {
    jq -e --arg n "$2" 'any(.[]; .name == $n and .showing and (.role == "push button" or .role == "button"))' "$1" >/dev/null
}
qs_dark_before_night() {
    jq -e '[.[] | select(.showing and .role == "toggle button") | .name]
        | index("Dark Style") as $dark | index("Night Light") as $night
        | $dark != null and $night != null and $dark < $night' "$1" >/dev/null
}
qs_editor_reset() {
    tuna_gsettings_reset org.tuna.shell.quick-settings editable
    tuna_gsettings_reset org.tuna.shell.quick-settings layout
    tuna_gsettings_reset org.tuna.shell.quick-settings hidden
}
# The screen point of NAME (ROLE) in the open panel, moved by DX DY.
qs_point() {
    qs_dump "$1" >/dev/null || return 1
    "$PY" "$ROOT/scripts/lib/tuna-qs-point.py" "$ARTIFACTS/$1" "$CSTATE" "$2" "$3" "${4:-0}" "${5:-0}"
}
# Press at FROM ("X Y"), move past the pick-up distance, carry to TO and let
# go: $3 "cancel" presses Escape first, any other $3 names a frame taken
# while the toggle is held.
qs_drag() {
    x1=${1% *} y1=${1#* } x2=${2% *} y2=${2#* }
    xdotool mousemove --window "$WID" "$x1" "$y1"
    sleep 0.3
    xdotool mousedown 1
    sleep 0.2
    for i in $(seq 1 20); do
        xdotool mousemove --window "$WID" $((x1 + (x2 - x1) * i / 20)) $((y1 + (y2 - y1) * i / 20))
        sleep 0.03
    done
    sleep 0.5
    case "${3:-}" in
        "") ;;
        cancel) xdotool key Escape && sleep 0.3 ;;
        *) scrot -o "$ARTIFACTS/$3.png" >/dev/null ;;
    esac
    xdotool mouseup 1
    sleep 1.5
}
qs_hidden_is() {
    case "$(gsettings get org.tuna.shell.quick-settings hidden)" in
        "$1") return 0 ;;
        "[]" | "@as []") [ "$1" = "[]" ] ;;
        *) return 1 ;;
    esac
}

# G-QS-EDIT: with `editable` on, a toggle is edited in place by dragging:
# dropped before another it takes that place, dropped on the hidden tray
# it hides, and dragged back from the tray it returns. Escape cancels.
# Off, the panel has no Edit button and no tray, as GNOME 51's.
qs_editor_proof() {
    qs_editor_reset
    qs_dump a11y-qs-edit-off.json ||
        fail G-QS-EDIT "could not inspect Quick Settings with editing disabled"
    for absent in "Edit Quick Settings" Hidden; do
        if showing "$ARTIFACTS/a11y-qs-edit-off.json" "$absent"; then
            fail G-QS-EDIT "$absent shows while editable is false"
        fi
    done
    scrot "$ARTIFACTS/qs-edit-before.png" >/dev/null

    tuna_gsettings_set org.tuna.shell.quick-settings editable true
    sleep 0.5
    source_point="$(qs_point a11y-qs-edit-on.json "Dark Style" "toggle button")" ||
        fail G-QS-EDIT "Dark Style has no place on screen"
    if showing "$ARTIFACTS/a11y-qs-edit-on.json" "Edit Quick Settings"; then
        fail G-QS-EDIT "the Edit button is back"
    fi
    target_point="$(qs_point a11y-qs-edit-on.json "Night Light" "toggle button" -60 0)" ||
        fail G-QS-EDIT "Night Light has no place on screen"
    qs_drag "$source_point" "$target_point" cancel
    case "$(gsettings get org.tuna.shell.quick-settings layout)" in
        "@as []" | "[]") ;;
        *) fail G-QS-EDIT "Escape did not cancel the drag" ;;
    esac
    qs_drag "$source_point" "$target_point"
    layout="$(gsettings get org.tuna.shell.quick-settings layout)"
    case "$layout" in *"'dark-style', 'night-light'"*) ;; *)
        fail G-QS-EDIT "dropping Dark Style before Night Light saved $layout" ;;
    esac
    qs_dump a11y-qs-reordered.json || fail G-QS-EDIT "could not inspect the reordered grid"
    qs_dark_before_night "$ARTIFACTS/a11y-qs-reordered.json" ||
        fail G-QS-EDIT "the grid does not show Dark Style before Night Light"

    # The tray opens under the toggles once one is picked up.
    wifi_point="$(qs_point a11y-qs-before-hide.json "Wi-Fi" "toggle button")" ||
        fail G-QS-EDIT "Wi-Fi has no place on screen"
    tray_point="$("$PY" "$ROOT/scripts/lib/tuna-qs-point.py" "$ARTIFACTS/a11y-qs-before-hide.json" "$CSTATE" "Hidden tray" button)" ||
        fail G-QS-EDIT "the panel has no place for the hidden tray"
    echo "tuna-gtk-shell-proof: G-QS-EDIT drags Wi-Fi from $wifi_point to the tray at $tray_point" >&2
    qs_drag "$wifi_point" "$tray_point" qs-edit-held
    qs_hidden_is "['wifi']" ||
        fail G-QS-EDIT "dropping Wi-Fi on the tray saved hidden $(gsettings get org.tuna.shell.quick-settings hidden)"
    qs_dump a11y-qs-hidden.json || fail G-QS-EDIT "could not inspect the grid with Wi-Fi hidden"
    if qs_toggle_showing "$ARTIFACTS/a11y-qs-hidden.json" "Wi-Fi"; then
        fail G-QS-EDIT "the grid still shows the hidden Wi-Fi toggle"
    fi
    if ! showing "$ARTIFACTS/a11y-qs-hidden.json" Hidden ||
        ! qs_tray_shows "$ARTIFACTS/a11y-qs-hidden.json" "Wi-Fi"; then
        fail G-QS-EDIT "the hidden tray does not list Wi-Fi"
    fi
    scrot "$ARTIFACTS/qs-edit-after.png" >/dev/null

    chip_point="$(qs_point a11y-qs-tray.json "Wi-Fi" button)" ||
        fail G-QS-EDIT "the tray's Wi-Fi has no place on screen"
    first_point="$(qs_point a11y-qs-tray.json "Dark Style" "toggle button" -60 0)" ||
        fail G-QS-EDIT "Dark Style has no place on screen"
    qs_drag "$chip_point" "$first_point"
    qs_hidden_is "[]" || fail G-QS-EDIT "dragging Wi-Fi back from the tray left it hidden"
    qs_dump a11y-qs-restored.json || fail G-QS-EDIT "could not inspect the restored grid"
    qs_toggle_showing "$ARTIFACTS/a11y-qs-restored.json" "Wi-Fi" ||
        fail G-QS-EDIT "dragging Wi-Fi back did not restore its toggle"
    if showing "$ARTIFACTS/a11y-qs-restored.json" Hidden; then
        fail G-QS-EDIT "the tray stays with nothing hidden"
    fi
    qs_editor_reset
    qs_dump a11y-qs-edit-done.json ||
        fail G-QS-EDIT "could not inspect Quick Settings after editing"
    qs_toggle_showing "$ARTIFACTS/a11y-qs-edit-done.json" "Dark Style" ||
        fail G-QS-EDIT "Quick Settings did not stay open on its grid after editing"
    pass G-QS-EDIT "Quick Settings editing stays off by default with no Edit button; with it on, dragging a toggle reorders the grid, the hidden tray hides it and gives it back, Escape cancels, and the grid follows the saved layout"
}
