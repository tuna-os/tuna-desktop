#!/bin/sh
# Sourced by tuna-gtk-shell-proof, also used by its focused
# --keyboard-routes-only run (P-A11Y-02, #591). Requires that harness's
# private bus, GTK shell, AT-SPI and assertion helpers (pass, fail,
# showing, hidden, focused, cstate, $PY, $ROOT, $ARTIFACTS, $CSTATE).
#
# Every step sends real X11 keys through the nested window and reads the
# result back from the shell's AT-SPI tree or the notification bus; no
# step presses through AT-SPI.

kr_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$1" 20
}

# Press $2 until a showing, focused node matches the jq filter $1 (at
# most $3 presses); the last dump is left in $4.
kr_focus_until() {
    kr_i=0
    while :; do
        kr_dump "$4" || return 1
        jq -e "any(.[]; .showing and .focused and ($1))" "$4" >/dev/null && return 0
        [ "$kr_i" -lt "$3" ] || return 1
        xdotool key "$2"
        sleep 0.6
        kr_i=$((kr_i + 1))
    done
}

# Dump until the jq filter $1 holds over the tree (at most $2 seconds).
kr_until() {
    kr_end=$(($(date +%s) + $2))
    while :; do
        kr_dump "$3" || return 1
        jq -e "$1" "$3" >/dev/null && return 0
        [ "$(date +%s)" -lt "$kr_end" ] || return 1
        sleep 0.4
    done
}

# Shift+F10 by raw keycode: `xdotool key F10` taps Alt around F-keys on
# this server's keymap (see fkey_tap in the harness).
kr_shift_f10() {
    xdotool keydown Shift_L
    sleep 0.3
    "$PY" "$ROOT/scripts/lib/xkeycode-tap.py" "$DISPLAY" ffc7 >&2
    kr_status=$?
    xdotool keyup Shift_L
    return "$kr_status"
}

# Post a notification; prints its id.
kr_notify() {
    gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify \
        -- "Tuna Desktop Proof" 0 "" "$1" "$2" "[]" "{}" -1 |
        sed -n 's/^(uint32 \([0-9]*\),)$/\1/p'
}

# G-PANEL-MENU-KEYS: popupMenu.js `_onKeyPress` (Down on a focused
# panel button opens its menu and moves into it) and panelMenu.js
# `_onMenuKeyPress` with PopupMenuManager's `_changeMenu` (Left/Right
# that move nowhere inside an open menu go to the neighbouring panel
# menu and open it).
keyboard_panel_menu_proof() {
    xdotool key ctrl+alt+Tab
    sleep 1
    kr_focus_until '.name == "Date and Time"' Tab 8 "$ARTIFACTS/a11y-kr-clock.json" ||
        fail G-PANEL-MENU-KEYS "Ctrl+Alt+Tab and Tab did not reach the clock"
    xdotool key Down
    kr_until 'any(.[]; .name == "Previous month" and .showing)' 5 "$ARTIFACTS/a11y-kr-down.json" ||
        fail G-PANEL-MENU-KEYS "Down on the clock did not open the date menu"
    jq -e 'any(.[]; .showing and .focused and .name != "Date and Time")' "$ARTIFACTS/a11y-kr-down.json" >/dev/null ||
        fail G-PANEL-MENU-KEYS "Down opened the date menu without moving focus into it"
    # Right walks the menu's own controls first; at its right edge it
    # leaves for the next panel menu, quick settings.
    kr_n=0
    until showing "$ARTIFACTS/a11y-kr-right.json" "Dark Style" 2>/dev/null; do
        [ "$kr_n" -lt 20 ] || fail G-PANEL-MENU-KEYS "Right never left the date menu for quick settings"
        xdotool key Right
        sleep 0.6
        kr_dump "$ARTIFACTS/a11y-kr-right.json" || fail G-PANEL-MENU-KEYS "accessibility dump failed"
        kr_n=$((kr_n + 1))
    done
    hidden "$ARTIFACTS/a11y-kr-right.json" "Previous month" ||
        fail G-PANEL-MENU-KEYS "the date menu stayed open after switching"
    # Left at quick settings' left edge comes back to the date menu.
    kr_n=0
    until showing "$ARTIFACTS/a11y-kr-left.json" "Previous month" 2>/dev/null; do
        [ "$kr_n" -lt 20 ] || fail G-PANEL-MENU-KEYS "Left never left quick settings for the date menu"
        xdotool key Left
        sleep 0.6
        kr_dump "$ARTIFACTS/a11y-kr-left.json" || fail G-PANEL-MENU-KEYS "accessibility dump failed"
        kr_n=$((kr_n + 1))
    done
    hidden "$ARTIFACTS/a11y-kr-left.json" "Dark Style" ||
        fail G-PANEL-MENU-KEYS "quick settings stayed open after switching back"
    xdotool key Escape
    kr_until 'any(.[]; .name == "Previous month" and .showing) | not' 5 "$ARTIFACTS/a11y-kr-unwind.json" ||
        fail G-PANEL-MENU-KEYS "Escape did not close the switched-to menu"
    focused "$ARTIFACTS/a11y-kr-unwind.json" "Date and Time" ||
        fail G-PANEL-MENU-KEYS "Escape did not leave focus on the menu's button"
    xdotool key Escape
    sleep 1
    pass G-PANEL-MENU-KEYS "Down opens a focused panel menu with focus inside; Right/Left at a menu's edge switch to the neighbouring panel menu; Escape unwinds"
}

# G-QS-MENU-KEY: St's popup-menu keys (st-widget.c: Menu, Shift+F10) on
# quick settings: ShutdownItem opens its menu (status/system.js) and a
# QuickMenuToggle's arrow opens its menu (quickSettings.js).
keyboard_quick_settings_proof() {
    xdotool key super+s
    kr_until 'any(.[]; .name == "Dark Style" and .showing)' 5 "$ARTIFACTS/a11y-kr-qs.json" ||
        fail G-QS-MENU-KEY "Super+S did not open quick settings"
    hidden "$ARTIFACTS/a11y-kr-qs.json" "Log Out…" ||
        fail G-QS-MENU-KEY "the power menu was already open"
    kr_focus_until '.name == "Power Off Menu"' Tab 40 "$ARTIFACTS/a11y-kr-qs-power.json" ||
        fail G-QS-MENU-KEY "Tab never reached Power Off Menu"
    kr_shift_f10 || fail G-QS-MENU-KEY "Shift+F10 tap failed"
    kr_until 'any(.[]; (.name == "Suspend" or .name == "Restart…" or .name == "Power Off…" or .name == "Log Out…") and .showing)' 5 \
        "$ARTIFACTS/a11y-kr-qs-power-open.json" ||
        fail G-QS-MENU-KEY "Shift+F10 on Power Off Menu did not open the power menu"
    # A quick toggle with a menu: its arrow button (named "<title> Menu").
    kr_focus_until '(.name | endswith(" Menu")) and .name != "Power Off Menu" and (.checked | not)' Tab 40 \
        "$ARTIFACTS/a11y-kr-qs-toggle.json" ||
        fail G-QS-MENU-KEY "Tab never reached a quick toggle's menu arrow"
    kr_toggle="$(jq -r '[.[] | select(.showing and .focused)][0].name' "$ARTIFACTS/a11y-kr-qs-toggle.json")"
    xdotool key Menu
    kr_until "any(.[]; .name == \"$kr_toggle\" and .showing and .checked)" 5 "$ARTIFACTS/a11y-kr-qs-toggle-open.json" ||
        fail G-QS-MENU-KEY "the Menu key on $kr_toggle did not open its menu"
    xdotool key Escape
    kr_until 'any(.[]; .name == "Dark Style" and .showing) | not' 5 "$ARTIFACTS/a11y-kr-qs-closed.json" ||
        fail G-QS-MENU-KEY "Escape did not close quick settings"
    pass G-QS-MENU-KEY "Shift+F10 opens the power menu and the Menu key opens $kr_toggle, as St's popup-menu keys do"
}

# G-NOTIFICATION-KEYS: messageList.js binds Delete/BackSpace to close
# the focused message; messageTray.js binds Escape to expire the focused
# banner; calendar.js's message list collapses an expanded group on
# Escape before the menu closes. From the banner Super+N focused, Tab
# reaches its Close (the expand arrow, an St.Button, takes no focus) and
# Return presses it. The reasons are read back from the bus's own
# NotificationClosed signals.
keyboard_notification_proof() {
    gdbus monitor --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications >"$ARTIFACTS/kr-notification-signals.log" 2>&1 &
    kr_monitor=$!
    sleep 1
    kr_delete_id="$(kr_notify "Delete Proof Banner" "Closed by keyboard")"
    [ -n "$kr_delete_id" ] || fail G-NOTIFICATION-KEYS "Notify failed"
    kr_until 'any(.[]; .name == "Delete Proof Banner" and .showing)' 5 "$ARTIFACTS/a11y-kr-banner.json" ||
        fail G-NOTIFICATION-KEYS "no banner to focus"
    xdotool key super+n
    # Layer activation and AT-SPI focus arrive asynchronously; wait for
    # the exact card, without sending the focus chord a second time.
    kr_until 'any(.[]; .name == "Delete Proof Banner" and .showing and .focused)' 5 \
        "$ARTIFACTS/a11y-kr-banner-focus.json" ||
        fail G-NOTIFICATION-KEYS "Super+N did not focus the banner"
    xdotool key Delete
    kr_until 'any(.[]; .name == "Delete Proof Banner" and .showing) | not' 5 "$ARTIFACTS/a11y-kr-banner-deleted.json" ||
        fail G-NOTIFICATION-KEYS "Delete did not close the focused banner"
    kr_tab_id="$(kr_notify "Tab Proof Banner" "Closed by its focused Close")"
    [ -n "$kr_tab_id" ] || fail G-NOTIFICATION-KEYS "Notify failed"
    kr_until 'any(.[]; .name == "Tab Proof Banner" and .showing)' 5 "$ARTIFACTS/a11y-kr-banner-tab.json" ||
        fail G-NOTIFICATION-KEYS "no banner to Tab through"
    xdotool key super+n
    kr_until 'any(.[]; .name == "Tab Proof Banner" and .showing and .focused)' 5 \
        "$ARTIFACTS/a11y-kr-banner-tab-focus.json" ||
        fail G-NOTIFICATION-KEYS "Super+N did not focus the Tab banner"
    xdotool key Tab
    kr_until 'any(.[]; .name == "Close" and .showing and .focused)' 5 "$ARTIFACTS/a11y-kr-banner-tab-close.json" ||
        fail G-NOTIFICATION-KEYS "Tab from the focused banner did not reach its Close"
    xdotool key Return
    kr_until 'any(.[]; .name == "Tab Proof Banner" and .showing) | not' 5 "$ARTIFACTS/a11y-kr-banner-tab-closed.json" ||
        fail G-NOTIFICATION-KEYS "Return on the focused Close did not close the banner"
    kr_escape_id="$(kr_notify "Escape Proof Banner" "Expired by keyboard")"
    [ -n "$kr_escape_id" ] || fail G-NOTIFICATION-KEYS "Notify failed"
    kr_until 'any(.[]; .name == "Escape Proof Banner" and .showing)' 5 "$ARTIFACTS/a11y-kr-banner2.json" ||
        fail G-NOTIFICATION-KEYS "no second banner to focus"
    xdotool key super+n
    kr_until 'any(.[]; .name == "Escape Proof Banner" and .showing and .focused)' 5 \
        "$ARTIFACTS/a11y-kr-banner2-focus.json" ||
        fail G-NOTIFICATION-KEYS "Super+N did not focus the second banner"
    xdotool key Escape
    kr_until 'any(.[]; .name == "Escape Proof Banner" and .showing) | not' 5 "$ARTIFACTS/a11y-kr-banner-expired.json" ||
        fail G-NOTIFICATION-KEYS "Escape did not expire the focused banner"
    sleep 1
    grep -q "NotificationClosed (uint32 $kr_delete_id, uint32 2)" "$ARTIFACTS/kr-notification-signals.log" ||
        fail G-NOTIFICATION-KEYS "Delete did not close the banner as dismissed (reason 2)"
    grep -q "NotificationClosed (uint32 $kr_tab_id, uint32 2)" "$ARTIFACTS/kr-notification-signals.log" ||
        fail G-NOTIFICATION-KEYS "Tab and Return on Close did not close the banner as dismissed (reason 2)"
    grep -q "NotificationClosed (uint32 $kr_escape_id, uint32 1)" "$ARTIFACTS/kr-notification-signals.log" ||
        fail G-NOTIFICATION-KEYS "Escape did not expire the banner (reason 1)"
    # A second message from the same source makes a collapsed group in
    # the date menu's list.
    kr_notify "Group Proof Message" "Second in the group" >/dev/null ||
        fail G-NOTIFICATION-KEYS "Notify failed"
    sleep 1
    xdotool key super+v
    kr_until 'any(.[]; .name == "Previous month" and .showing)' 5 "$ARTIFACTS/a11y-kr-list.json" ||
        fail G-NOTIFICATION-KEYS "Super+V did not open the date menu"
    kr_group='.name == "Tuna Desktop Proof" and (.description | endswith("notifications, collapsed"))'
    kr_focus_until "$kr_group" Tab 80 "$ARTIFACTS/a11y-kr-group.json" ||
        fail G-NOTIFICATION-KEYS "Tab never reached the collapsed notification group"
    xdotool key Return
    kr_until 'any(.[]; .name == "Collapse" and .showing)' 5 "$ARTIFACTS/a11y-kr-expanded.json" ||
        fail G-NOTIFICATION-KEYS "Enter did not expand the group"
    focused "$ARTIFACTS/a11y-kr-expanded.json" "Collapse" ||
        fail G-NOTIFICATION-KEYS "Enter left the keyboard focus outside the expanded group"
    xdotool key Escape
    kr_until 'any(.[]; .name == "Collapse" and .showing) | not' 5 "$ARTIFACTS/a11y-kr-collapsed.json" ||
        fail G-NOTIFICATION-KEYS "Escape did not collapse the expanded group"
    showing "$ARTIFACTS/a11y-kr-collapsed.json" "Previous month" ||
        fail G-NOTIFICATION-KEYS "Escape closed the date menu instead of collapsing the group"
    jq -e "any(.[]; ($kr_group) and .showing and .focused)" "$ARTIFACTS/a11y-kr-collapsed.json" >/dev/null ||
        fail G-NOTIFICATION-KEYS "Escape did not return the keyboard focus to the collapsed group"
    xdotool key Delete
    kr_until "any(.[]; ($kr_group) and .showing) | not" 5 "$ARTIFACTS/a11y-kr-group-deleted.json" ||
        fail G-NOTIFICATION-KEYS "Delete did not close the focused group"
    hidden "$ARTIFACTS/a11y-kr-group-deleted.json" "Group Proof Message" ||
        fail G-NOTIFICATION-KEYS "the group's messages stayed listed"
    xdotool key Escape
    kr_until 'any(.[]; .name == "Previous month" and .showing) | not' 5 "$ARTIFACTS/a11y-kr-list-closed.json" ||
        fail G-NOTIFICATION-KEYS "Escape did not close the date menu"
    kill "$kr_monitor" 2>/dev/null || true
    wait "$kr_monitor" 2>/dev/null || true
    pass G-NOTIFICATION-KEYS "Delete closes a focused banner (dismissed) and a focused list group; Tab from a focused banner reaches Close past the expand arrow and Return dismisses it; Escape expires a focused banner; Enter expands a group with focus inside, Escape collapses it back onto the group before the date menu closes"
}

# G-WINDOW-MENU-KEYS: the window menu is a PopupMenu, whose rows St's
# focus manager walks with Up and Down (st-focus-manager.c). $1 is the
# dump of the menu Alt+Space just opened.
keyboard_window_menu_proof() {
    kr_first="$(jq -r '[.[] | select(.showing and .focused)][0].name // empty' "$1")"
    [ -n "$kr_first" ] || fail G-WINDOW-MENU-KEYS "Alt+Space opened the window menu with no focused row"
    xdotool key Down
    sleep 0.6
    kr_dump "$ARTIFACTS/a11y-kr-wm-down.json" || fail G-WINDOW-MENU-KEYS "accessibility dump failed"
    kr_second="$(jq -r '[.[] | select(.showing and .focused)][0].name // empty' "$ARTIFACTS/a11y-kr-wm-down.json")"
    if [ -z "$kr_second" ] || [ "$kr_second" = "$kr_first" ]; then
        fail G-WINDOW-MENU-KEYS "Down did not move from '$kr_first' to the next row"
    fi
    xdotool key Up
    sleep 0.6
    kr_dump "$ARTIFACTS/a11y-kr-wm-up.json" || fail G-WINDOW-MENU-KEYS "accessibility dump failed"
    focused "$ARTIFACTS/a11y-kr-wm-up.json" "$kr_first" ||
        fail G-WINDOW-MENU-KEYS "Up did not return to '$kr_first'"
    pass G-WINDOW-MENU-KEYS "Down and Up walk the window menu's rows ('$kr_first', '$kr_second')"
}

# G-SCREENSHOT-CTRL-C: screenshot.js binds Ctrl+C to `activate`, as
# Enter and Space: the screenshot UI captures and closes.
keyboard_screenshot_proof() {
    kr_marker="$ARTIFACTS/kr-ctrl-c.marker"
    sleep 1.1 # GNOME filenames have one-second resolution.
    touch "$kr_marker"
    xdotool key Print
    cstate 'any(.layers[]; .namespace == "tuna-screenshot-ui")' "screenshot overlay mapped" ||
        fail G-SCREENSHOT-CTRL-C "Print did not map the screenshot UI"
    kr_until 'any(.[]; .name == "Capture" and .showing)' 10 "$ARTIFACTS/a11y-kr-shot.json" ||
        fail G-SCREENSHOT-CTRL-C "Print did not open the screenshot UI"
    xdotool key --clearmodifiers c
    sleep 0.5
    xdotool key ctrl+c
    kr_end=$(($(date +%s) + 15))
    until [ -n "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' -newer "$kr_marker" 2>/dev/null)" ] ||
        [ "$(date +%s)" -gt "$kr_end" ]; do sleep 0.3; done
    kr_shot="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' -newer "$kr_marker" 2>/dev/null | head -1)"
    [ -n "$kr_shot" ] || fail G-SCREENSHOT-CTRL-C "Ctrl+C saved nothing"
    kr_dims="$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$kr_shot")"
    [ "$kr_dims" = "$WIDTH,$HEIGHT" ] || fail G-SCREENSHOT-CTRL-C "the Ctrl+C capture is $kr_dims, not $WIDTH,$HEIGHT"
    cstate 'any(.layers[]; .namespace == "tuna-screenshot-ui") | not' "screenshot overlay gone" ||
        fail G-SCREENSHOT-CTRL-C "the screenshot UI stayed open after Ctrl+C"
    pass G-SCREENSHOT-CTRL-C "C picks Screen and Ctrl+C captures the whole screen, as screenshot.js binds them"
}

# G-CTRL-ALT-TAB: GNOME 51's CtrlAltTabPopup (ctrlAltTab.js on
# switcherPopup.js). With Ctrl+Alt held the chord lists the focus groups
# sorted as `_sortItems` sorts them, the second selected (the last going
# backward); the chord, Shift with it, Left and Right step; releasing Alt
# (the binding's primary modifier) moves the keyboard into the group;
# Escape closes and changes nothing. Read from the shell's AT-SPI tree:
# each group is a list item named for it, the selection marked selected.
KR_CAT_GROUPS='["Windows","Top Bar","Dash","Apps","Search"]'

# The popup's groups in dump $1, in order, comma-separated.
kr_cat_items() {
    jq -r --argjson g "$KR_CAT_GROUPS" \
        '[.[] | select(.role == "list item" and .showing and (.name as $n | $g | index($n)))] | map(.name) | join(",")' "$1"
}

# The selected group in dump $1.
kr_cat_selected() {
    jq -r --argjson g "$KR_CAT_GROUPS" \
        '[.[] | select(.role == "list item" and .showing and .selected and (.name as $n | $g | index($n)))] | first | .name // empty' "$1"
}

# Hold Ctrl+Alt and tap Tab ($1: shift+Tab for the backward chord).
kr_cat_hold() {
    xdotool keydown Control_L keydown Alt_L
    sleep 0.3
    xdotool key "${1:-Tab}"
}

kr_cat_release() {
    xdotool keyup Alt_L keyup Control_L
}

# Wait for the popup to list $1 with $2 selected ($3: dump name).
kr_cat_wait() {
    kr_end=$(($(date +%s) + 6))
    while :; do
        kr_dump "$ARTIFACTS/$3.json" || fail G-CTRL-ALT-TAB "accessibility dump failed ($3)"
        [ "$(kr_cat_items "$ARTIFACTS/$3.json")" = "$1" ] &&
            [ "$(kr_cat_selected "$ARTIFACTS/$3.json")" = "$2" ] && return 0
        [ "$(date +%s)" -lt "$kr_end" ] || break
        sleep 0.3
    done
    kr_cat_release
    fail G-CTRL-ALT-TAB "$3: the popup lists '$(kr_cat_items "$ARTIFACTS/$3.json")' with '$(kr_cat_selected "$ARTIFACTS/$3.json")' selected, not '$1' with '$2'"
}

# Wait for the popup to close ($1: dump name).
kr_cat_closed() {
    kr_until "[.[] | select(.role == \"list item\" and .showing and (.name as \$n | $KR_CAT_GROUPS | index(\$n)))] | length == 0" 5 \
        "$ARTIFACTS/$1.json" || fail G-CTRL-ALT-TAB "$1: the popup stayed open"
    cstate '.layers | any(.namespace == "tuna-ctrl-alt-tab") | not' "popup unmapped" 5 ||
        fail G-CTRL-ALT-TAB "$1: the popup's surface stayed mapped"
}

# The focused control in the window picker in dump $1.
kr_cat_picker_focus() {
    jq -r '[foreach .[] as $n (null; if $n.role == "frame" then $n.name else . end; [., $n])]
        | map(select(.[0] == "Window Previews") | .[1] | select(.focused)) | first | .name // empty' "$1"
}

# Wait until the picker's first preview, in the compositor's order (the
# chrome's `enter_keynav` focuses `focusable().first()`, as GNOME's
# TAB_FORWARD into the workspace does), holds the focus ($1: dump name).
# Other gates' windows may share the picker, so the focused preview is
# matched to `.previews[0]` by its centre relative to the probe's: the
# chrome surface is offset from the output by its allocation's origin.
# AT-SPI names a GtkButton "push button" or, on newer stacks, "button".
kr_cat_first_preview_focused() {
    kr_end=$(($(date +%s) + 10))
    while :; do
        kr_dump "$ARTIFACTS/$1.json" || return 1
        jq -e --slurpfile s "$CSTATE" '
            def c(r): [r[0] + r[2] / 2, r[1] + r[3] / 2];
            def near(a; b): (a - b) | fabs <= 2;
            $s[0].previews as $p
            | ($p | map(select(.app_id == "tuna-cat-probe")) | first) as $probe
            | [foreach .[] as $n (null; if $n.role == "frame" then $n.name else . end; [., $n])]
            | map(select(.[0] == "Window Previews") | .[1] | select((.role == "push button" or .role == "button") and .showing)) as $b
            | ($b | map(select(.name == "Ctrl Alt Tab Probe")) | first) as $q
            | ($b | map(select(.focused)) | first) as $f
            | ($p | length) > 0 and $probe != null and $q != null and $f != null
            and near(c($f.bounds)[0] - c($q.bounds)[0]; c($p[0].rect)[0] - c($probe.rect)[0])
            and near(c($f.bounds)[1] - c($q.bounds)[1]; c($p[0].rect)[1] - c($probe.rect)[1])' \
            "$ARTIFACTS/$1.json" >/dev/null 2>&1 && return 0
        [ "$(date +%s)" -lt "$kr_end" ] || return 1
        sleep 0.4
    done
}

# A focused control inside the frame named $2 in dump $1.
kr_focus_in() {
    jq -r --arg frame "$2" '[foreach .[] as $n (null; if $n.role == "frame" then $n.name else . end; [., $n])]
        | map(select(.[0] == $frame) | .[1] | select(.focused and .role != "frame"))
        | first | .name // empty' "$1"
}

keyboard_ctrl_alt_tab_proof() {
    WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_APP_ID=tuna-cat-probe "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
        "Ctrl Alt Tab Probe" "#1c71d8" >"$ARTIFACTS/kr-cat-window.log" 2>&1 &
    kr_cat_pid=$!
    cstate '.focused_app_id == "tuna-cat-probe"' "probe focused" 30 ||
        fail G-CTRL-ALT-TAB "the probe window never took the focus"
    sleep 1

    # Outside the overview: Windows, then the Top Bar, which is selected.
    kr_cat_hold
    kr_cat_wait "Windows,Top Bar" "Top Bar" a11y-cat-session
    cstate '.layers | any(.namespace == "tuna-ctrl-alt-tab")' "popup mapped" 5 ||
        { kr_cat_release; fail G-CTRL-ALT-TAB "the popup's surface never mapped"; }
    sleep 0.4
    scrot "$ARTIFACTS/ctrl-alt-tab-session.png" >/dev/null
    xdotool key Tab
    kr_cat_wait "Windows,Top Bar" "Windows" a11y-cat-tab
    xdotool key shift+Tab
    kr_cat_wait "Windows,Top Bar" "Top Bar" a11y-cat-shift-tab
    xdotool key Right
    kr_cat_wait "Windows,Top Bar" "Windows" a11y-cat-right
    xdotool key Left
    kr_cat_wait "Windows,Top Bar" "Top Bar" a11y-cat-left
    # Releasing Alt focuses the Top Bar's first control.
    kr_cat_release
    kr_cat_closed a11y-cat-released
    kr_until 'any(.[]; .name == "Activities" and .focused)' 5 "$ARTIFACTS/a11y-cat-topbar.json" ||
        fail G-CTRL-ALT-TAB "releasing Alt on Top Bar did not focus Activities"
    xdotool key Escape
    sleep 1

    # Windows: the focused window keeps the keyboard; the bar does not.
    kr_cat_hold
    kr_cat_wait "Windows,Top Bar" "Top Bar" a11y-cat-session2
    xdotool key Tab
    kr_cat_wait "Windows,Top Bar" "Windows" a11y-cat-windows
    kr_cat_release
    kr_cat_closed a11y-cat-windows-closed
    jq -e 'any(.[]; .name == "Activities" and .focused) | not' "$ARTIFACTS/a11y-cat-windows-closed.json" >/dev/null ||
        fail G-CTRL-ALT-TAB "choosing Windows focused the top bar"
    cstate '.focused_app_id == "tuna-cat-probe"' "probe still focused" 5 ||
        fail G-CTRL-ALT-TAB "choosing Windows did not leave the keyboard on the focused window"
    # Session chords run again: the bar does not hold the keyboard.
    xdotool key super+v
    kr_until 'any(.[]; .name == "Previous month" and .showing)' 5 "$ARTIFACTS/a11y-cat-chords.json" ||
        fail G-CTRL-ALT-TAB "Super+V did not open the date menu after Windows was chosen"
    xdotool key Escape
    sleep 1

    # Escape closes the popup and changes nothing.
    kr_cat_hold
    kr_cat_wait "Windows,Top Bar" "Top Bar" a11y-cat-escape-open
    xdotool key Escape
    kr_cat_closed a11y-cat-escaped
    kr_cat_release
    sleep 0.5
    kr_dump "$ARTIFACTS/a11y-cat-escaped-after.json" || fail G-CTRL-ALT-TAB "accessibility dump failed"
    jq -e 'any(.[]; .name == "Activities" and .focused) | not' "$ARTIFACTS/a11y-cat-escaped-after.json" >/dev/null ||
        fail G-CTRL-ALT-TAB "Escape in the popup still focused the top bar"
    cstate '.focused_app_id == "tuna-cat-probe"' "probe focused after Escape" 5 ||
        fail G-CTRL-ALT-TAB "Escape in the popup moved the keyboard off the focused window"

    # A quick backward press: the last group, the Top Bar, from its first
    # control (`focusGroup` navigates TAB_FORWARD).
    xdotool key ctrl+alt+shift+Tab
    kr_until 'any(.[]; .name == "Activities" and .focused)' 5 "$ARTIFACTS/a11y-cat-quick-back.json" ||
        fail G-CTRL-ALT-TAB "a quick Ctrl+Alt+Shift+Tab did not focus Activities"
    xdotool key Escape
    sleep 1

    # The overview: the Top Bar, then the Dash, Apps and Windows at the
    # controls' left edge in the order they register, then Search, whose
    # entry is centred. The Dash is selected.
    xdotool key super
    cstate '.overview_open' "overview" || fail G-CTRL-ALT-TAB "Super did not open the overview"
    sleep 1.5
    kr_cat_hold
    kr_cat_wait "Top Bar,Dash,Apps,Windows,Search" "Dash" a11y-cat-overview
    sleep 0.4
    scrot "$ARTIFACTS/ctrl-alt-tab-overview.png" >/dev/null
    kr_cat_release
    kr_cat_closed a11y-cat-dash-closed
    kr_until "[foreach .[] as \$n (null; if \$n.role == \"frame\" then \$n.name else . end; [., \$n])] | any(.[0] == \"Dash\" and .[1].focused and .[1].role != \"frame\")" 5 \
        "$ARTIFACTS/a11y-cat-dash.json" ||
        fail G-CTRL-ALT-TAB "releasing on Dash did not focus a dash item"
    cstate '.overview_open' "overview kept" 2 || fail G-CTRL-ALT-TAB "choosing the Dash closed the overview"

    # Quick backward press: Search, the last group.
    xdotool key ctrl+alt+shift+Tab
    kr_until 'any(.[]; .name == "Search" and .focused and .role != "frame")' 5 "$ARTIFACTS/a11y-cat-search.json" ||
        fail G-CTRL-ALT-TAB "a quick Ctrl+Alt+Shift+Tab in the overview did not focus the search entry"

    # Apps: the app grid, its first icon focused.
    kr_cat_hold
    kr_cat_wait "Top Bar,Dash,Apps,Windows,Search" "Dash" a11y-cat-apps-open
    xdotool key Tab
    kr_cat_wait "Top Bar,Dash,Apps,Windows,Search" "Apps" a11y-cat-apps-selected
    kr_cat_release
    kr_cat_closed a11y-cat-apps-closed
    cstate '.overview_open and .overview_app_grid' "app grid" 5 ||
        fail G-CTRL-ALT-TAB "choosing Apps did not show the app grid"
    kr_until "[foreach .[] as \$n (null; if \$n.role == \"frame\" then \$n.name else . end; [., \$n])] | any(.[0] == \"App Grid\" and .[1].focused and .[1].role != \"frame\")" 5 \
        "$ARTIFACTS/a11y-cat-apps.json" ||
        fail G-CTRL-ALT-TAB "choosing Apps did not focus an app grid icon"

    # Windows: the window picker, its first preview focused.
    kr_cat_hold
    kr_cat_wait "Top Bar,Dash,Apps,Windows,Search" "Dash" a11y-cat-picker-open
    xdotool key Tab
    xdotool key Tab
    kr_cat_wait "Top Bar,Dash,Apps,Windows,Search" "Windows" a11y-cat-picker-selected
    kr_cat_release
    kr_cat_closed a11y-cat-picker-closed
    cstate '.overview_open and (.overview_app_grid | not)' "window picker" 5 ||
        fail G-CTRL-ALT-TAB "choosing Windows did not leave the app grid for the window picker"
    kr_cat_first_preview_focused a11y-cat-picker ||
        fail G-CTRL-ALT-TAB "choosing Windows focused '$(kr_cat_picker_focus "$ARTIFACTS/a11y-cat-picker.json")', not the picker's first preview ($(jq -r '.previews[0].app_id // "none"' "$CSTATE"))"

    # Top Bar from the overview: Left from the Dash.
    kr_cat_hold
    kr_cat_wait "Top Bar,Dash,Apps,Windows,Search" "Dash" a11y-cat-bar-open
    xdotool key Left
    kr_cat_wait "Top Bar,Dash,Apps,Windows,Search" "Top Bar" a11y-cat-bar-selected
    kr_cat_release
    kr_cat_closed a11y-cat-bar-closed
    kr_until 'any(.[]; .name == "Activities" and .focused)' 5 "$ARTIFACTS/a11y-cat-bar.json" ||
        fail G-CTRL-ALT-TAB "choosing the Top Bar in the overview did not focus Activities"
    cstate '.overview_open' "overview kept" 2 || fail G-CTRL-ALT-TAB "choosing the Top Bar closed the overview"
    xdotool key Escape
    sleep 0.8
    xdotool key Escape
    cstate '.overview_open | not' "overview closed" 5 ||
        { xdotool key Escape; cstate '.overview_open | not' "overview closed" 5 || fail G-CTRL-ALT-TAB "the overview stayed open"; }
    kill "$kr_cat_pid" 2>/dev/null || true
    wait "$kr_cat_pid" 2>/dev/null || true
    cstate '.windows | any(.app_id == "tuna-cat-probe") | not' "probe closed" 10 ||
        fail G-CTRL-ALT-TAB "the probe window never closed"
    pass G-CTRL-ALT-TAB "held Ctrl+Alt+Tab lists 'Windows,Top Bar' (overview: 'Top Bar,Dash,Apps,Windows,Search') with the second selected; Tab, Shift+Tab, Left and Right step; releasing Alt focuses the group (Activities, the focused window, a dash item, an app icon, the picker's first window preview), a quick backward press the last (Top Bar, Search), and Escape changes nothing"
}

# G-APP-GRID-HOME-END: GNOME's AppDisplay binds Home and End to its first
# and last page (appDisplay.js `first`/`last` binding-pool closures,
# goToPage); the focused icon keeps the key focus. Forty more apps give
# the grid more than one page. Real keys: Super+A, Tab from the entry
# focuses the first icon, End turns to the last page, Home back to the
# first, Up from that icon's row returns to the entry.
keyboard_grid_home_end_proof() {
    for kr_n in $(seq -w 1 40); do
        printf '[Desktop Entry]\nName=Tuna Home End %s\nExec=true\nType=Application\n' "$kr_n" \
            >"$XDG_DATA_HOME/applications/tuna-home-end-$kr_n.desktop"
    done
    sleep 1.5
    kr_grid_focus=$(
        cat <<'JQ'
[foreach .[] as $n (null; if $n.role == "frame" then $n.name else . end; [., $n])] | any(.[0] == "App Grid" and .[1].focused and .[1].role != "frame")
JQ
    )
    kr_first_page='(any(.[]; .showing and .name == "Previous Page") | not) and any(.[]; .showing and .name == "Next Page")'
    kr_last_page='any(.[]; .showing and .name == "Previous Page") and (any(.[]; .showing and .name == "Next Page") | not)'
    xdotool key super+a
    cstate '.overview_open and .overview_app_grid' "app grid" || fail G-APP-GRID-HOME-END "Super+A did not show the app grid"
    kr_until "$kr_first_page" 5 "$ARTIFACTS/a11y-kr-grid-pages.json" ||
        fail G-APP-GRID-HOME-END "the grid did not open on its first of several pages"
    xdotool key Tab
    kr_until "($kr_grid_focus) and ($kr_first_page)" 5 "$ARTIFACTS/a11y-kr-grid-tab.json" ||
        fail G-APP-GRID-HOME-END "Tab from the entry did not focus an app icon"
    kr_icon="$(jq -r '[.[] | select(.focused and .showing and .role != "frame")] | first | .name // empty' "$ARTIFACTS/a11y-kr-grid-tab.json")"
    xdotool key End
    kr_until "$kr_last_page" 5 "$ARTIFACTS/a11y-kr-grid-end.json" ||
        fail G-APP-GRID-HOME-END "End did not turn the grid to its last page"
    sleep 0.5
    kr_dump "$ARTIFACTS/a11y-kr-grid-end.json" || fail G-APP-GRID-HOME-END "accessibility dump failed"
    focused "$ARTIFACTS/a11y-kr-grid-end.json" "$kr_icon" ||
        fail G-APP-GRID-HOME-END "End moved the key focus off '$kr_icon'"
    scrot "$ARTIFACTS/kr-grid-end.png" >/dev/null
    xdotool key Home
    kr_until "$kr_first_page" 5 "$ARTIFACTS/a11y-kr-grid-home.json" ||
        fail G-APP-GRID-HOME-END "Home did not turn the grid to its first page"
    sleep 0.5
    kr_dump "$ARTIFACTS/a11y-kr-grid-home.json" || fail G-APP-GRID-HOME-END "accessibility dump failed"
    focused "$ARTIFACTS/a11y-kr-grid-home.json" "$kr_icon" ||
        fail G-APP-GRID-HOME-END "Home moved the key focus off '$kr_icon'"
    xdotool key Up
    kr_until 'any(.[]; .name == "Search" and .focused and .role != "frame")' 5 "$ARTIFACTS/a11y-kr-grid-back.json" ||
        fail G-APP-GRID-HOME-END "Up from the first row did not return to the search entry"
    xdotool key Escape
    cstate '.overview_open | not' "overview closed" 5 ||
        { xdotool key Escape; cstate '.overview_open | not' "overview closed" 5 || fail G-APP-GRID-HOME-END "the overview stayed open"; }
    rm -f "$XDG_DATA_HOME"/applications/tuna-home-end-*.desktop
    sleep 1
    pass G-APP-GRID-HOME-END "with '$kr_icon' focused, End turns the grid to its last page and Home to its first, the icon keeping the key focus (appDisplay.js)"
}
