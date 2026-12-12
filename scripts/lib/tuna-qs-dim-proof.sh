#!/bin/sh
# Sourced by tuna-gtk-shell-proof, also used by its focused --qs-dim-only
# run. Requires that harness's private bus, nested window, GTK shell,
# AT-SPI and assertion helpers (pass, fail, showing, $PY, $ROOT,
# $ARTIFACTS, $WID, $WIDTH).

# G-QS-DIM-ALL: an open toggle menu dims every toggle in the grid, its own
# included, as GNOME 51's quickSettings.js `_setDimmed` dims the whole
# grid under the menu. Tuna listed the tiles to dim by hand and left the
# Printers and Auto Rotate tiles out, so they stayed bright. Opening the
# Printers menu (a tile every session shows, with or without CUPS) must
# leave no tile-sized patch of the panel as it was: every pixel of a
# dimmed toggle changes. Runs and leaves quick settings closed.
qs_dim_all_gate() {
    # The pointer rests on the system indicators throughout, outside the
    # panel, so no hover differs between the frames.
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16
    sleep 1
    scrot "$ARTIFACTS/qs-dim-closed.png" >/dev/null
    xdotool click 1
    sleep 2
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-dim-open.json" 20 ||
        fail G-QS-DIM-ALL "accessibility dump failed (open)"
    showing "$ARTIFACTS/a11y-qs-dim-open.json" "Printers" ||
        fail G-QS-DIM-ALL "quick settings shows no Printers tile"
    scrot "$ARTIFACTS/qs-dim-open.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-dim-menu.json" 20 \
        --press "Printers Menu" || fail G-QS-DIM-ALL "could not open the Printers menu"
    # The menu's open motion and the tiles' 400 ms filter transition.
    sleep 2
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-dim-menu-open.json" 20 ||
        fail G-QS-DIM-ALL "accessibility dump failed (menu)"
    showing "$ARTIFACTS/a11y-qs-dim-menu-open.json" "Print Settings" ||
        fail G-QS-DIM-ALL "the Printers menu did not open"
    scrot "$ARTIFACTS/qs-dim-menu.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-qs-dim-check.py" "$ARTIFACTS/qs-dim-closed.png" \
        "$ARTIFACTS/qs-dim-open.png" "$ARTIFACTS/qs-dim-menu.png" 32 ||
        fail G-QS-DIM-ALL "a toggle stayed bright under the open Printers menu"
    # Escape closes the menu, then the panel.
    xdotool key Escape
    sleep 1
    xdotool key Escape
    sleep 1
    pass G-QS-DIM-ALL "an open toggle menu dims every toggle in the grid, the Printers tile included"
}
