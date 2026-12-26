#!/bin/sh
# Sourced by tuna-gtk-shell-proof, also used by its focused accessibility run
# (--a11y-focus-only). Requires that harness's private bus, nested window,
# GTK shell, AT-SPI and assertion helpers. P-A11Y-05 (#351).

A11Y_FOCUS_KEY=keyboard-focus-visible-timeout
A11Y_INTERFACE=org.gnome.desktop.a11y.interface
# Log byte range of the one deliberate shell restart G-SHELL-STABLE admits.
A11Y_RESTART_FROM=""
A11Y_RESTART_TO=""
# Layer namespaces of the transient surfaces G-A11Y-MENU-CLOSE-STABLE
# watches (tuna_shell_control::layer_namespaces).
WINDOW_MENU_LAYER=tuna-window-menu
BANNERS_LAYER=tuna-shell-banners
# The dialog G-A11Y-HIGH-CONTRAST opens (run_dialog.rs).
RUN_DIALOG_LAYER=tuna-run-dialog

# "x,y,w,h" of the first showing node named $2 with role $3 in dump $1:
# a panel control's focusable pill. The panel is the top layer, so window
# coordinates are screen coordinates.
a11y_focus_rect() {
    jq -r --arg n "$2" --arg r "$3" '[.[] | select(.name == $n and .role == $r and .showing and .bounds != null)][0].bounds
        | select(. != null) | map(tostring) | join(",")' "$1"
}

# One real key, then the panel's focus indicator timeline for $2 seconds.
# $1 label, $3 key, then NAME=RECT pairs.
a11y_focus_timeline() {
    _label="$1" _seconds="$2" _key="$3"
    shift 3
    "$PY" "$ROOT/scripts/lib/tuna-focus-ring-timeline.py" "$DISPLAY" \
        "$ARTIFACTS/focus-ring-$_label.json" "$_seconds" "$_key" "$@" >&2 ||
        fail G-FOCUS-RING "frame sampler failed for $_label"
}

# jq over a timeline's per-control summary.
a11y_focus_check() {
    if jq -e --arg c "$2" ".controls[\$c] | $3" "$ARTIFACTS/focus-ring-$1.json" >/dev/null; then
        return 0
    fi
    jq --arg c "$2" '{control: $c, observation: .controls[$c]}' "$ARTIFACTS/focus-ring-$1.json" >&2
    return 1
}

a11y_focus_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-focus-$1.json" 20 ${2:+--pid "$2"} ||
        fail "${3:-G-FOCUS-RING}" "accessibility dump failed ($1)"
}

# Real keys drive panel focus (switch-panels, Tab, Shift+Tab); frames read
# from the X server show GNOME 51's focus fill on exactly the focused
# control, and keyboard-focus-visible-timeout decides when it clears
# while the control keeps keyboard focus.
a11y_focus_ring_proof() {
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    cstate '(.overview_open | not) and (.locked | not)' "desktop for panel focus" ||
        fail G-FOCUS-RING "the overview or lock screen was still up"
    tuna_gsettings_reset "$A11Y_INTERFACE" "$A11Y_FOCUS_KEY"
    # Nothing from an earlier stage may still be lit.
    sleep 4
    a11y_focus_dump start
    act="$(a11y_focus_rect "$ARTIFACTS/a11y-focus-start.json" Activities "toggle button")"
    clock="$(a11y_focus_rect "$ARTIFACTS/a11y-focus-start.json" "Date and Time" menu)"
    [ -n "$act" ] && [ -n "$clock" ] || fail G-FOCUS-RING "no Activities or clock bounds"

    # Default (-1): the toolkit's three seconds (GTK 4.14 VISIBLE_FOCUS_DURATION).
    a11y_focus_timeline default 5 ctrl+alt+Tab "act=$act" "clock=$clock"
    a11y_focus_dump default
    focused "$ARTIFACTS/a11y-focus-default.json" Activities ||
        fail G-FOCUS-RING "Ctrl+Alt+Tab did not focus Activities"
    a11y_focus_check default act '(.lit_before | not) and .lit_from != null and .lit_from <= 0.8' ||
        fail G-FOCUS-RING "Activities showed no focus fill after Ctrl+Alt+Tab"
    a11y_focus_check default clock '.lit_from == null' ||
        fail G-FOCUS-RING "the unfocused clock was lit"
    a11y_focus_check default act '.lit_until != null and .lit_until >= 2.8 and .lit_until <= 3.9' ||
        fail G-FOCUS-RING-TIMEOUT "the default focus indication did not clear after about 3 s"

    # Two seconds: shorter than the toolkit timer, on the next control.
    tuna_gsettings_set "$A11Y_INTERFACE" "$A11Y_FOCUS_KEY" 2
    sleep 0.5
    a11y_focus_timeline two 4 Tab "act=$act" "clock=$clock"
    a11y_focus_dump two
    focused "$ARTIFACTS/a11y-focus-two.json" "Date and Time" ||
        fail G-FOCUS-RING "Tab did not move focus to the clock"
    focused "$ARTIFACTS/a11y-focus-two.json" Activities &&
        fail G-FOCUS-RING "Activities kept focus after Tab"
    a11y_focus_check two clock '(.lit_before | not) and .lit_from != null and .lit_from <= 0.8' ||
        fail G-FOCUS-RING "Tab did not light the clock"
    a11y_focus_check two act '.lit_from == null' ||
        fail G-FOCUS-RING "Activities stayed lit after focus left it"
    a11y_focus_check two clock '.lit_until != null and .lit_until >= 1.8 and .lit_until <= 2.9' ||
        fail G-FOCUS-RING-TIMEOUT "a 2 s timeout did not clear the indication after 2 s"
    pass G-FOCUS-RING "real Ctrl+Alt+Tab and Tab light GNOME's 17% focus fill on exactly the focused panel control"

    # Five seconds: outlives the toolkit's own three-second timer.
    tuna_gsettings_set "$A11Y_INTERFACE" "$A11Y_FOCUS_KEY" 5
    sleep 0.5
    a11y_focus_timeline five 7 shift+Tab "act=$act" "clock=$clock"
    a11y_focus_dump five
    focused "$ARTIFACTS/a11y-focus-five.json" Activities ||
        fail G-FOCUS-RING "Shift+Tab did not return focus to Activities"
    a11y_focus_check five act '.lit_from != null and .lit_from <= 0.8' ||
        fail G-FOCUS-RING "Shift+Tab did not light Activities within 0.8 s (5 s setting)"
    a11y_focus_check five act '.lit_until != null and .lit_until >= 4.8 and .lit_until <= 5.9' ||
        fail G-FOCUS-RING-TIMEOUT "a 5 s timeout did not keep the indication past the toolkit's 3 s"

    # Zero: forever.
    tuna_gsettings_set "$A11Y_INTERFACE" "$A11Y_FOCUS_KEY" 0
    sleep 0.5
    a11y_focus_timeline forever 8 Tab "act=$act" "clock=$clock"
    a11y_focus_check forever clock '.lit_from != null and .lit_from <= 0.8' ||
        fail G-FOCUS-RING "Tab did not light the clock within 0.8 s (zero timeout)"
    a11y_focus_check forever clock '.lit_until == null' ||
        fail G-FOCUS-RING-TIMEOUT "a zero timeout let the indication clear within 8 s"
    a11y_focus_dump forever
    focused "$ARTIFACTS/a11y-focus-forever.json" "Date and Time" ||
        fail G-FOCUS-RING "Tab did not move focus to the clock"
    xdotool key Escape
    sleep 1
    tuna_gsettings_reset "$A11Y_INTERFACE" "$A11Y_FOCUS_KEY"
    pass G-FOCUS-RING-TIMEOUT "keyboard-focus-visible-timeout clears a real key's indication at 3 s by default, 2 s and 5 s when set, never at 0, with focus kept"
}

# Real keys: switch-panels, Tab to $1, Enter opens its menu.
a11y_menu_open() {
    xdotool key ctrl+alt+Tab
    sleep 1
    for _try in $(seq 1 10); do
        a11y_focus_dump "menu-walk-$2" "$3" G-A11Y-MENU-RESTART
        focused "$ARTIFACTS/a11y-focus-menu-walk-$2.json" Accessibility && break
        xdotool key Tab
        sleep 0.5
    done
    focused "$ARTIFACTS/a11y-focus-menu-walk-$2.json" Accessibility ||
        fail G-A11Y-MENU-RESTART "Tab never reached the accessibility menu ($2)"
    xdotool key Return
    sleep 1
    for _try in $(seq 1 14); do
        a11y_focus_dump "menu-row-$2" "$3" G-A11Y-MENU-RESTART
        focused "$ARTIFACTS/a11y-focus-menu-row-$2.json" "$1" && return 0
        xdotool key Tab
        sleep 0.5
    done
    fail G-A11Y-MENU-RESTART "Tab never reached $1 in the accessibility menu ($2)"
}

a11y_bell_is() {
    end=$(($(date +%s) + 10))
    until [ "$(gsettings get org.gnome.desktop.wm.preferences visual-bell)" = "$1" ]; do
        [ "$(date +%s)" -le "$end" ] || return 1
        sleep 0.2
    done
}

# $1 wanted ("showing"/"hidden"), $2 label, $3 shell pid.
a11y_indicator_wait() {
    end=$(($(date +%s) + 15))
    while :; do
        a11y_focus_dump "indicator-$2" "$3" G-A11Y-MENU-RESTART
        "$1" "$ARTIFACTS/a11y-focus-indicator-$2.json" Accessibility && return 0
        [ "$(date +%s)" -le "$end" ] || return 1
        sleep 0.5
    done
}

a11y_shell_pid() {
    # A Nix package's shell runs as .tuna-shell-gtk-wrapped, cut to 15 bytes.
    _pid="$(pgrep -P "$COMPOSITOR_PID" -x '\.?tuna-shell-gtk' || true)"
    case "$_pid" in ''|*[!0-9]*) return 1 ;; esac
    echo "$_pid"
}

# G-A11Y-HIGH-CONTRAST: the open surface's frames with high-contrast off, on
# and off again (high-contrast-$1-{off,on,again}.png), the shell running on.
# $2, if given, runs while the key is on.
a11y_high_contrast_frames() {
    scrot -o "$ARTIFACTS/high-contrast-$1-off.png" >/dev/null
    tuna_gsettings_set "$A11Y_INTERFACE" high-contrast true
    # Past the menu's 400 ms background transition.
    sleep 2
    scrot -o "$ARTIFACTS/high-contrast-$1-on.png" >/dev/null
    ${2:-:}
    tuna_gsettings_reset "$A11Y_INTERFACE" high-contrast
    sleep 2
    scrot -o "$ARTIFACTS/high-contrast-$1-again.png" >/dev/null
}

# Quick settings changes size with high contrast, so its buttons' bounds are
# read again while the key is on (#2980).
a11y_high_contrast_qs_on() {
    a11y_focus_dump high-contrast-qs-on "$hc_shell" G-A11Y-HIGH-CONTRAST
    cstate "$hc_popups == 1" "quick settings popup with high contrast" 10 ||
        fail G-A11Y-HIGH-CONTRAST "high-contrast closed quick settings"
    cp "$CSTATE" "$ARTIFACTS/high-contrast-qs-on-state.json"
}

# high-contrast restyles the shell's open surfaces live and reversibly, read
# from pixels inside the accessible tree's rectangles: quick settings' system
# buttons gain an outline on a darker menu, the Run a Command dialog's hint
# gains contrast on a darker card, and the overview's dash gains an outline.
a11y_high_contrast_proof() {
    tuna_gsettings_reset "$A11Y_INTERFACE" high-contrast
    # The pointer rests on the system indicators throughout, outside the
    # menu, so no hover differs between the frames.
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16
    # No focus indication from an earlier stage's keys may still be lit.
    sleep 4
    cstate '(.overview_open | not) and (.locked | not)' "desktop for high contrast" ||
        fail G-A11Y-HIGH-CONTRAST "the overview or lock screen was still up"
    hc_shell="$(a11y_shell_pid)" || fail G-A11Y-HIGH-CONTRAST "expected exactly one owned shell"
    hc_popups='[.layers[].popups[]?] | length'
    xdotool click 1
    cstate "$hc_popups == 1" "quick settings popup" 10 ||
        fail G-A11Y-HIGH-CONTRAST "a click on the system indicators opened no menu"
    sleep 2
    a11y_focus_dump high-contrast-qs "$hc_shell" G-A11Y-HIGH-CONTRAST
    cp "$CSTATE" "$ARTIFACTS/high-contrast-qs-state.json"
    a11y_high_contrast_frames qs a11y_high_contrast_qs_on
    "$PY" "$ROOT/scripts/lib/tuna-high-contrast-check.py" controls \
        "$ARTIFACTS/a11y-focus-high-contrast-qs.json" "$ARTIFACTS/high-contrast-qs-state.json" \
        "$ARTIFACTS/a11y-focus-high-contrast-qs-on.json" "$ARTIFACTS/high-contrast-qs-on-state.json" \
        "$ARTIFACTS/high-contrast-qs-off.png" "$ARTIFACTS/high-contrast-qs-on.png" \
        "$ARTIFACTS/high-contrast-qs-again.png" "Settings" "Lock Screen" >&2 ||
        fail G-A11Y-HIGH-CONTRAST "high-contrast did not outline quick settings' buttons live, or did not go away again"
    xdotool key Escape
    cstate "$hc_popups == 0" "quick settings closed" 10 ||
        fail G-A11Y-HIGH-CONTRAST "Escape did not close quick settings"

    xdotool key alt+F2
    a11y_layer "$RUN_DIALOG_LAYER" "" || fail G-A11Y-HIGH-CONTRAST "Alt+F2 opened no dialog"
    sleep 1.5
    a11y_focus_dump high-contrast-dialog "$hc_shell" G-A11Y-HIGH-CONTRAST
    a11y_high_contrast_frames dialog
    "$PY" "$ROOT/scripts/lib/tuna-high-contrast-check.py" text \
        "$ARTIFACTS/a11y-focus-high-contrast-dialog.json" \
        "$ARTIFACTS/high-contrast-dialog-off.png" "$ARTIFACTS/high-contrast-dialog-on.png" \
        "$ARTIFACTS/high-contrast-dialog-again.png" "Press ESC to close" >&2 ||
        fail G-A11Y-HIGH-CONTRAST "high-contrast did not raise the Run a Command dialog's contrast live, or did not go away again"
    xdotool key Escape
    a11y_layer "$RUN_DIALOG_LAYER" " | not" || fail G-A11Y-HIGH-CONTRAST "Escape did not close the dialog"

    xdotool key Super_L
    cstate '.overview_open and .overview_progress == 1' "overview for high contrast" 10 ||
        fail G-A11Y-HIGH-CONTRAST "Super opened no overview"
    sleep 1.5
    cp "$CSTATE" "$ARTIFACTS/high-contrast-overview-state.json"
    a11y_high_contrast_frames overview
    "$PY" "$ROOT/scripts/lib/tuna-high-contrast-check.py" dash \
        "$ARTIFACTS/high-contrast-overview-state.json" \
        "$ARTIFACTS/high-contrast-overview-off.png" "$ARTIFACTS/high-contrast-overview-on.png" \
        "$ARTIFACTS/high-contrast-overview-again.png" >&2 ||
        fail G-A11Y-HIGH-CONTRAST "high-contrast did not outline the overview's dash live, or did not go away again"
    xdotool key Super_L
    cstate '(.overview_open | not) and .overview_progress == 0' "overview closed after high contrast" 10 ||
        fail G-A11Y-HIGH-CONTRAST "Super did not close the overview"
    [ "$(a11y_shell_pid || true)" = "$hc_shell" ] ||
        fail G-A11Y-HIGH-CONTRAST "the shell restarted while high-contrast was switched"
    pass G-A11Y-HIGH-CONTRAST "high-contrast live outlines quick settings' buttons on a darker menu, raises the Run a Command dialog's text contrast and outlines the overview's dash; off again, all look as before"
}

# Every exit from G-A11Y-TEXT-SIZE with the key changed goes through here.
a11y_text_size_fail() {
    tuna_gsettings_reset org.gnome.desktop.interface text-scaling-factor
    fail G-A11Y-TEXT-SIZE "$1"
}

# The height and width the accessible tree gives the open dialog's hint.
# $1 label of the dump. The dump tool reports its node count on stdout,
# which must not become part of the size.
a11y_text_size_read() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-focus-text-size-$1.json" 20 \
        --pid "$text_shell" >&2 || return 1
    jq -er '[.[] | select(.name == "Press ESC to close" and .showing and .bounds != null)][0].bounds
        | select(. != null) | "\(.[2]) \(.[3])"' "$ARTIFACTS/a11y-focus-text-size-$1.json"
}

# Large Text reaches an open shell dialog live: the Run a Command dialog,
# opened with real keys, at text-scaling-factor 1.0, 1.5 and reset.
a11y_text_size_proof() {
    tuna_gsettings_reset org.gnome.desktop.interface text-scaling-factor
    cstate '(.overview_open | not) and (.locked | not)' "desktop for text size" ||
        fail G-A11Y-TEXT-SIZE "the overview or lock screen was still up"
    text_shell="$(a11y_shell_pid)" || fail G-A11Y-TEXT-SIZE "expected exactly one owned shell"
    xdotool key alt+F2
    a11y_layer "$RUN_DIALOG_LAYER" "" || fail G-A11Y-TEXT-SIZE "Alt+F2 opened no dialog"
    sleep 1.5
    text_before="$(a11y_text_size_read before)" || fail G-A11Y-TEXT-SIZE "no hint in the open dialog"
    tuna_gsettings_set org.gnome.desktop.interface text-scaling-factor 1.5
    sleep 2
    text_large="$(a11y_text_size_read large)" || a11y_text_size_fail "no hint at text 1.5"
    scrot -o "$ARTIFACTS/text-size-large.png" >/dev/null || a11y_text_size_fail "no frame at text 1.5"
    tuna_gsettings_reset org.gnome.desktop.interface text-scaling-factor
    sleep 2
    text_again="$(a11y_text_size_read again)" || fail G-A11Y-TEXT-SIZE "no hint after the reset"
    # The line is half as high again, give or take hinting: at least a
    # quarter higher. Its width may be the card's, so it only must not shrink.
    echo "$text_before $text_large" |
        awk '{ exit !($3 >= $1 && $4 * 4 >= $2 * 5) }' ||
        fail G-A11Y-TEXT-SIZE "the open dialog's text did not grow at 1.5 ($text_before then $text_large)"
    [ "$text_again" = "$text_before" ] ||
        fail G-A11Y-TEXT-SIZE "the reset did not restore the text ($text_before then $text_again)"
    xdotool key Escape
    a11y_layer "$RUN_DIALOG_LAYER" " | not" || fail G-A11Y-TEXT-SIZE "Escape did not close the dialog"
    [ "$(a11y_shell_pid || true)" = "$text_shell" ] ||
        fail G-A11Y-TEXT-SIZE "the shell restarted while the text size was switched"
    pass G-A11Y-TEXT-SIZE "the open Run a Command dialog's text grows live at text-scaling-factor 1.5 ($text_before to $text_large) and returns on reset"
}

# The accessibility menu across one deliberate shell restart: a row
# toggled with real keys keeps the indicator up and persists into the
# restarted shell's menu, which still follows the settings live.
a11y_menu_restart_proof() {
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    # The ten rows' features off: the indicator then shows only on request.
    tuna_gsettings_reset "$A11Y_INTERFACE" high-contrast
    for _key in screen-magnifier-enabled screen-reader-enabled screen-keyboard-enabled; do
        tuna_gsettings_reset org.gnome.desktop.a11y.applications "$_key"
    done
    for _key in stickykeys-enable slowkeys-enable bouncekeys-enable mousekeys-enable; do
        tuna_gsettings_reset org.gnome.desktop.a11y.keyboard "$_key"
    done
    tuna_gsettings_reset org.gnome.desktop.interface text-scaling-factor
    tuna_gsettings_reset org.gnome.desktop.a11y always-show-universal-access-status
    tuna_gsettings_reset org.gnome.desktop.wm.preferences visual-bell
    old_shell="$(a11y_shell_pid)" || fail G-A11Y-MENU-RESTART "expected exactly one owned shell"
    a11y_indicator_wait hidden off "$old_shell" ||
        fail G-A11Y-MENU-RESTART "the indicator showed with nothing enabled and always-show off"
    tuna_gsettings_set org.gnome.desktop.a11y always-show-universal-access-status true
    a11y_indicator_wait showing always "$old_shell" ||
        fail G-A11Y-MENU-RESTART "always-show-universal-access-status did not show the indicator"
    a11y_menu_open "Visual Alerts" before "$old_shell"
    xdotool key space
    a11y_bell_is true || fail G-A11Y-MENU-RESTART "Space on Visual Alerts did not set visual-bell"
    xdotool key Escape
    sleep 0.5
    xdotool key Escape
    sleep 0.5
    tuna_gsettings_set org.gnome.desktop.a11y always-show-universal-access-status false
    sleep 1
    a11y_indicator_wait showing active "$old_shell" ||
        fail G-A11Y-MENU-RESTART "an enabled feature did not keep the indicator up"

    A11Y_RESTART_FROM="$(wc -c <"$LOG")"
    kill -TERM "$old_shell"
    end=$(($(date +%s) + 20))
    while :; do
        new_shell="$(a11y_shell_pid || true)"
        [ -n "$new_shell" ] && [ "$new_shell" != "$old_shell" ] && break
        [ "$(date +%s)" -le "$end" ] || fail G-A11Y-MENU-RESTART "the supervisor did not restart the shell"
        sleep 0.2
    done
    ! kill -0 "$old_shell" 2>/dev/null || fail G-A11Y-MENU-RESTART "the old shell survived"
    a11y_indicator_wait showing restarted "$new_shell" ||
        fail G-A11Y-MENU-RESTART "the restarted shell did not show the indicator for the enabled feature"
    A11Y_RESTART_TO="$(wc -c <"$LOG")"
    [ "$(gsettings get org.gnome.desktop.wm.preferences visual-bell)" = true ] ||
        fail G-A11Y-MENU-RESTART "visual-bell did not persist across the restart"
    a11y_menu_open "Visual Alerts" after "$new_shell"
    jq -e 'any(.[]; .name == "Visual Alerts" and .showing and .focused and .checked)' \
        "$ARTIFACTS/a11y-focus-menu-row-after.json" >/dev/null ||
        fail G-A11Y-MENU-RESTART "the restarted menu did not show Visual Alerts checked"
    xdotool key space
    a11y_bell_is false || fail G-A11Y-MENU-RESTART "Space after the restart did not clear visual-bell"
    xdotool key Escape
    sleep 0.5
    xdotool key Escape
    a11y_indicator_wait hidden cleared "$new_shell" ||
        fail G-A11Y-MENU-RESTART "the restarted indicator did not hide once nothing was enabled"
    pass G-A11Y-MENU-RESTART "a menu row toggled with real keys persists across one shell restart; the restarted menu shows it checked and still follows the settings live"
}

# Whether layer $1 is mapped, per the compositor.
a11y_layer() {
    cstate ".layers | any(.namespace == \"$1\")$2" "layer $1$2" 10
}

# G-A11Y-MENU-CLOSE-STABLE (#1077): two readers walk the shell's whole
# AT-SPI tree in a tight loop (child count, then each child by index, as a
# screen reader's flat review does) across 20 rounds of the transient
# surfaces opening and closing with real input: the window menu
# (Alt+Space, Escape), quick settings and the calendar (panel clicks,
# Escape), and a notification banner (Notify, CloseNotification). Each
# hide makes the readers' child counts stale, the read that ended the
# shell on GTK before 4.25 (GNOME/gtk#8444). The shell process must be the
# same one afterwards, the readers must have kept reading and have seen
# every surface up, and the log must hold no object-path critical.
a11y_transient_stable_proof() {
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    cstate '(.overview_open | not) and (.locked | not)' "desktop for transient surfaces" ||
        fail G-A11Y-MENU-CLOSE-STABLE "the overview or lock screen was still up"
    stable_shell="$(a11y_shell_pid)" || fail G-A11Y-MENU-CLOSE-STABLE "expected exactly one owned shell"
    stable_socket="${SOCKET_NAME:-$(sed -n 's/.*nested session on \([^ ]*\) .*/\1/p' "$LOG" | head -1)}"
    # A window of the proof's own to open the window menu on.
    WAYLAND_DISPLAY="$stable_socket" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" Stable "#613583" \
        >"$ARTIFACTS/window-Stable.log" 2>&1 &
    stable_window=$!
    cstate '.focused_app_id == "tuna-test-stable"' "window for the window menu" ||
        fail G-A11Y-MENU-CLOSE-STABLE "the test window never took focus"
    sleep 1
    stable_stop="$ARTIFACTS/a11y-stable-stop"
    rm -f "$stable_stop"
    stable_readers=""
    for _reader in 1 2; do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-tree-reader.py" tuna-shell-gtk "$stable_shell" "$stable_stop" \
            "$ARTIFACTS/a11y-stable-reader-$_reader.json" \
            "Hide" "Dark Style" "Previous month" "Stable banner" >&2 &
        stable_readers="$stable_readers $!"
    done
    sleep 2
    for _round in $(seq 1 20); do
        cstate '.focused_app_id == "tuna-test-stable"' "window focus (round $_round)" ||
            fail G-A11Y-MENU-CLOSE-STABLE "the test window lost focus before round $_round"
        xdotool key alt+space
        a11y_layer "$WINDOW_MENU_LAYER" "" ||
            fail G-A11Y-MENU-CLOSE-STABLE "Alt+Space opened no window menu (round $_round)"
        sleep 0.3
        xdotool key Escape
        a11y_layer "$WINDOW_MENU_LAYER" " | not" ||
            fail G-A11Y-MENU-CLOSE-STABLE "the window menu stayed up (round $_round)"
        xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
        sleep 0.8
        xdotool key Escape
        sleep 0.5
        xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
        sleep 0.8
        xdotool key Escape
        sleep 0.5
        xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
        stable_note="$(kr_notify "Stable banner" "Round $_round")"
        [ -n "$stable_note" ] ||
            fail G-A11Y-MENU-CLOSE-STABLE "the notification service refused a banner (round $_round)"
        a11y_layer "$BANNERS_LAYER" "" ||
            fail G-A11Y-MENU-CLOSE-STABLE "no banner showed (round $_round)"
        sleep 0.3
        gdbus call --session --dest org.freedesktop.Notifications \
            --object-path /org/freedesktop/Notifications \
            --method org.freedesktop.Notifications.CloseNotification "$stable_note" >/dev/null ||
            fail G-A11Y-MENU-CLOSE-STABLE "CloseNotification failed (round $_round)"
        a11y_layer "$BANNERS_LAYER" " | not" ||
            fail G-A11Y-MENU-CLOSE-STABLE "the banner stayed up (round $_round)"
        [ "$(a11y_shell_pid || true)" = "$stable_shell" ] ||
            fail G-A11Y-MENU-CLOSE-STABLE "the shell exited while its tree was read (round $_round)"
    done
    : >"$stable_stop"
    for _reader in $stable_readers; do
        wait "$_reader" ||
            fail G-A11Y-MENU-CLOSE-STABLE "a reader lost the shell on the accessibility bus"
    done
    kill "$stable_window" 2>/dev/null || true
    for _reader in 1 2; do
        jq -e '(.lost | not) and .passes >= 20
               and ([.seen["Hide"], .seen["Dark Style"], .seen["Previous month"], .seen["Stable banner"]] | all(. > 0))' \
            "$ARTIFACTS/a11y-stable-reader-$_reader.json" >/dev/null || {
            cat "$ARTIFACTS/a11y-stable-reader-$_reader.json" >&2
            fail G-A11Y-MENU-CLOSE-STABLE "reader $_reader did not keep reading across every surface"
        }
    done
    if grep -q 'g_variant_new_object_path' "$LOG"; then
        fail G-A11Y-MENU-CLOSE-STABLE "an accessible object path was NULL while the tree was read"
    fi
    [ "$(a11y_shell_pid || true)" = "$stable_shell" ] ||
        fail G-A11Y-MENU-CLOSE-STABLE "the shell exited while its tree was read"
    cstate '.windows | any(.app_id == "tuna-test-stable") | not' "test window gone" ||
        fail G-A11Y-MENU-CLOSE-STABLE "the test window stayed"
    pass G-A11Y-MENU-CLOSE-STABLE "two readers walked the whole tree across 20 rounds of the window menu, quick settings, the calendar and a banner opening and closing; the shell stayed up"
}

# The shell must survive the journey: a crash the supervisor quietly
# restarts is still a failure (the overview-close teardown bug hid
# behind exactly that). The one exception is the restart
# a11y_menu_restart_proof makes on purpose, inside its own log range.
shell_stable_gate() {
    shell_exits="$(grep -c ShellExited "$LOG" || true)"
    shell_allowed=0
    if [ -n "$A11Y_RESTART_TO" ]; then
        shell_allowed="$(tail -c +"$((A11Y_RESTART_FROM + 1))" "$LOG" |
            head -c "$((A11Y_RESTART_TO - A11Y_RESTART_FROM))" | grep -c ShellExited || true)"
        [ "$shell_allowed" = 1 ] ||
            fail G-SHELL-STABLE "the deliberate accessibility-menu restart logged $shell_allowed shell exits, not one"
    fi
    if [ -n "${QS_RESTART_TO:-}" ]; then
        qs_shell_exits="$(tail -c +"$((QS_RESTART_FROM + 1))" "$LOG" |
            head -c "$((QS_RESTART_TO - QS_RESTART_FROM))" | grep -c ShellExited || true)"
        [ "$qs_shell_exits" = 1 ] ||
            fail G-SHELL-STABLE "the deliberate Quick Settings restart logged $qs_shell_exits shell exits, not one"
        shell_allowed=$((shell_allowed + qs_shell_exits))
    fi
    # G-EXTENSIONS-CRASH-GUARD's deliberate kill (#1900), or
    # G-EXTENSION-BROKER-SHELL's in its own session (#1902).
    if [ -n "${EXT_GUARD_TO:-}" ]; then
        guard_exits="$(tail -c +"$((EXT_GUARD_FROM + 1))" "$LOG" |
            head -c "$((EXT_GUARD_TO - EXT_GUARD_FROM))" | grep -c ShellExited || true)"
        [ "$guard_exits" = 1 ] ||
            fail G-SHELL-STABLE "the deliberate extension-gate restart logged $guard_exits shell exits, not one"
        shell_allowed=$((shell_allowed + 1))
    fi
    # G-CLOUDDRIVE-SHARE-PROMPT-SERVICE's kills, in its own session.
    shell_allowed=$((shell_allowed + ${SP_SHELL_RESTARTS:-0}))
    [ "$shell_exits" = "$shell_allowed" ] ||
        fail G-SHELL-STABLE "the shell exited during the journey: $((shell_exits - shell_allowed)) time(s) outside the deliberate restart"
    if [ "$shell_allowed" != 0 ]; then
        pass G-SHELL-STABLE "the shell never exited or restarted except the $shell_allowed deliberate restart(s)"
    else
        pass G-SHELL-STABLE "the shell never exited or restarted"
    fi
}
