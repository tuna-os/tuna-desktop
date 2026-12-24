#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --background-menu-only run
# (#1184, parity row P-PN-08). Requires that harness's GTK shell and helpers
# (pass, fail, showing, hidden, scrot, $PY, $ROOT, $ARTIFACTS, $WID, $WIDTH,
# $HEIGHT).
#
# GNOME 51 backgroundMenu.js: a right click, or a primary press held 500 ms,
# on the bare wallpaper opens "Change Background…", "Display Settings" and
# "Settings"; each opens its Settings panel (gnome-control-center is a
# stand-in recording its arguments), Escape closes, a short click opens
# nothing.
background_menu_proof() {
    cc_calls="$ARTIFACTS/control-center-calls"
    : >"$cc_calls"
    cat >"$ARTIFACTS/bin/gnome-control-center" <<CONTROL_CENTER
#!/bin/sh
printf '%s\\n' "\$*" >>"$cc_calls"
CONTROL_CENTER
    chmod +x "$ARTIFACTS/bin/gnome-control-center"
    bg_x=$((WIDTH / 2))
    bg_y=$((HEIGHT / 2))
    bg_dump() {
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-background-menu-$1.json" 20 ${2:+--press "$2"} ||
            fail G-BACKGROUND-MENU "accessibility dump failed ($1)"
    }
    bg_calls() {
        end=$(($(date +%s) + 10))
        while [ "$(date +%s)" -le "$end" ]; do
            [ "$(wc -l <"$cc_calls")" -ge "$1" ] && return 0
            sleep 0.3
        done
        return 1
    }
    # A short click opens nothing.
    xdotool mousemove --window "$WID" $bg_x $bg_y click 1
    sleep 1.2
    bg_dump short
    hidden "$ARTIFACTS/a11y-background-menu-short.json" "Change Background…" ||
        fail G-BACKGROUND-MENU "a short primary click opened the background menu"
    # The secondary button recognizes on press.
    xdotool mousemove --window "$WID" $bg_x $bg_y click 3
    sleep 1.5
    bg_dump right
    for bg_row in "Change Background…" "Display Settings" "Settings"; do
        showing "$ARTIFACTS/a11y-background-menu-right.json" "$bg_row" ||
            fail G-BACKGROUND-MENU "the right click on the wallpaper did not show \"$bg_row\""
    done
    scrot "$ARTIFACTS/background-menu.png" >/dev/null
    bg_dump display "Display Settings"
    bg_calls 1 || fail G-BACKGROUND-MENU "Display Settings did not open Settings"
    [ "$(sed -n 1p "$cc_calls")" = "display" ] ||
        fail G-BACKGROUND-MENU "Display Settings ran gnome-control-center $(sed -n 1p "$cc_calls"), not display"
    sleep 1
    bg_dump closed
    hidden "$ARTIFACTS/a11y-background-menu-closed.json" "Display Settings" ||
        fail G-BACKGROUND-MENU "choosing a row left the menu open"
    # A primary press held past 500 ms is GNOME's long press.
    xdotool mousemove --window "$WID" $bg_x $bg_y mousedown 1
    sleep 1
    xdotool mouseup 1
    sleep 1.5
    bg_dump long
    showing "$ARTIFACTS/a11y-background-menu-long.json" "Change Background…" ||
        fail G-BACKGROUND-MENU "a held primary press did not open the background menu"
    bg_dump change "Change Background…"
    bg_calls 2 || fail G-BACKGROUND-MENU "Change Background… did not open Settings"
    [ "$(sed -n 2p "$cc_calls")" = "background" ] ||
        fail G-BACKGROUND-MENU "Change Background… ran gnome-control-center $(sed -n 2p "$cc_calls"), not background"
    sleep 1
    xdotool mousemove --window "$WID" $bg_x $bg_y click 3
    sleep 1.5
    bg_dump settings "Settings"
    bg_calls 3 || fail G-BACKGROUND-MENU "Settings did not open Settings"
    [ -z "$(sed -n 3p "$cc_calls")" ] ||
        fail G-BACKGROUND-MENU "Settings ran gnome-control-center $(sed -n 3p "$cc_calls"), not the app itself"
    sleep 1
    # Escape closes the menu.
    xdotool mousemove --window "$WID" $bg_x $bg_y click 3
    sleep 1.5
    bg_dump again
    showing "$ARTIFACTS/a11y-background-menu-again.json" "Display Settings" ||
        fail G-BACKGROUND-MENU "the menu did not open a second time"
    xdotool key Escape
    sleep 1
    bg_dump escaped
    hidden "$ARTIFACTS/a11y-background-menu-escaped.json" "Display Settings" ||
        fail G-BACKGROUND-MENU "Escape left the background menu open"
    pass G-BACKGROUND-MENU "a right click or held press on the wallpaper opens GNOME's menu; its rows open Settings' Background, Display and main pages; Escape closes it; a short click opens nothing"
}
