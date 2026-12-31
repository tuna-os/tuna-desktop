# Sourced by tuna-gtk-shell-proof, in place, as part 1 of 4 of the
# full proof: from the privacy portal, panel and date menu through the windows,
# overview, app grid, notifications and quick-settings gates, then the GL
# window, X11, settings, cursor, keyboard-accessibility and animation gates.
# Not a standalone script: it runs in the parent script's shell, with
# its variables, functions and traps. `--shard N` sources part N alone
# (after shard_enter_N); the full run sources all four in order.
set --
[ "$INSTALLED_PACKAGE" != 1 ] || set -- --installed
# Read by scripts/lib/tuna-a11y-focus-proof.sh's shell_stable_gate.
export QS_RESTART_FROM=""
export QS_RESTART_TO=""
"$PY" "$ROOT/scripts/lib/gtk-privacy-portal-proof.py" --root "$ROOT" \
    --output "$ARTIFACTS/privacy-portal" --expected-shell "$privacy_expected_shell" "$@" ||
    fail G-PRIVACY-PORTAL "actual GTK publisher/real portal camera gate failed"
pass G-PRIVACY-PORTAL "GTK owns Lockdown; real portal denies camera and readmits requests on restore (no hardware qualification)"
# Return this owned startup fixture to the schema default for later stages.
tuna_gsettings_reset org.gnome.desktop.privacy disable-camera

panel_strip_gate
# The comparison slice runs old binaries that predate the transitions.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    tsettled startup 0 0 || fail G-STARTUP-REVEAL "the startup cover did not fade out and settle"
    pass G-STARTUP-REVEAL "the desktop fades in from GNOME's startup cover, then nothing animates"
fi
panel_controls_gate

# GNOME Settings uses escaped GFile URIs. Observe actual compositor pixels,
# including a literal %20 filename whose double-decoded neighbour is red.
wallpaper_before_uri=$(gsettings get org.gnome.desktop.background picture-uri)
wallpaper_before_dark=$(gsettings get org.gnome.desktop.background picture-uri-dark)
wallpaper_before_options=$(gsettings get org.gnome.desktop.background picture-options)
wallpaper_fixture="$ARTIFACTS/wallpaper café %20.png"
wallpaper_decoy="$ARTIFACTS/wallpaper café  .png"
ffmpeg -loglevel error -y -f lavfi -i color=c=0x0000ff:s=64x64 -frames:v 1 -threads 1 "$wallpaper_fixture"
ffmpeg -loglevel error -y -f lavfi -i color=c=0xff0000:s=64x64 -frames:v 1 -threads 1 "$wallpaper_decoy"
wallpaper_uri=$("$PY" -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve().as_uri())' "$wallpaper_fixture")
printf '%s\n' "$wallpaper_uri" > "$ARTIFACTS/wallpaper-file-uri.txt"
tuna_gsettings_set org.gnome.desktop.background picture-options zoom
tuna_gsettings_set org.gnome.desktop.background picture-uri "$wallpaper_uri"
tuna_gsettings_set org.gnome.desktop.background picture-uri-dark "$wallpaper_uri"
end=$(($(date +%s) + 15))
while :; do
    scrot -o "$ARTIFACTS/01b-wallpaper-file-uri.png" >/dev/null
    rgb=$(px "$ARTIFACTS/01b-wallpaper-file-uri.png" 10 $((HEIGHT - 10)))
    # px emits exactly three decimal RGB fields; split them intentionally.
    # shellcheck disable=SC2086
    set -- $rgb
    if [ "${1:-255}" -lt 20 ] && [ "${2:-255}" -lt 20 ] && [ "${3:-0}" -gt 220 ]; then break; fi
    [ "$(date +%s)" -ge "$end" ] && fail G-WALLPAPER-URI "escaped filename did not paint blue (double-decode decoy is red): $rgb"
    sleep 0.3
done
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    # GNOME's background swap keeps both pictures while the old one fades
    # out over 1000 ms, then nothing animates; with animations off it is
    # instant. Red is the decoy's colour; it must replace the blue.
    wait_wallpaper_rgb() {
        want=$1
        end=$(($(date +%s) + 15))
        while :; do
            scrot -o "$ARTIFACTS/01c-wallpaper-crossfade.png" >/dev/null
            # shellcheck disable=SC2046 # three RGB channels
            set -- $(px "$ARTIFACTS/01c-wallpaper-crossfade.png" 10 $((HEIGHT - 10)))
            case "$want" in
                red) [ "${1:-0}" -gt 220 ] && [ "${3:-255}" -lt 20 ] && return 0 ;;
                blue) [ "${1:-255}" -lt 20 ] && [ "${3:-0}" -gt 220 ] && return 0 ;;
            esac
            [ "$(date +%s)" -ge "$end" ] && return 1
            sleep 0.3
        done
    }
    decoy_uri=$("$PY" -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve().as_uri())' "$wallpaper_decoy")
    fade_started=$(tval wallpaper_crossfade started)
    fade_frames=$(tval wallpaper_crossfade animated_frames)
    anim_clock 0
    cstate '.animation_clock_manual' "frozen wallpaper clock" ||
        fail G-WALLPAPER-CROSSFADE "the clock file did not freeze animation time"
    tuna_gsettings_set org.gnome.desktop.background picture-uri "$decoy_uri"
    tuna_gsettings_set org.gnome.desktop.background picture-uri-dark "$decoy_uri"
    cstate ".transitions.wallpaper_crossfade.started > $fade_started and .transitions.wallpaper_crossfade.active" "crossfade began" ||
        fail G-WALLPAPER-CROSSFADE "the new background did not start a crossfade"
    tvalue wallpaper_crossfade 1 || fail G-WALLPAPER-CROSSFADE "the old picture was not fully shown at the start"
    anim_clock 500
    tvalue wallpaper_crossfade 0.25 || fail G-WALLPAPER-CROSSFADE "the old picture was not at ease-out-quad 25% 500 ms in"
    scrot -o "$ARTIFACTS/01d-wallpaper-crossfade-500ms.png" >/dev/null
    anim_clock 1000
    tsettled wallpaper_crossfade "$fade_started" "$fade_frames" ||
        fail G-WALLPAPER-CROSSFADE "the new background did not crossfade and settle"
    real_clock || fail G-WALLPAPER-CROSSFADE "removing the clock file did not resume real time"
    wait_wallpaper_rgb red || fail G-WALLPAPER-CROSSFADE "the crossfade did not end on the new picture"
    tuna_gsettings_set org.gnome.desktop.interface enable-animations false
    cstate '(.animations_enabled | not)' "still wallpaper" ||
        fail G-WALLPAPER-CROSSFADE "enable-animations false did not reach the compositor"
    fade_started=$(tval wallpaper_crossfade started)
    fade_frames=$(tval wallpaper_crossfade animated_frames)
    tuna_gsettings_set org.gnome.desktop.background picture-uri "$wallpaper_uri"
    tuna_gsettings_set org.gnome.desktop.background picture-uri-dark "$wallpaper_uri"
    tsettled wallpaper_crossfade "$fade_started" "$fade_frames" same ||
        fail G-WALLPAPER-CROSSFADE "with animations off the swap was not instant"
    wait_wallpaper_rgb blue || fail G-WALLPAPER-CROSSFADE "the instant swap did not show the new picture"
    tuna_gsettings_set org.gnome.desktop.interface enable-animations true
    cstate '.animations_enabled' "wallpaper motion restored" ||
        fail G-WALLPAPER-CROSSFADE "enable-animations true did not reach the compositor"
    pass G-WALLPAPER-CROSSFADE "a new background crossfades over the old one, then nothing animates; instant with animations off"
fi
tuna_gsettings_set org.gnome.desktop.background picture-uri "$wallpaper_before_uri"
tuna_gsettings_set org.gnome.desktop.background picture-uri-dark "$wallpaper_before_dark"
tuna_gsettings_set org.gnome.desktop.background picture-options "$wallpaper_before_options"
sleep 1
pass G-WALLPAPER-URI "spaces, Unicode and literal percent escapes identify the actual selected wallpaper pixels"

if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    gnome_xml_wallpaper_gate
    wallpaper_colors_gate
fi

# The comparison slice runs old binaries that publish no damage bounds.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    clock_damage_proof
fi

# A popover counts as open only when its contents are showing in the
# accessible tree: a pixel diff passes on a mere hover highlight.

calendar_proof

# World clocks and weather (P-PN-04). The comparison slice runs old
# binaries that predate the cards.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    datemenu_proof
fi

xdotool key Escape
sleep 1
# The bar's menus over the overview (#1616) and every toggle dimmed
# under an open quick-settings menu (#1615); the comparison slice's old
# binaries predate both.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    datemenu_over_overview_proof
    qs_dim_all_gate
fi

xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
sleep 2
scrot "$ARTIFACTS/03-quick-settings.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs.json" 20 ||
    fail G-QS-OPEN "accessibility dump failed"
showing "$ARTIFACTS/a11y-qs.json" "Dark Style" ||
    fail G-QS-OPEN "quick settings contents not showing"
pass G-QS-OPEN "system indicators open quick settings"

# Editable Quick Settings is opt-in (tuna-qs-edit-proof.sh). The shell stays
# the original one: G-TRAY below checks its identity (qs_editor_restart_proof
# restarts).
# The saved layout, background colours, accent and icon theme across one
# deliberate shell restart, which shell_stable_gate admits by its log range.
qs_editor_restart_proof() {
    tuna_gsettings_set org.tuna.shell.quick-settings editable true
    tuna_gsettings_set org.tuna.shell.quick-settings hidden "['wifi']"
    tuna_gsettings_set org.tuna.shell.quick-settings layout "['dark-style', 'night-light']"
    QS_RESTART_FROM="$(wc -c <"$LOG")"
    old_shell="$(a11y_shell_pid)" || fail G-QS-EDIT-RESTART "expected exactly one owned shell"
    wallpaper_colors_restart_prepare
    kill -TERM "$old_shell"
    end=$(($(date +%s) + 20))
    while :; do
        new_shell="$(a11y_shell_pid || true)"
        [ -n "$new_shell" ] && [ "$new_shell" != "$old_shell" ] && break
        [ "$(date +%s)" -le "$end" ] || fail G-QS-EDIT-RESTART "the supervisor did not restart the shell"
        sleep 0.2
    done
    cstate '.layers | any(.namespace == "tuna-panel")' "panel after the Quick Settings restart" 20 ||
        fail G-QS-EDIT-RESTART "the restarted shell did not map its panel"
    QS_RESTART_TO="$(wc -c <"$LOG")"
    wallpaper_colors_restart_check
    icon_theme_restart_check
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
    # Wired showing means the network tiles have loaded: only then does a
    # missing Wi-Fi toggle mean it is hidden.
    end=$(($(date +%s) + 20))
    while :; do
        if qs_dump a11y-qs-after-restart.json &&
            qs_toggle_showing "$ARTIFACTS/a11y-qs-after-restart.json" "Wired"; then
            break
        fi
        [ "$(date +%s)" -le "$end" ] ||
            fail G-QS-EDIT-RESTART "the restarted shell's Quick Settings never showed Wired"
        sleep 0.5
    done
    if qs_toggle_showing "$ARTIFACTS/a11y-qs-after-restart.json" "Wi-Fi"; then
        fail G-QS-EDIT-RESTART "the hidden Wi-Fi toggle returned after the shell restart"
    fi
    qs_dark_before_night "$ARTIFACTS/a11y-qs-after-restart.json" ||
        fail G-QS-EDIT-RESTART "the reordered layout did not return after the shell restart"
    qs_tray_shows "$ARTIFACTS/a11y-qs-after-restart.json" "Wi-Fi" ||
        fail G-QS-EDIT-RESTART "the hidden tray did not list Wi-Fi after the restart"
    qs_editor_reset
    xdotool key Escape
    sleep 1
    pass G-QS-EDIT-RESTART "the saved Quick Settings order and hidden toggle survive a shell restart, in the grid and the hidden tray"
}
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    qs_editor_proof
fi
# A desktop has no battery. Hotplug and live UPower/settings changes must
# update both the panel and quick settings' battery pill (GNOME 51
# PowerToggle: the percentage alone; the state and time left follow it in
# the panel battery's name) without reopening the menu.
# The comparison slice runs old binaries that predate the pill.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    battery_set() {
        gdbus call --system --dest org.freedesktop.UPower \
            --object-path /org/freedesktop/UPower/devices/DisplayDevice \
            --method org.freedesktop.DBus.Properties.Set \
            org.freedesktop.UPower.Device "$1" "$2" >/dev/null
    }
    battery_dump() {
        sleep 1
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-battery.json" 20
    }
    # battery_pill FILE TITLE DETAILS: the showing pill named by the
    # percentage alone, and the panel battery named "TITLE · DETAILS".
    battery_pill() {
        button_showing "$1" "$2" && showing "$1" "$2 · $3"
    }
    # The panel's percentage label.
    battery_label_showing() {
        jq -e --arg n "$2" 'any(.[]; .name == $n and .showing and .role == "label")' "$1" >/dev/null
    }
    if button_showing "$ARTIFACTS/a11y-qs.json" '37%'; then
        fail G-BATTERY "battery is visible on a desktop without one"
    fi
    tuna_gsettings_set org.gnome.desktop.interface show-battery-percentage false
    battery_set IsPresent '<true>'
    battery_dump
    battery_pill "$ARTIFACTS/a11y-battery.json" '37%' '1 hour 30 minutes remaining' ||
        fail G-BATTERY "UPower discharging battery pill missing"
    scrot "$ARTIFACTS/03-quick-settings-battery.png" >/dev/null
    if jq -e 'any(.[]; .showing and .role == "label" and (.name | test("% · ")))' "$ARTIFACTS/a11y-battery.json" >/dev/null; then
        fail G-BATTERY "the old status line is still showing"
    fi
    if battery_label_showing "$ARTIFACTS/a11y-battery.json" '37%'; then
        fail G-BATTERY "panel percentage ignored disabled setting"
    fi
    tuna_gsettings_set org.gnome.desktop.interface show-battery-percentage true
    battery_dump
    battery_label_showing "$ARTIFACTS/a11y-battery.json" '37%' || fail G-BATTERY "percentage setting did not update live"
    battery_set State '<uint32 1>'
    battery_set Percentage '<82.0>'
    battery_dump
    battery_label_showing "$ARTIFACTS/a11y-battery.json" '82%' || fail G-BATTERY "panel level did not update live"
    battery_pill "$ARTIFACTS/a11y-battery.json" '82%' '30 minutes until fully charged' ||
        fail G-BATTERY "charging time did not update live"
    # A charge threshold holding the battery (an IdeaPad's conservation
    # mode): plugged in but not charging, never "Charging".
    battery_set ChargeThresholdEnabled '<true>'
    battery_set State '<uint32 5>'
    battery_set Percentage '<60.0>'
    battery_dump
    battery_pill "$ARTIFACTS/a11y-battery.json" '60%' 'Not charging' ||
        fail G-BATTERY "a held charge did not read Not charging"
    battery_set ChargeThresholdEnabled '<false>'
    battery_set State '<uint32 2>'
    battery_set Percentage '<37.0>'
    tuna_gsettings_set org.gnome.desktop.interface show-battery-percentage false
    battery_set IsPresent '<false>'
    battery_dump
    if button_showing "$ARTIFACTS/a11y-battery.json" '60%' || button_showing "$ARTIFACTS/a11y-battery.json" '37%'; then
        fail G-BATTERY "removed battery stayed visible"
    fi
    pass G-BATTERY "UPower hotplug, charging/discharging/held charge and percentage setting update live"
fi

for label in "Wired" "Dark Style" "Do Not Disturb" "Volume"; do
    showing "$ARTIFACTS/a11y-qs.json" "$label" ||
        fail A11Y-QS "no showing accessible control named '$label'"
done
# The comparison slice runs old binaries that predate GNOME's name.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    button_showing "$ARTIFACTS/a11y-qs.json" "Lock Screen" ||
        fail A11Y-QS "no showing button named 'Lock Screen'"
fi
pass A11Y-QS "quick-settings toggles, slider, and lock exposed"

xdotool key Escape
sleep 1

# Tray (P-TR-01): an item registers, shows with its tooltip, its
# menu fires, and its row leaves the panel when it exits.
TRAY_MARKER="$ARTIFACTS/tray-marker"
rm -f "$TRAY_MARKER"
# G-TRAY-OFF: with the tray switched off (GNOME 51's default) a registered
# item is not drawn; switching it on shows it (G-TRAY below). The
# comparison slice skips this gate: its old binaries predate the tray
# switch and always draw the tray, as with the tray gates below. The
# slice still runs G-TRAY, which the old binaries pass.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    tuna_gsettings_set org.tuna.shell.tray enabled false
fi
"$PY" "$ROOT/scripts/lib/tuna-tray-item-stub.py" "$TRAY_MARKER" >"$ARTIFACTS/tray.log" 2>&1 &
TRAY_PID=$!
for _ in $(seq 1 30); do grep -q registered "$ARTIFACTS/tray.log" 2>/dev/null && break; sleep 0.5; done
sleep 2
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-tray-off.json" 20 >/dev/null 2>&1
    if showing "$ARTIFACTS/a11y-tray-off.json" "Tuna Desktop Tray Probe"; then
        kill "$TRAY_PID" 2>/dev/null || true
        tuna_gsettings_set org.tuna.shell.tray enabled true
        fail G-TRAY-OFF "a registered item showed with the tray switched off"
    fi
    pass G-TRAY-OFF "with org.tuna.shell.tray off (GNOME 51's default) a registered item is not drawn"
fi
tuna_gsettings_set org.tuna.shell.tray enabled true
for _ in $(seq 1 20); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-tray.json" 20 >/dev/null 2>&1
    showing "$ARTIFACTS/a11y-tray.json" "Tuna Desktop Tray Probe" && break
    sleep 0.5
done
showing "$ARTIFACTS/a11y-tray.json" "Tuna Desktop Tray Probe" ||
    fail G-TRAY "the registered item never showed in the panel"
jq -e --arg n "Tuna Desktop Tray Probe" \
    'any(.[]; .name == $n and .showing and ((.description // "") | contains("Tray probe tip")))' \
    "$ARTIFACTS/a11y-tray.json" >/dev/null ||
    fail G-TRAY "the item showed without its tooltip"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-tray-menu.json" 20 \
    --press "Tuna Desktop Tray Probe" || fail G-TRAY "could not open the item"
scrot "$ARTIFACTS/03b-tray-menu.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-tray-fire.json" 20 \
    --press "Open Probe" || fail G-TRAY "the item's menu row never showed"
end=$(($(date +%s) + 10))
until [ -s "$TRAY_MARKER" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q "^clicked 1" "$TRAY_MARKER" 2>/dev/null || fail G-TRAY "the menu row never reached the item"
kill "$TRAY_PID" 2>/dev/null || true
# Up to 30 fresh owner-bound observations 0.5 s apart; an AT-SPI child
# vanishing inside the departing item's subtree is a retry, not a refusal.
if "$PY" "$ROOT/scripts/lib/tuna_tray_absence.py" "$ARTIFACTS/privacy-portal/receipt.json" \
    "$ARTIFACTS/a11y-tray-gone.json" "$ROOT/scripts/lib/tuna-a11y-dump.py"; then
    :
else
    tray_observation=$?
    [ "$tray_observation" = 2 ] || fail G-TRAY "fresh owner-bound tray absence observation failed"
    fail G-TRAY "the item stayed in the panel after it exited"
fi
pass G-TRAY "an AppIndicator item shows with its tooltip, fires its menu, and leaves on exit"
xdotool key Escape
sleep 1

extensions_gate
extension_crash_guard_gate
# The installed run keeps its original shell for G-INSTALLED-STABLE.
if [ "$INSTALLED_PACKAGE" = 0 ] && [ "$GRID_CANCEL_ONLY" != 1 ]; then
    qs_editor_restart_proof
fi
valent_gate
command_menu_gate
tailscale_gate
budslink_gate
power_status_gate
decoration_gate
system_status_gate
extension_search_gate

# The comparison slice runs old binaries that predate these tray gates.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    tray_pointer_gate
    tray_ayatana_gate
fi

# Reserving an X11 display must not launch a compatibility process. The
# panel/calendar are already real native Wayland clients at this point.
if command -v Xwayland >/dev/null 2>&1; then
    cstate '.x11_display != null and (.x11_ready | not)' "reserved X11 sockets" 10 ||
        fail G-X11-DEMAND "native startup did not reserve an idle display"
    if pgrep -P "$COMPOSITOR_PID" -x Xwayland >/dev/null; then
        fail G-X11-DEMAND "native startup spawned XWayland"
    fi
    if command -v ibus-daemon >/dev/null 2>&1; then
        pgrep -P "$COMPOSITOR_PID" -f '(^|/)tuna-ibus-bridge( |$)' >/dev/null ||
            fail G-X11-DEMAND "native IBus bridge is not running"
        if pgrep -P "$COMPOSITOR_PID" -x ibus-x11 >/dev/null; then
            fail G-X11-DEMAND "XIM connected before an application needed X11"
        fi
    fi
    # The frames client is an X11 client too: none before the first window,
    # not even its launcher.
    if pgrep -P "$COMPOSITOR_PID" -x "tuna-x11-frames|${X11F_LAUNCH##*/}" >/dev/null; then
        fail G-X11-DEMAND "the X11 frames client started before an application needed X11"
    fi
    pass G-X11-DEMAND "native GTK and IBus startup advertise sockets without an XWayland, XIM or frames-client process"
fi
windows_overview_gates

# Aim the real menu button through its live accessibility bounds: a fixed
# rect offset misses when the session maximizes the window and the header
# layout puts the button elsewhere.
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-test-beta "$ARTIFACTS/a11y-beta-menu.json" 20 ||
    fail G-APP-POPOVER "test window never registered on the accessibility bus"
beta_origin="$(jq -r '.windows[] | select(.app_id == "tuna-test-beta") | .rect | "\(.[0]) \(.[1])"' "$CSTATE")"
if [ -z "$beta_origin" ] || [ "$beta_origin" = "null null" ]; then
    fail G-APP-POPOVER "beta window rect went missing"
fi
menu="$(jq -er --argjson ox "${beta_origin%% *}" --argjson oy "${beta_origin##* }" '[.[] | select(.showing and .name == "Main Menu" and ((.bounds[2] // 0) > 0) and ((.bounds[3] // 0) > 0))][0].bounds | "\((.[0] + $ox + .[2] / 2) | floor) \(.[1] + $oy + .[3] / 2 | floor)"' "$ARTIFACTS/a11y-beta-menu.json")" ||
    fail G-APP-POPOVER "menu button has no showing accessibility bounds"
# shellcheck disable=SC2086
xdotool mousemove --window "$WID" $menu click 1
sleep 2
scrot "$ARTIFACTS/07-app-popover.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-test-beta "$ARTIFACTS/a11y-beta.json" 20 ||
    fail G-APP-POPOVER "test window never registered on the accessibility bus"
showing "$ARTIFACTS/a11y-beta.json" "Popover content" ||
    fail G-APP-POPOVER "app menu popover did not open (xdg popup)"
pass G-APP-POPOVER "an app's menu popover opens (xdg popup, #88)"


xdotool key Escape
sleep 1
# Header-bar drag: GTK sends xdg_toplevel.move, the compositor owns the
# pointer until release (#58).
read -r bx by <<EOF2
$(jq -r '.windows[] | select(.app_id == "tuna-test-beta") | .rect | "\(.[0]) \(.[1])"' "$CSTATE")
EOF2
xdotool mousemove --window "$WID" $((bx + 120)) $((by + 20))
xdotool mousedown 1
for step in 1 2 3 4 5 6; do
    xdotool mousemove --window "$WID" $((bx + 120 + step * 25)) $((by + 20 + step * 10))
    sleep 0.1
done
xdotool mouseup 1
# GTK requests the move after its drag threshold. The compositor uses
# the initiating press coordinates; retain the strict distance bounds
# while checking the real asynchronous client and pointer journey.
# A bounded intermediate displacement can pass while later motions are still
# queued. Observe the last pointer endpoint too before deriving the next
# header target from this snapshot; otherwise that target can land on Gamma.
cstate "(.pointer_position == [$((bx + 270)), $((by + 80))]) and (.windows[] | select(.app_id == \"tuna-test-beta\") | (.rect[0] - $bx) >= 75 and (.rect[0] - $bx) <= 150 and (.rect[1] - $by) >= 30 and (.rect[1] - $by) <= 60)" "drag and final pointer delivered" ||
    fail G-APP-DRAG "dragging Beta's header bar did not move it by the drag distance"
pass G-APP-DRAG "dragging an app's header bar moves the window (#58)"

# Edge resistance and snapping (#1192; mutter 51 edge-resistance.c): a
# header drag 20 or 31 px past the left screen edge holds the window on
# it and 40 px past (beyond mutter's 32 px) goes through; a keyboard move
# (Alt+F7, then Left in 10 px steps) stops on the edge it would cross;
# Shift snaps a drag flush to an edge. Beta goes back where it was. The
# comparison slice's old binaries predate edge resistance.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    read -r er_id er_x er_y er_w er_h er_ws <<EOF2
$(jq -r '.windows[] | select(.app_id == "tuna-test-beta") | "\(.id) \(.rect[0]) \(.rect[1]) \(.rect[2]) \(.rect[3]) \(.workspace)"' "$CSTATE")
EOF2
    er_gy=$((er_y + 20))
    er_rect() { jq -c --argjson id "$er_id" '[.windows[] | select(.id == $id)][0].rect' "$CSTATE"; }
    # Press Beta's header bar with the window's left edge at $1 and let
    # GTK hand its move to the compositor; er_px and er_wx are then the
    # pointer's and the window's x, which move together from there.
    er_grab() {
        xdotool mousemove --window "$WID" $(($1 + 120)) "$er_gy"
        xdotool mousedown 1
        xdotool mousemove --window "$WID" $(($1 + 131)) "$er_gy"
        cstate ".interactive_move_window == $er_id and .pointer_position == [$(($1 + 131)), $er_gy]" "Beta move admitted" ||
            { xdotool mouseup 1; fail G-EDGE-RESISTANCE "GTK never handed Beta's header drag to the compositor"; }
        er_px=$(($1 + 131))
        er_wx="$(er_rect | jq '.[0]')"
    }
    # Move the pointer so the window's left edge would be at $1 if
    # nothing resisted, and wait for it to be at $2.
    er_drag() {
        er_to=$((er_px + $1 - er_wx))
        xdotool mousemove --window "$WID" "$er_to" "$er_gy"
        cstate ".pointer_position == [$er_to, $er_gy] and ([.windows[] | select(.id == $er_id)][0].rect[0] == $2)" "$3" 5 ||
            { xdotool mouseup 1; fail G-EDGE-RESISTANCE "$4: Beta at $(er_rect)"; }
    }
    er_grab "$er_x"
    er_drag -20 0 "held 20 px past the edge" "a drag 20 px past the left screen edge did not hold Beta on it"
    er_drag -31 0 "held 31 px past the edge" "a drag 31 px past the left screen edge did not hold Beta on it"
    snapshot_state "$CSTATE" "$ARTIFACTS/edge-resistance-held.json"
    er_drag -40 -40 "through 40 px past the edge" "a drag 40 px past the left screen edge did not go through"
    er_drag 47 47 "free away from the edge" "a drag away from the edge was resisted"
    xdotool mouseup 1
    cstate ".interactive_move_window == null and ([.windows[] | select(.id == $er_id)][0].rect == [47, $er_y, $er_w, $er_h])" "Beta dropped at x 47" ||
        fail G-EDGE-RESISTANCE "Beta did not stay where the drag left it: $(er_rect)"
    # A keyboard move stops on the first edge it crosses, another
    # window's too: none may lie between Beta and the screen edge.
    jq -e --argjson id "$er_id" --argjson ws "$er_ws" --argjson y "$er_y" --argjson h "$er_h" \
        '[.windows[] | select(.id != $id and .workspace == $ws) | .rect | select(.[1] < $y + $h and .[1] + .[3] > $y) | .[0], .[0] + .[2] | select(. > -3 and . < 47)] | length == 0' \
        "$CSTATE" >/dev/null ||
        fail G-EDGE-RESISTANCE "another window's edge lies between Beta and the screen edge; the keyboard move would stop there first"
    xdotool key alt+F7
    cstate ".interactive_move_window == $er_id" "keyboard move" 5 ||
        fail G-EDGE-RESISTANCE "Alt+F7 did not start a keyboard move of Beta"
    for er_step in 37 27 17 7 0; do
        xdotool key Left
        cstate "[.windows[] | select(.id == $er_id)][0].rect[0] == $er_step" "keyboard move to x $er_step" 5 ||
            { xdotool key Escape; fail G-EDGE-RESISTANCE "Left in the keyboard move did not take Beta to x $er_step (10 px steps, stopping on the screen edge): $(er_rect)"; }
    done
    snapshot_state "$CSTATE" "$ARTIFACTS/edge-resistance-keyboard.json"
    xdotool key Return
    cstate ".interactive_move_window == null and ([.windows[] | select(.id == $er_id)][0].rect == [0, $er_y, $er_w, $er_h])" "keyboard move ended on the edge" 5 ||
        fail G-EDGE-RESISTANCE "Return did not end the keyboard move on the screen edge: $(er_rect)"
    # Shift: a drag to x 30 lands flush on the nearest edge instead.
    er_grab 0
    xdotool keydown Shift_L
    er_to=$((er_px + 30 - er_wx))
    xdotool mousemove --window "$WID" "$er_to" "$er_gy"
    cstate ".pointer_position == [$er_to, $er_gy]" "Shift drag delivered" 5 ||
        { xdotool keyup Shift_L mouseup 1; fail G-EDGE-RESISTANCE "the Shift drag never reached the compositor"; }
    sleep 0.3
    snapshot_state "$CSTATE" "$ARTIFACTS/edge-resistance-snapped.json"
    xdotool mouseup 1
    xdotool keyup Shift_L
    jq -e --argjson id "$er_id" --argjson ws "$er_ws" --argjson y "$er_y" --argjson width "$WIDTH" '
        ([.windows[] | select(.id == $id)][0].rect) as $r |
        ([0, $width] + [.windows[] | select(.id != $id and .workspace == $ws) | .rect | .[0], .[0] + .[2]]) as $edges |
        $r[0] != 30 and $r[1] == $y and any($edges[]; . == $r[0] or . == $r[0] + $r[2])
        ' "$ARTIFACTS/edge-resistance-snapped.json" >/dev/null ||
        fail G-EDGE-RESISTANCE "a Shift drag to x 30 did not snap Beta flush to an edge: $(jq -c --argjson id "$er_id" '[.windows[] | select(.id == $id)][0].rect' "$ARTIFACTS/edge-resistance-snapped.json")"
    er_snapped="$(jq -c --argjson id "$er_id" '[.windows[] | select(.id == $id)][0].rect' "$ARTIFACTS/edge-resistance-snapped.json")"
    cstate ".interactive_move_window == null and ([.windows[] | select(.id == $er_id)][0].rect == $er_snapped) and .tile_preview == null" "snapped drop" 5 ||
        fail G-EDGE-RESISTANCE "Beta did not stay snapped and floating at $er_snapped after the drop: $(er_rect)"
    er_grab "$(echo "$er_snapped" | jq '.[0]')"
    er_drag "$er_x" "$er_x" "Beta back" "Beta could not be dragged back"
    xdotool mouseup 1
    cstate ".interactive_move_window == null and ([.windows[] | select(.id == $er_id)][0].rect == [$er_x, $er_y, $er_w, $er_h])" "Beta back where it was" ||
        fail G-EDGE-RESISTANCE "Beta did not go back to where it was: $(er_rect)"
    pass G-EDGE-RESISTANCE "a header drag holds at the screen edge for 32 px and then goes through, a keyboard move stops on the edge it crosses, and Shift snaps a drag flush to an edge"
fi

# Edge tiling: held at the left edge, GNOME's tile preview covers the
# left half (accent at half opacity); dragged back, it goes and the
# window does not tile.
read -r bx by bw <<EOF2
$(jq -r '.windows[] | select(.app_id == "tuna-test-beta") | .rect | "\(.[0]) \(.[1]) \(.[2])"' "$CSTATE")
EOF2
xdotool mousemove --window "$WID" $((bx + 131)) $((by + 20))
xdotool mousedown 1
xdotool mousemove --window "$WID" $((bx + 120)) $((by + 20))
sleep 0.5
for step in 1 2 3 4 5 6 7 8; do
    xdotool mousemove --window "$WID" $(((bx + 120) * (8 - step) / 8 + 1)) $((by + 20 + step * 5))
    sleep 0.05
done
cstate ".tile_preview.rect == [0, 32, $((WIDTH / 2)), $((HEIGHT - 32))]" "tile preview" 5 ||
    fail G-TILE-PREVIEW "no left-half tile preview at the left edge"
sleep 0.5
scrot "$ARTIFACTS/08-tile-preview.png" >/dev/null
# The comparison slice skips the accent on the held preview.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    accent_color_gate
fi
xdotool mousemove --window "$WID" $((bx + 120)) $((by + 20))
cstate '.tile_preview == null' "no preview" 5 ||
    fail G-TILE-PREVIEW "the preview stayed after leaving the edge"
xdotool mouseup 1
cstate ".windows[] | select(.app_id == \"tuna-test-beta\") | .rect[2] == $bw" "untiled" ||
    fail G-TILE-PREVIEW "the window tiled after leaving the edge"
pass G-TILE-PREVIEW "dragging to the left edge shows GNOME's tile preview; leaving the edge drops it"

# The invisible border around a client-decorated window takes the pointer
# (P-WM-04, #1079). The comparison slice runs old binaries that predate
# it.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    resize_border_proof
fi

# The comparison slice runs old binaries that predate these preferences.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    # org.gnome.mutter edge-tiling off (P-WM-08; mutter 51 meta-window-drag.c
    # tiles only under meta_prefs_get_edge_tiling): the same drag held at the
    # left edge shows no preview and drops the window floating at its size.
    tuna_gsettings_set org.gnome.mutter edge-tiling false
    cstate '.multitasking.edge_tiling == false' "edge tiling off" ||
        fail G-EDGE-TILING-OFF "the compositor never received edge-tiling=false"
    read -r bx by bw bh <<EOF2
$(jq -r '.windows[] | select(.app_id == "tuna-test-beta") | .rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE")
EOF2
    xdotool mousemove --window "$WID" $((bx + 131)) $((by + 20))
    xdotool mousedown 1
    xdotool mousemove --window "$WID" $((bx + 120)) $((by + 20))
    sleep 0.5
    for step in 1 2 3 4 5 6 7 8; do
        xdotool mousemove --window "$WID" $(((bx + 120) * (8 - step) / 8 + 1)) $((by + 20 + step * 5))
        sleep 0.05
    done
    # The enabled run above showed its preview within this window; sample
    # the same span so a late preview cannot slip through.
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        jq -e '.tile_preview == null' "$CSTATE" >/dev/null ||
            { xdotool mouseup 1; fail G-EDGE-TILING-OFF "a tile preview showed with edge-tiling off"; }
        sleep 0.2
    done
    scrot "$ARTIFACTS/08-edge-tiling-off.png" >/dev/null
    xdotool mouseup 1
    sleep 0.5
    cstate ".windows[] | select(.app_id == \"tuna-test-beta\") | .rect[2] == $bw and .rect[3] == $bh and .rect[0] < $bx" "dropped floating" ||
        fail G-EDGE-TILING-OFF "the window tiled or resized with edge-tiling off"
    snapshot_state "$CSTATE" "$ARTIFACTS/edge-tiling-off.json"
    # GTK must request the native move while the button is still held.
    # Sending the whole restore before that round trip can retire the
    # implicit grab first. Admission and completion share the original 20s.
    restore_end=$(($(date +%s) + 20))
    read -r restore_id nx ny <<EOF2
$(jq -r '.windows[] | select(.app_id == "tuna-test-beta") | "\(.id) \(.rect[0]) \(.rect[1])"' "$CSTATE")
EOF2
    xdotool mousemove --window "$WID" $((nx + 140)) $((ny + 20))
    xdotool mousedown 1
    xdotool mousemove --window "$WID" $((nx + 151)) $((ny + 20))
    restore_wait=$((restore_end - $(date +%s)))
    if [ "$restore_wait" -lt 0 ] ||
        ! cstate ".interactive_move_window == $restore_id and .pointer_position == [$((nx + 151)), $((ny + 20))]" "Beta restore move admitted" "$restore_wait"; then
        fail G-EDGE-TILING-OFF "GTK never acquired Beta's native restore move"
    fi
    snapshot_state "$CSTATE" "$ARTIFACTS/edge-tiling-restore-admission.json"
    restore_geometry="$(jq -er --argjson id "$restore_id" \
        --argjson x "$((nx + 151))" --argjson y "$((ny + 20))" '
        select(.interactive_move_window == $id and .pointer_position == [$x, $y]) |
        .pointer_position as $p | first(.windows[] | select(.id == $id)) |
        "\($p[0] | round) \($p[1] | round) \(.rect[0]) \(.rect[1])"
        ' "$ARTIFACTS/edge-tiling-restore-admission.json")" ||
        fail G-EDGE-TILING-OFF "native restore move geometry changed before observation"
    read -r restore_px restore_py restore_wx restore_wy <<EOF2
$restore_geometry
EOF2
    for step in 1 2 3 4 5 6 7 8; do
        xdotool mousemove --window "$WID" $((restore_px + (bx - restore_wx) * step / 8)) $((restore_py + (by - restore_wy) * step / 8))
        sleep 0.05
    done
    xdotool mouseup 1
    restore_wait=$((restore_end - $(date +%s)))
    if [ "$restore_wait" -lt 0 ] ||
        ! cstate ".interactive_move_window == null and .pointer_position == [$((restore_px + bx - restore_wx)), $((restore_py + by - restore_wy))] and (.windows[] | select(.app_id == \"tuna-test-beta\") | .rect[0] >= 0 and .rect[1] >= 32)" "beta restored" "$restore_wait"; then
        fail G-EDGE-TILING-OFF "could not drag the window back into the work area"
    fi
    tuna_gsettings_reset org.gnome.mutter edge-tiling
    cstate '.multitasking.edge_tiling' "edge tiling restored" ||
        fail G-EDGE-TILING-OFF "resetting edge-tiling did not reach the compositor"
    pass G-EDGE-TILING-OFF "with edge-tiling off a drag to the left edge shows no preview and drops floating at its size"
fi

# Alt-Tab (P-WM-01): hold Alt, step once, read the switcher, release.
xdotool keydown Alt_L
xdotool key Tab
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-switcher.json" 20 ||
    { xdotool keyup Alt_L; fail G-SWITCHER "accessibility dump failed"; }
scrot "$ARTIFACTS/08b-switcher.png" >/dev/null
items="$(jq '[.[] | select(.role == "list item" and .showing)] | length' "$ARTIFACTS/a11y-switcher.json")"
picked="$(jq -r '[.[] | select(.role == "list item" and .showing and .selected)][0].name // ""' "$ARTIFACTS/a11y-switcher.json")"
xdotool keyup Alt_L
[ "$items" = 3 ] || fail G-SWITCHER "switcher shows $items apps, not 3"
case "$picked" in
    *": "*) ;;
    *) fail G-SWITCHER "no highlighted window in the switcher" ;;
esac
title="${picked#*: }"
# Test windows carry app id tuna-test-<lowercased title>.
want="tuna-test-$(echo "$title" | tr '[:upper:]' '[:lower:]')"
cstate ".focused_app_id == \"$want\"" "switched" ||
    fail G-SWITCHER "releasing Alt did not focus '$title'"
pass G-SWITCHER "Alt+Tab shows every app and focuses the highlighted one"

# GNOME's switch-group: with a second Alpha window, Alt+Above_Tab shows
# Alpha's windows as thumbnails (drawn by the compositor) and moves to
# the other one; W closes the focused thumbnail's window.
WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
    Alpha "#1c71d8" >"$ARTIFACTS/window-Alpha2.log" 2>&1 &
cstate '[.windows[] | select(.app_id == "tuna-test-alpha")] | length == 2' "second alpha" ||
    fail G-SWITCHER-GROUP "a second Alpha window never mapped"
cstate '.focused_app_id == "tuna-test-alpha"' "alpha focused" ||
    fail G-SWITCHER-GROUP "the new Alpha window did not take the focus"
sleep 1
new_alpha="$(jq -r .focused "$CSTATE")"
# Rebound window-only and direct-cycle keys (#216), with two windows
# from Alpha proving that window switching does not group by app.
grab_mark="$(wc -c <"$LOG")"
tuna_gsettings_set org.gnome.desktop.wm.keybindings cycle-group "['<Super>F1']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings cycle-group-backward "['<Super><Shift>F1']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings cycle-windows "['<Super>F2']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings cycle-windows-backward "['<Super><Shift>F2']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings switch-windows "['<Control>k']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings switch-windows-backward "['<Control><Shift>k']"
# The session bus can deliver the settings change notifications late; wait
# for the shell's actual re-grab line before sending the rebound keys.
grab_end=$(($(date +%s) + 30))
while [ "$(date +%s)" -le "$grab_end" ]; do
    if [ "$(wc -c <"$LOG")" -gt "$grab_mark" ] && tail -c +"$((grab_mark + 1))" "$LOG" | grep -q "tuna-shell-gtk: keybindings:"; then
        break
    fi
    sleep 0.3
done
if tail -c +"$((grab_mark + 1))" "$LOG" | grep -q "tuna-shell-gtk: keybindings:"; then
    # Five rapid rebinds land as a burst of re-grabs; the first new line
    # does not mean the final Super+F1 binding is live yet. Wait for two
    # consecutive quiet seconds before sending keys.
    settled=0
    previous=$(grep -c 'tuna-shell-gtk: keybindings:' "$LOG")
    for _ in $(seq 1 30); do
        sleep 1
        current=$(grep -c 'tuna-shell-gtk: keybindings:' "$LOG")
        if [ "$current" = "$previous" ]; then settled=$((settled + 1)); else settled=0; fi
        previous=$current
        [ "$settled" -ge 2 ] && break
    done
else
    fail G-CYCLE-KEYS "shell never re-grabbed the rebound cycle keys"
fi
# A stray held modifier from the harness (an XTEST press the server
# delivered twice, or a release it swallowed) poisons one chord press
# with extra mods and never clears itself. Releasing every modifier
# once is a no-op when nothing is held and resyncs the server,
# compositor and seat when something is; a retry that fires stays
# greppable so a systematic miss cannot hide behind it.
xdotool keyup Alt_L Super_L Shift_L Control_L
sleep 0.5
# The nested journey's IBus session can leave this X server with a
# merged keymap in which function keys resolve behind an Alt level;
# xdotool then taps Alt around every F-key press on its own. Show
# what the server offers for the chord's keysyms, then restore the
# plain layout so they resolve at their base level. Temporary until
# the stray-Alt fault is understood.
"$PY" "$ROOT/scripts/lib/xkeysym-levels.py" "$DISPLAY" ffbe ffbf ffeb ffe9 >&2 || true
setxkbmap -display "$DISPLAY" us >&2 || true
"$PY" "$ROOT/scripts/lib/xkeysym-levels.py" "$DISPLAY" ffbe ffbf >&2 || true
# Temporary: IBus-daemon X-grabs its hotkey triggers, and a trigger
# inherited (via shared dconf) from the nested journey that matches
# Super+F1 would let the daemon fiddle modifiers around every replay.
{
    echo "tuna-gtk-shell-proof: IBus general settings:"
    for key in triggers trigger next-engine previous-engine preload-engines engines-order use-system-keyboard-layout embed-preedit-text; do
        printf 'ibus.%s = ' "$key"
        gsettings get org.freedesktop.ibus.general "$key" 2>&1 || echo "(unreadable)"
    done
    echo "tuna-gtk-shell-proof: IBus engine now: $(ibus engine 2>&1 || echo '(no engine)')"
} >&2 || true
# Temporary harness introspection for the stray-Alt fault: how this
# server maps the chord's keycodes (an F1 that resolves behind an Alt
# level would explain a harness-side Alt tap around every press).
{
    echo "tuna-gtk-shell-proof: X keymap for Alt/Super/F1:"
    if command -v xmodmap >/dev/null 2>&1; then
        xmodmap -pke -display "$DISPLAY" 2>&1 | grep -E "keycode +(64|66|67|133|134) " || echo "no matching keycode lines"
    else
        echo "xmodmap not installed"
    fi
    if command -v setxkbmap >/dev/null 2>&1; then
        setxkbmap -query -display "$DISPLAY" 2>&1 || true
    else
        echo "setxkbmap not installed"
    fi
    echo "tuna-gtk-shell-proof: xdotool: $(xdotool --version 2>&1 | head -1)"
    if command -v xlsclients >/dev/null 2>&1; then
        echo "tuna-gtk-shell-proof: X clients on $DISPLAY:"
        xlsclients -display "$DISPLAY" 2>&1 || true
    else
        echo "xlsclients not installed"
    fi
    if command -v xset >/dev/null 2>&1; then
        echo "tuna-gtk-shell-proof: X bell/repeat/AccessX state:"
        xset q -display "$DISPLAY" 2>&1 | grep -vE "^ *(Bell|Pointer|Screen|Font|DPMS|auto repeat|LED)" || true
    else
        echo "xset not installed"
    fi
} >&2
# $1: space-separated modifiers to hold (e.g. "Super_L" or
# "Super_L Shift_L"), $2: keysym hex of the key to tap (e.g. ffbe
# for F1), $3: cstate jq, $4: cstate label, $5: failure message.
cycle_chord() {
    # Hold the modifiers across separate xdotool invocations, like
    # the working Alt+Tab stage does, instead of one rapid `key`
    # chord: a harness-side modifier tap reacting to the opener
    # press settles before the cycling key arrives, so it cannot
    # ride along as extra mods.
    # The cycling key itself goes by raw keycode through XTEST, never
    # `xdotool key`: xdotool resolves F-keys behind an Alt level on
    # this server's keymap and taps Alt around every press, which the
    # compositor rejects as a near-miss (mods=72) instead of cycling.
    xdo_mods keydown "$1"
    sleep 0.3
    "$PY" "$ROOT/scripts/lib/xkeycode-tap.py" "$DISPLAY" "$2" >&2 || fail G-CYCLE-KEYS "key tap for $2 failed"
    xdo_mods keyup "$1"
    if cstate "$3" "$4" 10; then return 0; fi
    echo "tuna-gtk-shell-proof: G-CYCLE-KEYS resync: '$1+$2' missed, releasing all modifiers and pressing again" >&2
    xdotool keyup Alt_L Super_L Shift_L Control_L
    sleep 0.5
    xdo_mods keydown "$1"
    sleep 0.3
    "$PY" "$ROOT/scripts/lib/xkeycode-tap.py" "$DISPLAY" "$2" >&2 || fail G-CYCLE-KEYS "key tap for $2 failed"
    xdo_mods keyup "$1"
    cstate "$3" "$4" || fail G-CYCLE-KEYS "$5"
}
original="$(jq -r .focused "$CSTATE")"
cycle_chord "Super_L" "ffbe" ".focused != $original and .focused_app_id == \"tuna-test-alpha\"" "cycle group" "cycle-group did not move within Alpha"
cycle_chord "Super_L Shift_L" "ffbe" ".focused == $original" "cycle group backward" "cycle-group-backward did not return"
cycle_chord "Super_L" "ffbf" ".focused != $original" "cycle windows" "cycle-windows did not move"
cycled="$(jq -r .focused "$CSTATE")"
cycle_chord "Super_L Shift_L" "ffbf" ".focused != $cycled" "cycle windows backward" "cycle-windows-backward did not move"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cycle-keys.json" 20 || fail G-CYCLE-KEYS "a11y dump failed"
showing "$ARTIFACTS/a11y-cycle-keys.json" "Switch Windows" && fail G-CYCLE-KEYS "direct cycling opened a popup"
pass G-CYCLE-KEYS "bound forward/backward window and app-group cycling activate immediately without a popup"
original="$(jq -r .focused "$CSTATE")"
xdotool keydown Control_L key k
cstate '.switcher_thumbnails == 4' "all window thumbnails" || fail G-WINDOW-SWITCHER "window switcher did not draw each window's thumbnail"
sleep 0.7
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-switcher.json" 20 || fail G-WINDOW-SWITCHER "a11y dump failed"
[ "$(jq '[.[] | select(.showing and .role == "list item" and .name == "Alpha: Alpha")] | length' "$ARTIFACTS/a11y-window-switcher.json")" = 2 ] || fail G-WINDOW-SWITCHER "Alpha windows were grouped instead of two entries"
# GNOME 51's WindowSwitcher (altTab.js): square items around 128px
# previews (WINDOW_PREVIEW_SIZE), the app icon over each preview's
# bottom-right corner (WindowIcon's BinLayout), and one title under the
# list, the selected window's (WindowSwitcher `highlight`). The
# comparison slice runs old binaries that predate this layout.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    cstate '(.switcher_thumbnail_frames | length) == 4 and all(.switcher_thumbnail_frames[]; .[2] == 128 and .[3] == 128) and (.switcher_thumbnail_windows | length) == 4 and all(.switcher_thumbnail_windows[]; .[2] <= 128 and .[3] <= 128)' "128px window previews" ||
        { xdotool keyup Control_L; fail G-WINDOW-SWITCHER "the window switcher's previews are not GNOME's 128px boxes"; }
    cstate '.switcher_icon_layers == 1 and ([.layers[] | select(.namespace == "tuna-shell-switcher-icons") | .rect] == [.layers[] | select(.namespace == "tuna-shell-switcher") | .rect])' "app icons over the previews" ||
        { xdotool keyup Control_L; fail G-WINDOW-SWITCHER "the app icons are not drawn over the previews in the popup's own layout"; }
    jq -e '
        def subtree($i): .[$i].depth as $d
            | [foreach .[$i + 1:][] as $n (true; . and $n.depth > $d; if . then $n else empty end)];
        . as $all
        | [range(0; length) | select($all[.].name == "Switch Windows" and $all[.].showing and ($all[.].role == "frame" or $all[.].role == "window"))] as $popups
        | [$popups[] as $i | $all | subtree($i)[]] as $popup
        | ([$popup[] | select(.role == "label" and .showing) | .name]) as $titles
        | ([$popup[] | select(.role == "list item" and .showing)]) as $items
        | ([$items[] | select(.selected) | .name | sub("^[^:]*: "; "")]) as $picked
        | ($titles | length) == 1 and $picked == $titles and ($items | length) == 4
            and all($items[]; .bounds[2] == 140 and .bounds[3] == 140)
    ' "$ARTIFACTS/a11y-window-switcher.json" >/dev/null ||
        { xdotool keyup Control_L; fail G-WINDOW-SWITCHER "the window switcher does not show one title, the selected window's, under four square 140px items"; }
fi
xdotool keyup Control_L
cstate ".focused != $original" "window switcher commit" || fail G-WINDOW-SWITCHER "releasing Control did not activate the window"
original="$(jq -r .focused "$CSTATE")"
xdotool keydown Control_L keydown Shift_L key k
sleep 0.5
xdotool keyup Shift_L keyup Control_L
cstate ".focused != $original" "window switcher backward" || fail G-WINDOW-SWITCHER "backward window switching did not move"
pass G-WINDOW-SWITCHER "bound switch-windows forward/backward show separate window entries and commit on modifier release"

# The comparison slice runs old binaries that predate these preferences.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    # GNOME's current-workspace-only keys (P-WM-08; gnome-shell 51.0
    # altTab.js): Gamma moves to the next workspace; the window switcher
    # (org.gnome.shell.window-switcher, default on) then lists only this
    # workspace's windows, and all four, Gamma included, with the key off.
    # The app switcher (default off) lists
    # Gamma's app until org.gnome.shell.app-switcher limits it.
    mt_home="$(jq .active_workspace "$CSTATE")"
    mt_gamma="$(jq -r '.windows[] | select(.app_id == "tuna-test-gamma") | .id' "$CSTATE")"
    xdotool key Super_L
    cstate ".overview_open and any(.previews[]; .id == $mt_gamma)" "gamma preview" ||
        fail G-SWITCHER-WORKSPACE "the overview has no Gamma preview"
    sleep 1
    read -r gx gy <<EOF2
$(jq -r ".previews[] | select(.id == $mt_gamma) | .rect | \"\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)\"" "$CSTATE")
EOF2
    xdotool mousemove --window "$WID" "$gx" "$gy" click 1
    cstate ".overview_open == false and .focused == $mt_gamma" "gamma focused" ||
        fail G-SWITCHER-WORKSPACE "could not focus Gamma"
    xdotool key super+shift+Page_Down
    cstate ". as \$s | .active_workspace != $mt_home and any(.windows[]; .id == $mt_gamma and .workspace == \$s.active_workspace)" "gamma moved" ||
        fail G-SWITCHER-WORKSPACE "Super+Shift+Page_Down did not move Gamma to the next workspace"
    mt_away="$(jq .active_workspace "$CSTATE")"
    xdotool key super+Page_Up
    cstate ".active_workspace == $mt_home and .focused != $mt_gamma" "home again" ||
        fail G-SWITCHER-WORKSPACE "Super+Page_Up did not return to the home workspace"
    sleep 1
    xdotool keydown Control_L key k
    cstate '.switcher_thumbnails == 3' "this workspace's windows" ||
        { xdotool keyup Control_L; fail G-SWITCHER-WORKSPACE "the window switcher did not limit itself to this workspace's 3 windows"; }
    sleep 0.7
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-switcher-current.json" 20 ||
        { xdotool keyup Control_L; fail G-SWITCHER-WORKSPACE "a11y dump failed"; }
    xdotool key Escape keyup Control_L
    [ "$(jq '[.[] | select(.showing and .role == "list item" and (.name | test("Gamma")))] | length' "$ARTIFACTS/a11y-window-switcher-current.json")" = 0 ] ||
        fail G-SWITCHER-WORKSPACE "the window switcher listed Gamma from another workspace"
    cstate ".active_workspace == $mt_home" "cancelled" ||
        fail G-SWITCHER-WORKSPACE "Escape did not cancel the window switcher"
    tuna_gsettings_set org.gnome.shell.window-switcher current-workspace-only false
    sleep 1
    xdotool keydown Control_L key k
    cstate '.switcher_thumbnails == 4' "every workspace's windows" ||
        { xdotool keyup Control_L; fail G-SWITCHER-WORKSPACE "with current-workspace-only off the window switcher did not list all 4 windows"; }
    sleep 0.7
    scrot "$ARTIFACTS/08d-window-switcher-all-workspaces.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-switcher-all.json" 20 ||
        { xdotool keyup Control_L; fail G-SWITCHER-WORKSPACE "a11y dump failed"; }
    xdotool key Escape keyup Control_L
    [ "$(jq '[.[] | select(.showing and .role == "list item" and (.name | test("Gamma")))] | length' "$ARTIFACTS/a11y-window-switcher-all.json")" = 1 ] ||
        fail G-SWITCHER-WORKSPACE "with current-workspace-only off the window switcher did not list Gamma from the other workspace"
    cstate ".active_workspace == $mt_home" "home for apps" ||
        fail G-SWITCHER-WORKSPACE "Escape did not cancel the unlimited window switcher"
    sleep 1
    xdotool keydown Alt_L key Tab
    sleep 1
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-app-switcher-all.json" 20 ||
        { xdotool keyup Alt_L; fail G-SWITCHER-WORKSPACE "a11y dump failed"; }
    xdotool key Escape keyup Alt_L
    [ "$(jq '[.[] | select(.role == "list item" and .showing)] | length' "$ARTIFACTS/a11y-app-switcher-all.json")" = 3 ] ||
        fail G-SWITCHER-WORKSPACE "the app switcher did not list all 3 apps by default"
    tuna_gsettings_set org.gnome.shell.app-switcher current-workspace-only true
    sleep 1
    xdotool keydown Alt_L key Tab
    sleep 1
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-app-switcher-current.json" 20 ||
        { xdotool keyup Alt_L; fail G-SWITCHER-WORKSPACE "a11y dump failed"; }
    scrot "$ARTIFACTS/08e-app-switcher-current-workspace.png" >/dev/null
    xdotool key Escape keyup Alt_L
    [ "$(jq '[.[] | select(.role == "list item" and .showing)] | length' "$ARTIFACTS/a11y-app-switcher-current.json")" = 2 ] ||
        fail G-SWITCHER-WORKSPACE "app-switcher current-workspace-only still listed the app on another workspace"
    jq -e '[.[] | select(.role == "list item" and .showing and (.name | test("Gamma")))] | length == 0' "$ARTIFACTS/a11y-app-switcher-current.json" >/dev/null ||
        fail G-SWITCHER-WORKSPACE "the limited app switcher listed Gamma"
    tuna_gsettings_reset org.gnome.shell.app-switcher current-workspace-only
    tuna_gsettings_reset org.gnome.shell.window-switcher current-workspace-only
    # Bring Gamma home, so the journey continues on one workspace.
    xdotool key super+Page_Down
    cstate ".active_workspace == $mt_away and .focused == $mt_gamma" "gamma again" ||
        fail G-SWITCHER-WORKSPACE "could not return to Gamma's workspace"
    xdotool key super+shift+Page_Up
    cstate "all(.windows[]; .workspace == $mt_home) and .active_workspace == $mt_home" "gamma home" ||
        fail G-SWITCHER-WORKSPACE "Super+Shift+Page_Up did not bring Gamma home"
    pass G-SWITCHER-WORKSPACE "window and app switchers follow their current-workspace-only keys live"

    # Fixed workspaces (P-WM-08; mutter 51 workspace manager): with
    # dynamic-workspaces off the count is num-workspaces, empty slots kept;
    # shrinking it moves the windows on removed workspaces to the new last
    # one (meta_workspace_manager_update_num_workspaces), and turning
    # dynamic back on compacts to the occupied ones plus one empty
    # (gnome-shell 51.0 windowManager.js WorkspaceTracker).
    tuna_gsettings_set org.gnome.desktop.wm.preferences num-workspaces 4
    tuna_gsettings_set org.gnome.mutter dynamic-workspaces false
    cstate '.multitasking.dynamic_workspaces == false and .multitasking.num_workspaces == 4 and (.workspaces | length) == 4' "four fixed workspaces" ||
        fail G-WS-FIXED "dynamic-workspaces off did not keep 4 fixed workspaces"
    cstate ".focused == $mt_gamma" "gamma focused for fixed" ||
        fail G-WS-FIXED "Gamma lost the focus"
    xdotool key super+shift+End
    cstate ". as \$s | any(.windows[]; .id == $mt_gamma and .workspace == \$s.workspaces[3]) and .active_workspace == .workspaces[3]" "gamma on the last fixed workspace" ||
        fail G-WS-FIXED "Super+Shift+End did not move Gamma to the 4th fixed workspace"
    snapshot_state "$CSTATE" "$ARTIFACTS/workspaces-fixed-4.json"
    tuna_gsettings_set org.gnome.desktop.wm.preferences num-workspaces 2
    cstate ". as \$s | (.workspaces | length) == 2 and any(.windows[]; .id == $mt_gamma and .workspace == \$s.workspaces[1]) and any(.workspaces[]; . == \$s.active_workspace) and ([.windows[] | select(.id != $mt_gamma)] | all(.workspace == \$s.workspaces[0]))" "shrunk to two" ||
        fail G-WS-FIXED "shrinking num-workspaces did not move Gamma to the new last workspace"
    snapshot_state "$CSTATE" "$ARTIFACTS/workspaces-fixed-2.json"
    tuna_gsettings_set org.gnome.mutter dynamic-workspaces true
    tuna_gsettings_reset org.gnome.desktop.wm.preferences num-workspaces
    cstate ". as \$s | .multitasking.dynamic_workspaces and (.workspaces | length) == 3 and any(.windows[]; .id == $mt_gamma and .workspace == \$s.workspaces[1])" "dynamic again" ||
        fail G-WS-FIXED "dynamic-workspaces on did not compact to two occupied workspaces and one empty"
    snapshot_state "$CSTATE" "$ARTIFACTS/workspaces-dynamic-again.json"
    [ "$(jq .focused "$CSTATE")" = "$mt_gamma" ] || xdotool key super+Page_Down
    cstate ".focused == $mt_gamma" "gamma focused before home" ||
        fail G-WS-FIXED "could not focus Gamma on its workspace"
    xdotool key super+shift+Home
    cstate ". as \$s | (.workspaces | length) == 2 and all(.windows[]; .workspace == \$s.workspaces[0]) and .active_workspace == .workspaces[0]" "gamma home from fixed" ||
        fail G-WS-FIXED "Super+Shift+Home did not bring Gamma back to the first workspace"
    mt_home="$(jq .active_workspace "$CSTATE")"
    tuna_gsettings_reset org.gnome.mutter dynamic-workspaces
    pass G-WS-FIXED "num-workspaces fixes the count live, shrinking moves windows to the last slot, and dynamic workspaces compact again"

    # org.gnome.mutter center-new-windows (P-WM-08; mutter 51 place.c): on
    # an empty workspace a new window is centred in the work area; with the
    # key off mutter's find_first_fit tiles it from the corner instead.
    xdotool key super+Page_Down
    cstate ". as \$s | .active_workspace != $mt_home and ([.windows[] | select(.workspace == \$s.active_workspace)] | length) == 0" "empty workspace" ||
        fail G-CENTER-NEW-WINDOWS "Super+Page_Down did not reach an empty workspace"
    for mt_center in true false; do
        tuna_gsettings_set org.gnome.mutter center-new-windows "$mt_center"
        cstate ".multitasking.center_new_windows == $mt_center" "center-new-windows=$mt_center" ||
            fail G-CENTER-NEW-WINDOWS "center-new-windows=$mt_center never reached the compositor"
        WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
            Delta "#9141ac" >"$ARTIFACTS/window-Delta-$mt_center.log" 2>&1 &
        mt_delta_pid=$!
        cstate ". as \$s | .focused_app_id == \"tuna-test-delta\" and any(.windows[]; .app_id == \"tuna-test-delta\" and .workspace == \$s.active_workspace and .rect[2] > 0) and ([.windows[] | select(.workspace == \$s.active_workspace)] | length) == 1" "delta mapped" ||
            fail G-CENTER-NEW-WINDOWS "the new window never mapped on the empty workspace"
        sleep 1
        read -r dx dy dw dh <<EOF2
$(jq -r '.windows[] | select(.app_id == "tuna-test-delta") | .rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE")
EOF2
        work_h=$((HEIGHT - 32))
        if [ "$mt_center" = true ]; then
            want_x=$(((WIDTH - dw) / 2)); want_y=$((32 + (work_h - dh) / 2))
        else
            want_x=$(((WIDTH % (dw + 1)) / 2)); want_y=$((32 + (work_h % (dh + 1)) / 3))
        fi
        snapshot_state "$CSTATE" "$ARTIFACTS/center-new-windows-$mt_center.json"
        scrot "$ARTIFACTS/08f-center-new-windows-$mt_center.png" >/dev/null
        if [ "$dx" != "$want_x" ] || [ "$dy" != "$want_y" ]; then
            fail G-CENTER-NEW-WINDOWS "center-new-windows=$mt_center placed ${dw}x$dh at $dx,$dy, not mutter's $want_x,$want_y"
        fi
        kill "$mt_delta_pid"
        wait "$mt_delta_pid" 2>/dev/null || true
        cstate 'all(.windows[]; .app_id != "tuna-test-delta")' "delta gone" ||
            fail G-CENTER-NEW-WINDOWS "the test window did not close"
    done
    tuna_gsettings_reset org.gnome.mutter center-new-windows
    xdotool key super+Page_Up
    cstate ".active_workspace == $mt_home" "home after placement" ||
        fail G-CENTER-NEW-WINDOWS "could not return to the home workspace"
    pass G-CENTER-NEW-WINDOWS "new windows are centred with center-new-windows and take mutter's first fit without it"

    # org.gnome.mutter auto-maximize (#1190; mutter 51 place.c:1088-1100):
    # a window first mapping over 80% of the work area
    # (MAX_UNMAXIMIZED_WINDOW_AREA) opens maximized; with the key off the
    # same window keeps its size.
    xdotool key super+Page_Down
    cstate ". as \$s | .active_workspace != $mt_home and ([.windows[] | select(.workspace == \$s.active_workspace)] | length) == 0" "empty workspace" ||
        fail G-AUTO-MAXIMIZE "Super+Page_Down did not reach an empty workspace"
    am_work_area="[0, 32, $WIDTH, $((HEIGHT - 32))]"
    for am_on in true false; do
        if [ "$am_on" = false ]; then
            tuna_gsettings_set org.gnome.mutter auto-maximize false
            cstate '.multitasking.auto_maximize == false' "auto-maximize off" ||
                fail G-AUTO-MAXIMIZE "auto-maximize=false never reached the compositor"
        fi
        WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_SIZE=1200x720 "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
            Delta "#9141ac" >"$ARTIFACTS/window-Delta-auto-maximize-$am_on.log" 2>&1 &
        am_pid=$!
        cstate ". as \$s | .focused_app_id == \"tuna-test-delta\" and any(.windows[]; .app_id == \"tuna-test-delta\" and .workspace == \$s.active_workspace and .rect[2] > 0)" "large window mapped" ||
            fail G-AUTO-MAXIMIZE "the 1200x720 window never mapped"
        sleep 1
        snapshot_state "$CSTATE" "$ARTIFACTS/auto-maximize-$am_on.json"
        scrot "$ARTIFACTS/08g-auto-maximize-$am_on.png" >/dev/null
        am_rect="$(jq -c '[.windows[] | select(.app_id == "tuna-test-delta")][0].rect' "$ARTIFACTS/auto-maximize-$am_on.json")"
        if [ "$am_on" = true ]; then
            [ "$am_rect" = "$(echo "$am_work_area" | jq -c .)" ] ||
                fail G-AUTO-MAXIMIZE "a 1200x720 first map in the ${WIDTH}x$((HEIGHT - 32)) work area opened at $am_rect, not maximized to $am_work_area"
        else
            echo "$am_rect" | jq -e --argjson work "$am_work_area" '.[2] < $work[2] and .[3] < $work[3] and .[2] * .[3] * 10 > $work[2] * $work[3] * 8' >/dev/null ||
                fail G-AUTO-MAXIMIZE "with auto-maximize off the 1200x720 window opened at $am_rect, not floating over 80% of the work area"
        fi
        kill "$am_pid"
        wait "$am_pid" 2>/dev/null || true
        cstate 'all(.windows[]; .app_id != "tuna-test-delta")' "large window gone" ||
            fail G-AUTO-MAXIMIZE "the test window did not close"
    done
    tuna_gsettings_reset org.gnome.mutter auto-maximize
    cstate '.multitasking.auto_maximize == true' "auto-maximize restored" ||
        fail G-AUTO-MAXIMIZE "resetting auto-maximize did not reach the compositor"
    xdotool key super+Page_Up
    cstate ".active_workspace == $mt_home" "home after auto-maximize" ||
        fail G-AUTO-MAXIMIZE "could not return to the home workspace"
    pass G-AUTO-MAXIMIZE "a first map over 80% of the work area opens maximized to it; with auto-maximize off the same window floats at its own size"
fi
for key in cycle-group cycle-group-backward cycle-windows cycle-windows-backward switch-windows switch-windows-backward; do
    tuna_gsettings_reset org.gnome.desktop.wm.keybindings "$key"
done
sleep 1
# Restore the precise new Alpha fixture before the original group-switch
# journey. Closing the original Alpha instead changes the legitimate dash
# creation order and invalidates its existing accessibility golden.
xdotool key Super_L
cstate ".overview_open and any(.previews[]; .id == $new_alpha)" "new Alpha preview" ||
    fail G-SWITCHER-GROUP "the overview has no preview of the second Alpha fixture"
sleep 1
read -r ax ay <<EOF2
$(jq -r ".previews[] | select(.id == $new_alpha) | .rect | \"\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)\"" "$CSTATE")
EOF2
xdotool mousemove --window "$WID" "$ax" "$ay" click 1
cstate ".overview_open == false and .focused == $new_alpha" "new Alpha restored" ||
    fail G-SWITCHER-GROUP "could not restore the second Alpha fixture through its overview preview"
second="$new_alpha"
# fade_mark is read by the fade gates in the sourced parts 1 and 2.
# CI's shellcheck runs on this file alone, so the no-op read below marks
# it as used.
fade_mark="$(wc -c <"$LOG")"
: "$fade_mark"
xdotool keydown Alt_L key grave
cstate '.switcher_thumbnails == 2' "thumbnails" 5 ||
    { xdotool keyup Alt_L; fail G-SWITCHER-GROUP "Alt+Above_Tab drew no window thumbnails"; }
sleep 0.5
scrot "$ARTIFACTS/08c-switcher-thumbnails.png" >/dev/null
# GNOME keeps the strip on screen under the app row (#508): the list
# itself lies inside the output; its 16px shadow room on the sides and top
# may not, as altTab.js vfunc_allocate clamps the list to the monitor's
# edges (`.switcher-popup` has no padding).
cstate "any(.layers[]; .namespace == \"tuna-shell-switcher-thumbnails\" and .rect[0] + 16 >= 0 and .rect[1] + 16 >= 0 and .rect[0] + .rect[2] - 16 <= $WIDTH and .rect[1] + .rect[3] <= $HEIGHT)" \
    "thumbnails on screen" 5 ||
    { xdotool keyup Alt_L; fail G-SWITCHER-GROUP "the thumbnail strip runs off the output"; }
xdotool keyup Alt_L
cstate ".focused != $second and .focused_app_id == \"tuna-test-alpha\" and .switcher_thumbnails == 0" \
    "other alpha" || fail G-SWITCHER-GROUP "Alt+Above_Tab did not move to Alpha's other window"
# GNOME's fades (#501): the thumbnails ease in and the popup eases out
# over 100 ms, each starting animated and settling.
cstate 'all(.layers[]; .namespace != "tuna-shell-switcher")' "switcher faded out" 5 ||
    fail G-SWITCHER-FADE "the switcher never finished fading out"
fade_seg="$(tail -c +"$((fade_mark + 1))" "$LOG")"
for fade in thumbnails-in popup-out; do
    printf '%s\n' "$fade_seg" | "$ROOT/scripts/lib/tuna-fade-match" "$fade" start true ||
        fail G-SWITCHER-FADE "the $fade fade did not start animated"
    printf '%s\n' "$fade_seg" | "$ROOT/scripts/lib/tuna-fade-match" "$fade" settled ||
        fail G-SWITCHER-FADE "the $fade fade did not settle"
done
# The window images fade with their frames (#501): GNOME's clones sit in
# the thumbnail list inside the popup, so on the frozen proof clock the
# compositor draws them at the strip's opacity, 100 ms ease-out quad in
# (THUMBNAIL_FADE_TIME) and out with the popup (POPUP_FADE_OUT_TIME).
# Alt+Escape cancels (the popup holds GNOME's cycle-windows chord),
# keeping the focus the next steps expect. The comparison slice runs
# old binaries that predate the published alphas.
if [ "$GRID_CANCEL_ONLY" = 1 ]; then
    pass G-SWITCHER-FADE "the switcher's thumbnails fade in and its popup fades out, animated and settled"
else
    thumb_alphas() {
        printf '.switcher_thumbnails == 2 and (.switcher_thumbnail_alphas | length) == 2 and all(.switcher_thumbnail_alphas[]; %s)' "$1"
    }
    fade_focus="$(jq -r '.focused' "$CSTATE")"
    anim_clock 0
    xdotool keydown Alt_L key grave
    cstate "$(thumb_alphas '. == 0')" "frozen transparent thumbnails" 5 ||
        { xdotool keyup Alt_L; real_clock; fail G-SWITCHER-FADE "the thumbnails' windows did not start transparent with their frames"; }
    anim_clock 50
    cstate "$(thumb_alphas '((. - 191 / 255) | fabs) < 1e-6')" "thumbnails 50 ms in" ||
        { xdotool keyup Alt_L; real_clock; fail G-SWITCHER-FADE "the thumbnails' windows were not three quarters opaque 50 ms in"; }
    snapshot_state "$CSTATE" "$ARTIFACTS/switcher-thumbnails-50ms.json"
    anim_clock 100
    cstate "$(thumb_alphas '. == 1')" "thumbnails 100 ms in" ||
        { xdotool keyup Alt_L; real_clock; fail G-SWITCHER-FADE "the thumbnails' windows were not opaque 100 ms in"; }
    out_mark="$(wc -c <"$LOG")"
    xdotool key Escape
    xdotool keyup Alt_L
    out_started() {
        tail -c +"$((out_mark + 1))" "$LOG" | "$ROOT/scripts/lib/tuna-fade-match" thumbnails-out start true
    }
    for _ in $(seq 1 25); do out_started && break; sleep 0.2; done
    out_started || { real_clock; fail G-SWITCHER-FADE "Escape did not start the thumbnails' fade-out"; }
    cstate "$(thumb_alphas '. == 1') and .focused == $fade_focus" "frozen closing thumbnails" 5 ||
        { real_clock; fail G-SWITCHER-FADE "the windows stopped drawing before their frames faded out, or Alt+Escape moved focus instead of cancelling"; }
    anim_clock 150
    cstate "$(thumb_alphas '((. - 64 / 255) | fabs) < 1e-6')" "thumbnails 50 ms into the fade-out" ||
        { real_clock; fail G-SWITCHER-FADE "the thumbnails' windows were not a quarter opaque 50 ms into the fade-out"; }
    snapshot_state "$CSTATE" "$ARTIFACTS/switcher-thumbnails-out-50ms.json"
    anim_clock 200
    cstate ".switcher_thumbnails == 0 and .focused == $fade_focus" "thumbnails faded out" ||
        { real_clock; fail G-SWITCHER-FADE "the thumbnails' windows were still drawn after the fade-out, or focus moved"; }
    real_clock || fail G-SWITCHER-FADE "removing the clock file did not resume real time"
    pass G-SWITCHER-FADE "the switcher's thumbnails fade in and its popup fades out, animated and settled; the compositor draws the window images at their frames' opacity (0, 191/255, 1 in; 1, 64/255, gone out) on the proof clock; Alt+Escape cancels without moving focus"
fi
sleep 0.5
xdotool keydown Alt_L key grave
sleep 1
xdotool key w
sleep 0.5
xdotool keyup Alt_L
cstate '[.windows[] | select(.app_id == "tuna-test-alpha")] | length == 1' "closed" ||
    fail G-SWITCHER-GROUP "W did not close the focused thumbnail's window"
pass G-SWITCHER-GROUP "Alt+Above_Tab shows an app's windows as thumbnails, steps to one, and W closes it"
sleep 1
scrot "$ARTIFACTS/08-dragged.png" >/dev/null

# Overview shell surfaces (#54, #57): search entry, dash, app grid.
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
xdotool key Super_L
cstate '.overview_open' "overview" || fail G-OV-SHELL-UI "overview did not open"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-overview.json" 20 ||
    fail G-OV-SHELL-UI "accessibility dump failed"
if ! showing "$ARTIFACTS/a11y-overview.json" "Search" ||
    ! showing "$ARTIFACTS/a11y-overview.json" "Show Apps"; then
    fail G-OV-SHELL-UI "search entry or dash missing from the overview"
fi
pass G-OV-SHELL-UI "overview shows the search entry and the dash"
scrot "$ARTIFACTS/09-overview-shell.png" >/dev/null

xdotool type --delay 40 "tuna probe"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-search.json" 20 ||
    fail G-OV-SEARCH "accessibility dump failed"
showing "$ARTIFACTS/a11y-search.json" "Tuna Probe" ||
    fail G-OV-SEARCH "typing did not list the probe app"
pass G-OV-SEARCH "typing in the overview lists matching apps"
scrot "$ARTIFACTS/10-search.png" >/dev/null
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    icon_theme_gate
fi
# GNOME Shell's caret is steady (StEntry, ClutterText): with the search
# entry focused and nothing changing, the overview draws no frames (#503).
# A blinking GTK caret would redraw the entry at the display rate. The
# grid-cancel comparison's old role runs pinned pre-#503 binaries through
# this stage, so the gate belongs to the current build only.
# The overview keeps the top bar, whose clock redraws once as the minute
# turns (wall_clock.rs, as GnomeWallClock): a legitimate frame, not the
# entry's. The window never spans a turn: within 3 s of one it first
# waits for that turn's frame to be drawn, and within 1 s after one it
# starts once the turn is 1 s old.
if [ "$GRID_CANCEL_OLD_NEGATIVE" != 1 ]; then
    # Not %3N: uutils date (Ubuntu 26.04's) ignores its width.
    minute_ms() { echo $(($(date +%s%N) / 1000000 % 60000)); }
    sleep_ms() { sleep "$(printf '%d.%03d' $(($1 / 1000)) $(($1 % 1000)))"; }
    search_still_ms="$(minute_ms)"
    if [ "$search_still_ms" -ge 57000 ]; then
        search_still_frames="$(jq .rendered_frames "$CSTATE")"
        search_still_ms="$(minute_ms)"
    fi
    if [ "$search_still_ms" -ge 57000 ]; then
        sleep_ms $((60000 - search_still_ms))
        cstate ".rendered_frames > $search_still_frames" "the clock's minute turn drawn" 5 ||
            fail G-OV-SEARCH-STILL "the panel clock drew no frame as the minute turned"
    elif [ "$search_still_ms" -lt 1000 ]; then
        sleep_ms $((1000 - search_still_ms))
    fi
    search_still_frames="$(jq .rendered_frames "$CSTATE")"
    sleep 1.5
    [ "$(jq .rendered_frames "$CSTATE")" = "$search_still_frames" ] ||
        fail G-OV-SEARCH-STILL "the compositor drew frames while the focused overview search sat unchanged"
    pass G-OV-SEARCH-STILL "the focused overview search sits still: no frames while nothing changes"
fi

# The probe launched now holds its window back (G-BUSY-CURSOR below). The
# comparison slice's old binaries predate startup sequences.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then touch "$PROBE_HOLD"; fi
busy_launched=$(date +%s)
xdotool key Return
end=$(($(date +%s) + 15))
until [ -f "$PROBE_MARKER" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
[ -f "$PROBE_MARKER" ] || fail G-OV-LAUNCH "Enter did not launch the top result"
cmp -s "$PROBE_MARKER" "$ARTIFACTS/launch-environment-expected.json" ||
    fail G-OV-LAUNCH "desktop-entry launch inherited shell-private portal flags"
cstate '.overview_open | not' "closed" || fail G-OV-LAUNCH "overview stayed open after launch"
pass G-OV-LAUNCH "Enter launches the top result with the caller's portal flags and closes the overview"

# GNOME's busy cursor (#1193; mutter 51 compositor.c:1132-1146): the
# shell's launch is a startup sequence, and while it is pending the theme
# cursors the compositor picks become the wait cursor (a client's own
# cursor surface stays, as in mutter, so the pointer rests on the
# desktop); the launched app's window completes it, long before mutter's
# 15 s timeout would.
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    jq -e '.windows | all(.rect | 150 < .[0] or 150 >= .[0] + .[2] or 500 < .[1] or 500 >= .[1] + .[3])' "$CSTATE" >/dev/null ||
        fail G-BUSY-CURSOR "a window covers the desktop point 150,500"
    xdotool mousemove --window "$WID" 150 500
    busy_pending='.pointer_position == [150, 500] and .startup.busy and any(.startup.pending[]; .app_id == "tuna-probe" and .source == "launch") and .cursor.source == "busy" and .cursor.name == "wait"'
    cstate "$busy_pending" "busy cursor while the launch is pending" 5 ||
        fail G-BUSY-CURSOR "the pending launch did not show the wait cursor on the desktop"
    snapshot_state "$CSTATE" "$ARTIFACTS/busy-cursor-pending.json"
    scrot "$ARTIFACTS/10b-busy-cursor.png" >/dev/null
    sleep 1
    jq -e "$busy_pending" "$CSTATE" >/dev/null ||
        fail G-BUSY-CURSOR "the wait cursor did not last while the launch stayed pending"
    rm -f "$PROBE_HOLD"
    cstate '.pointer_position == [150, 500] and any(.windows[]; .app_id == "tuna-probe") and (.startup.busy | not) and (.startup.pending | length) == 0 and .cursor.source == "default" and .cursor.name == "default"' "launch completed by its window" 10 ||
        fail G-BUSY-CURSOR "the probe's window mapped but the wait cursor stayed"
    [ "$(date +%s)" -lt $((busy_launched + 14)) ] ||
        fail G-BUSY-CURSOR "the wait cursor cleared too late to tell the window's map from mutter's 15 s timeout"
    snapshot_state "$CSTATE" "$ARTIFACTS/busy-cursor-completed.json"
    kill "$(cat "$ARTIFACTS/probe-window.pid")"
    cstate 'all(.windows[]; .app_id != "tuna-probe")' "probe window closed" ||
        fail G-BUSY-CURSOR "the probe's window did not close"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    pass G-BUSY-CURSOR "a pending launch turns the desktop's default cursor into the wait cursor (startup sequence from the shell) until its window maps, then the default returns"
fi

# An app installed while the shell runs is searchable at once (GNOME
# watches the application directories too).
cat >"$XDG_DATA_HOME/applications/tuna-late-arrival.desktop" <<LATE
[Desktop Entry]
Name=Tuna Late Arrival
Exec=true
Type=Application
LATE
sleep 1
xdotool key Super_L
cstate '.overview_open' "overview" || fail G-APP-INSTALLED "overview did not open"
sleep 1
xdotool type --delay 40 "late arrival"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-late-app.json" 20 ||
    fail G-APP-INSTALLED "accessibility dump failed"
showing "$ARTIFACTS/a11y-late-app.json" "Tuna Late Arrival" ||
    fail G-APP-INSTALLED "an app installed mid-session did not show in search"
pass G-APP-INSTALLED "an app installed mid-session shows in search"
# GNOME's Escape clears a running search; the next closes (#1516).
xdotool key Escape
cstate '(.overview_open | not) or (.overview_search | not)' "search cleared" 5 ||
    fail G-APP-INSTALLED "Escape neither cleared the search nor closed the overview"
jq -e '.overview_open | not' "$CSTATE" >/dev/null 2>&1 || xdotool key Escape
cstate '.overview_open | not' "closed" || fail G-APP-INSTALLED "overview stayed open"

# A long folder label must not enlarge homogeneous grid cells or push
# the pager outside the compositor's viewport. Keep the original folders
# so subsequent drag/folder fixtures start with the same catalog.
grid_original_folders="$(gsettings get org.gnome.desktop.app-folders folder-children)"
grid_long_folder=org.gnome.desktop.app-folders.folder:/org/gnome/desktop/app-folders/folders/ViewportProof/
grid_long_name='Tuna Extremely Long Folder Name For Viewport Regression'
tuna_gsettings_set org.gnome.desktop.app-folders folder-children "['ViewportProof']"
tuna_gsettings_set "$grid_long_folder" name "$grid_long_name"
tuna_gsettings_set "$grid_long_folder" translate false
tuna_gsettings_set "$grid_long_folder" apps "['tuna-probe.desktop']"

log_has() { tail -c +"$(($1 + 1))" "$LOG" | grep -q -- "$2"; }

# GNOME's paged app grid: thirty more apps make a second page, with the
# page indicators and the side arrows; Next Page turns to it.
for i in $(seq -w 1 30); do
    printf '[Desktop Entry]\nName=Tuna Page App %s\nExec=true\nType=Application\n' "$i" \
        >"$XDG_DATA_HOME/applications/tuna-page-$i.desktop"
done
sleep 1.5
xdotool key super+a
cstate '.overview_open and .overview_app_grid' "app grid" || fail G-APP-GRID-PAGES "Super+A did not show the app grid"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-pages.json" 20 ||
    fail G-APP-GRID-PAGES "accessibility dump failed"
scrot "$ARTIFACTS/11c-app-grid-pages.png" >/dev/null
showing "$ARTIFACTS/a11y-grid-pages.json" "$grid_long_name" ||
    fail G-GRID-FOLDER-WIDTH "long folder fixture is missing"
cstate '.layers | any(.namespace == "tuna-shell-appgrid")' "app-grid viewport" ||
    fail G-GRID-FOLDER-WIDTH "app-grid layer missing"
grid_viewport="$(jq -c '.layers[] | select(.namespace == "tuna-shell-appgrid") | .rect' "$CSTATE")"
jq -e --argjson viewport "$grid_viewport" '
    any(.[]; .showing and .role == "frame" and .name == "App Grid"
        and .bounds[2] > 0 and .bounds[2] <= $viewport[2])
    and any(.[]; .showing and (.role == "push button" or .role == "button")
        and .name == "Next Page" and .bounds[2] > 0
        and .bounds[0] + .bounds[2] / 2 >= 0
        and .bounds[0] + .bounds[2] / 2 < $viewport[2])
' "$ARTIFACTS/a11y-grid-pages.json" >/dev/null ||
    fail G-GRID-FOLDER-WIDTH "long folder widened the frame or pushed the Next Page click center outside the viewport"
pass G-GRID-FOLDER-WIDTH "a long folder label preserves the grid viewport and visible Next Page button"
for name in "Next Page" "Page 1" "Page 2"; do
    showing "$ARTIFACTS/a11y-grid-pages.json" "$name" || fail G-APP-GRID-PAGES "no '$name' with two pages"
done
if showing "$ARTIFACTS/a11y-grid-pages.json" "Previous Page"; then
    fail G-APP-GRID-PAGES "Previous Page shows on the first page"
fi
page_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-next.json" 20 \
    --press "Next Page" || fail G-APP-GRID-PAGES "could not press Next Page"
# The comparison slice also runs old binaries, which predate the grid's
# animations; the full gate checks them below.
if [ "$GRID_CANCEL_ONLY" = 1 ]; then
    sleep 1
else
    log_wait "$page_mark" "grid-anim page-switch settle" || fail G-GRID-PAGE-ANIM "the page switch never settled"
    sleep 0.5
fi
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-page2.json" 20 ||
    fail G-APP-GRID-PAGES "accessibility dump failed"
showing "$ARTIFACTS/a11y-grid-page2.json" "Previous Page" ||
    fail G-APP-GRID-PAGES "Next Page did not turn to the second page"
scrot "$ARTIFACTS/11d-app-grid-page2.png" >/dev/null
pass G-APP-GRID-PAGES "thirty more apps page the grid; indicators and arrows show and Next Page turns it"

# GNOME's page switch (iconGrid.js goToPage): 300 ms ease-out-cubic,
# instead of a spring; the Previous Page arrow fades in over 200 ms.
# Every animated frame (elapsed time on the GDK frame clock) must sit on
# GNOME's curve and the page dots must follow the drawn position
# (pageIndicators.js), checked by grid-anim-samples.py against GNOME's
# own constants.
grid_samples() {
    samples_mark="$1"
    samples_name="$2"
    shift 2
    samples_output="$ARTIFACTS/grid-anim-samples-$samples_name.txt"
    if "$PY" "$ROOT/scripts/lib/grid-anim-samples.py" --log "$LOG" --offset "$samples_mark" "$@" \
        >"$samples_output" 2>&1; then
        return 0
    else
        samples_status=$?
    fi
    printf 'tuna-gtk-shell-proof: grid animation mismatch (samples: %s; raw trace: %s)\n' \
        "$samples_output" "$LOG" >&2
    cat "$samples_output" >&2
    return "$samples_status"
}
if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    log_has "$page_mark" "grid-anim page-switch start ms=300 motion=full" ||
        fail G-GRID-PAGE-ANIM "the page switch did not start a 300 ms eased slide"
    page_ms="$(settle_ms "$page_mark" page-switch)"
    [ "${page_ms:-0}" -ge 290 ] || fail G-GRID-PAGE-ANIM "the page switch settled after ${page_ms:-?} ms, not 300"
    log_has "$page_mark" "grid-anim page-arrow start ms=200" ||
        fail G-GRID-PAGE-ANIM "the page arrows did not fade over 200 ms"
    grid_samples "$page_mark" next --from 0 --to 1 ||
        fail G-GRID-PAGE-ANIM "page-switch frames or page dots strayed from GNOME's 300 ms out-cubic ($ARTIFACTS/grid-anim-samples-next.txt)"
    # With animations off the switch and the arrows jump.
    motion_policy Off G-GRID-PAGE-ANIM
    page_mark="$(log_mark)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-prev-off.json" 20 \
        --press "Previous Page" || fail G-GRID-PAGE-ANIM "could not press Previous Page"
    log_wait "$page_mark" "grid-anim page-switch instant motion=off" ||
        fail G-GRID-PAGE-ANIM "with animations off the page switch still animated"
    log_has "$page_mark" "grid-anim page-switch start" &&
        fail G-GRID-PAGE-ANIM "with animations off a page slide started"
    log_wait "$page_mark" "grid-anim page-arrow instant motion=off" ||
        fail G-GRID-PAGE-ANIM "with animations off the arrows did not jump"
    grid_samples "$page_mark" off --motion off --to 0 ||
        fail G-GRID-PAGE-ANIM "with animations off the page or arrows did not jump ($ARTIFACTS/grid-anim-samples-off.txt)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-page1-off.json" 20 ||
        fail G-GRID-PAGE-ANIM "accessibility dump failed"
    showing "$ARTIFACTS/a11y-grid-page1-off.json" "Previous Page" &&
        fail G-GRID-PAGE-ANIM "with animations off the Previous Page arrow lingered"
    motion_policy Full G-GRID-PAGE-ANIM
    page_mark="$(log_mark)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-next-again.json" 20 \
        --press "Next Page" || fail G-GRID-PAGE-ANIM "could not return to page two"
    log_wait "$page_mark" "grid-anim page-switch settle" || fail G-GRID-PAGE-ANIM "the page switch back never settled"
    grid_samples "$page_mark" next-again --from 0 --to 1 ||
        fail G-GRID-PAGE-ANIM "the second switch's frames or dots strayed from GNOME's curve ($ARTIFACTS/grid-anim-samples-next-again.txt)"
    sleep 0.5
    pass G-GRID-PAGE-ANIM "page switches ease out-cubic over 300 ms (every frame-clock sample on GNOME's curve, page dots following the drawn position) and the arrows fade over 200 ms; with animations off both jump"
fi

grid_edge() { grid_point "$1" "$2" 4; }
# Carousel maps neighboring pages, so STATE_SHOWING alone includes tiles
# outside its clip. Compare their real window bounds with the viewport.
grid_shown() {
    jq -e --arg name "$2" --argjson ox "$grid_origin_x" --argjson oy "$grid_origin_y" --argjson width "$WIDTH" --argjson height "$HEIGHT" 'any(.[]; .showing and (.role == "push button" or .role == "button") and .name == $name and .bounds[2] > 0 and .bounds[3] > 0 and .bounds[0] + $ox < $width and .bounds[0] + $ox + .bounds[2] > 0 and .bounds[1] + $oy < $height and .bounds[1] + $oy + .bounds[3] > 0)' "$1" >/dev/null
}
# A grid drag starts once GTK sees the held pointer pass its threshold,
# and pages and hints slide on GTK's clock: poll the shell's tree for
# the state instead of sleeping, with a11y_until or a11y_settled, which
# dumps into $1 until the jq expression $2 is non-empty and unchanged
# across two dumps in a row, or gives up after ${3:-10} s.
a11y_settled() {
    a11y_end=$(($(date +%s) + ${3:-10}))
    a11y_last=""
    while :; do
        if "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$1" 20 >/dev/null; then
            a11y_now="$(jq -c "$2" "$1" 2>/dev/null)" || a11y_now=""
            [ -n "$a11y_now" ] && [ "$a11y_now" = "$a11y_last" ] && return 0
            a11y_last="$a11y_now"
        fi
        [ "$(date +%s)" -lt "$a11y_end" ] || return 1
        sleep 0.1
    done
}

if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    # Tuna's reduced-motion policy keeps the arrow fades but snaps the
    # pages and dots. Go to the first page and back to leave the drag
    # proof on the second page, just as in the comparison slice.
    motion_policy FadesOnly G-GRID-PAGE-REDUCED
    for reduced_page in 0 1; do
        case "$reduced_page" in
            0) reduced_arrow="Previous Page"
               reduced_visible='any(.[]; .showing and .name == "Next Page") and
                           (any(.[]; .showing and .name == "Previous Page") | not)' ;;
            1) reduced_arrow="Next Page"
               reduced_visible='any(.[]; .showing and .name == "Previous Page")' ;;
        esac
        page_mark="$(log_mark)"
        reduced_tree="$ARTIFACTS/a11y-grid-reduced-$reduced_page.json"
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$reduced_tree" 20 \
            --press "$reduced_arrow" ||
            fail G-GRID-PAGE-REDUCED "could not press $reduced_arrow"
        log_wait "$page_mark" "grid-anim page-arrow settle" ||
            fail G-GRID-PAGE-REDUCED "no arrow fade settled after $reduced_arrow"
        a11y_until "$reduced_tree" "$reduced_visible" ||
            fail G-GRID-PAGE-REDUCED "wrong arrows after $reduced_arrow"
        grid_samples "$page_mark" "reduced-$reduced_page" --motion fade-only --to "$reduced_page" ||
            fail G-GRID-PAGE-REDUCED "the page or arrows used the wrong motion after $reduced_arrow"
    done
    motion_policy Full G-GRID-PAGE-REDUCED
    pass G-GRID-PAGE-REDUCED "pages and dots jump both ways while page arrows keep their 200 ms fades"
fi

# Bind this drag proof to the one supervised GTK child, never a same-name peer.
grid_cancel_pid="$(pgrep -P "$COMPOSITOR_PID" -x tuna-shell-gtk)" || fail G-GRID-DRAG-CANCEL "GTK child absent"
case "$grid_cancel_pid" in ''|*[!0-9]*) fail G-GRID-DRAG-CANCEL "ambiguous GTK child" ;; esac
grid_cancel_start="$("$PY" - "$grid_cancel_pid" <<'PY_GRID_OWNER'
import pathlib, sys
print(pathlib.Path(f"/proc/{int(sys.argv[1])}/stat").read_text().rsplit(")", 1)[1].split()[19])
PY_GRID_OWNER
)" || fail G-GRID-DRAG-CANCEL "GTK child identity unavailable"
grid_cancel_dump() {
    rm -f "$1"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$1" 20 --strict --pid "$grid_cancel_pid" || return 1
    "$PY" "$ROOT/scripts/lib/tuna_grid_cancel_proof.py" tree "$grid_cancel_pid" "$grid_cancel_start" "$1"
}
if [ "$GRID_CANCEL_ONLY" = 1 ]; then
    "$PY" - "$ROOT" "$GRID_CANCEL_ADMISSION" "$COMPOSITOR_PID" "$grid_cancel_pid" "$GRID_CANCEL_OLD_NEGATIVE" <<'PY_GRID_ADMIT'
import importlib.util, json, pathlib, sys
root, admission, compositor, shell, old = sys.argv[1:]
spec = importlib.util.spec_from_file_location("comparison", pathlib.Path(root) / "scripts/lib/grid_cancel_comparison.py")
contract = importlib.util.module_from_spec(spec)
spec.loader.exec_module(contract)
contract.validate_live_admission(json.loads(pathlib.Path(admission).read_text()), pathlib.Path(root), int(compositor), int(shell), old == "1")
PY_GRID_ADMIT
fi
"$PY" - "$ROOT" "$grid_cancel_pid" "$grid_cancel_start" "$COMPOSITOR_PID" "$ARTIFACTS/grid-cancel-provenance.json" <<'PY_GRID_PROVENANCE'
import hashlib, json, os, pathlib, subprocess, sys
root, shell_pid, shell_start, compositor_pid, output = sys.argv[1:]
root = pathlib.Path(root)
def digest(path):
    return hashlib.sha256(pathlib.Path(path).read_bytes()).hexdigest()
def shell_identity():
    return pathlib.Path(f"/proc/{shell_pid}/stat").read_text().rsplit(")", 1)[1].split()[19]
gtk_runtime = None
if os.environ.get("TUNA_CI_GTK_ROOT"):
    if shell_identity() != shell_start:
        raise SystemExit("owned GTK shell identity changed before runtime observation")
    staged = pathlib.Path(os.environ["TUNA_CI_GTK_ROOT"]).resolve()
    build = json.loads((staged / "usr/local/share/doc/tuna-ci-gtk4-atspi-root/source-build-receipt.json").read_text())
    expected = (staged / build["runtime_relative_path"]).resolve()
    mapped = {pathlib.Path(line.split()[-1]).resolve()
              for line in pathlib.Path(f"/proc/{shell_pid}/maps").read_text().splitlines()
              if "/libgtk-4.so." in line}
    if mapped != {expected} or digest(expected) != build["runtime_sha256"]:
        raise SystemExit("owned GTK shell did not map the exact private repaired runtime")
    notes = subprocess.check_output(["readelf", "-n", str(expected)], text=True, timeout=10)
    ids = [line.split("Build ID:", 1)[1].strip() for line in notes.splitlines() if "Build ID:" in line]
    if ids != [build["runtime_build_id"]] or shell_identity() != shell_start:
        raise SystemExit("owned GTK runtime build ID or shell identity mismatch")
    gtk_runtime = {"path": str(expected), "sha256": build["runtime_sha256"],
                   "build_id": ids[0], "upstream_commit": build["upstream_commit"]}
elif os.environ.get("TUNA_PROOF_BINARY_SOURCE_COMMIT") and os.environ.get("CI"):
    raise SystemExit("CI comparison requires the exact private GTK runtime")
def git(*args):
    return subprocess.check_output(["git", "-C", str(root), *args]).decode().strip()
receipt = {
    "scope": "harness-owned nested drag; not installed image or authenticated drag-source identity",
    "harness_source": git("rev-parse", "HEAD"),
    "harness_diff_sha256": hashlib.sha256(subprocess.check_output(["git", "-C", str(root), "diff", "HEAD", "--binary"])).hexdigest(),
    "harness_sha256": digest(root / "scripts/tuna-gtk-shell-proof"),
    "helper_sha256": digest(root / "scripts/lib/tuna_grid_cancel_proof.py"),
    "binary_source_external": os.environ.get("TUNA_PROOF_BINARY_SOURCE_COMMIT"),
    "run": os.environ.get("GITHUB_RUN_ID"), "attempt": os.environ.get("GITHUB_RUN_ATTEMPT"),
    "runtime": os.environ["XDG_RUNTIME_DIR"],
    "shell": {"pid": int(shell_pid), "start": shell_start, "binary_sha256": digest(f"/proc/{shell_pid}/exe")},
    "gtk_runtime": gtk_runtime,
    "compositor": {"pid": int(compositor_pid), "binary_sha256": digest(f"/proc/{compositor_pid}/exe")},
}
pathlib.Path(output).write_text(json.dumps(receipt, sort_keys=True, indent=2) + "\n")
PY_GRID_PROVENANCE
# A local folder source must initialize hints too. Cancel the real drag
# before dropping and require normal arrows with no preview or stale timer.
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-folder-page-back.json" 20 \
    --press "Previous Page" || fail G-GRID-DRAG-CANCEL "could not return to page one"
sleep 1
grid_cancel_dump "$ARTIFACTS/a11y-folder-page-source.json" || fail G-GRID-DRAG-CANCEL "folder source dump failed"
grid_origin tuna-shell-appgrid
folder_coordinates="$(grid_point "$ARTIFACTS/a11y-folder-page-source.json" "$grid_long_name")" || fail G-GRID-DRAG-CANCEL "real folder source has no bounds"
read -r folder_source_x folder_source_y <<EOF
$folder_coordinates
EOF
# Select an empty interior gap from the real owned tree, not a nominal hint
# width. The later live preview tree must confirm it against actual hints.
neutral_coordinates="$("$PY" "$ROOT/scripts/lib/tuna_grid_cancel_proof.py" neutral \
    "$grid_cancel_pid" "$grid_cancel_start" "$ARTIFACTS/a11y-folder-page-source.json" \
    "$CSTATE" "$ARTIFACTS/grid-cancel-neutral-point.json")" || fail G-GRID-DRAG-CANCEL "no actual neutral grid region"
read -r grid_neutral_x grid_neutral_y <<EOF
$neutral_coordinates
EOF
folder_layout_before="$(gsettings get org.gnome.shell app-picker-layout)"
printf '%s\n' "$folder_layout_before" > "$ARTIFACTS/grid-cancel-layout-before.txt"
xdotool mousemove --window "$WID" "$folder_source_x" "$folder_source_y"
sleep 0.3
xdotool mousedown 1
sleep 0.1
for step in $(seq 1 6); do
    xdotool mousemove --window "$WID" $((folder_source_x + step * 10)) "$folder_source_y"
    sleep 0.05
done
# Keep the actual button held, but leave timed page hints and tile hover
# targets before slow AT-SPI/screenshot/state acquisition. Preview creation
# precedes the normal arrow's fade-out: wait for both sides of that transition
# before admitting the active first-page tree, within the same preview budget.
xdotool mousemove --window "$WID" "$grid_neutral_x" "$grid_neutral_y"
grid_peek_end=$(($(date +%s) + 10))
# Old observation role only; the fixed role and the full gate stay parked.
# The pinned old source predates #674: its GtkFixed hint is measured by the
# preview icons sliding in from outside the clip, so during that 150 ms slide
# the "10%" hint is several times wider (700-1000+ px in #674). The one
# motion that parks the pointer can land in it; the old pager then counts the
# pointer as dwelling on the next-page hint, and because a parked pointer
# sends no further motion nothing re-evaluates that before the 1 s dwell
# turns the page (main run 43259379979: "actual carousel page changed before
# Escape", page 2 mid-slide with only the previous-page hint). Deliver a real
# motion inside the same admitted gap after the slide and well inside the
# dwell, so the old pager tests its settled hint. Admitted points keep 3 px
# from every tile and hint, so the adjacent pixel is in the gap too. Every
# later check is unchanged: a page that turns anyway still fails the
# first-page comparison, and the preview budget still starts at the park.
grid_cancel_old_settle() {
    [ "$GRID_CANCEL_OLD_NEGATIVE" = 1 ] || return 0
    xdotool mousemove --window "$WID" $((grid_neutral_x + 1)) "$grid_neutral_y"
    xdotool mousemove --window "$WID" "$grid_neutral_x" "$grid_neutral_y"
}
if [ "$GRID_CANCEL_OLD_NEGATIVE" = 1 ]; then sleep 0.3; fi
grid_cancel_old_settle
until grid_cancel_dump "$ARTIFACTS/a11y-folder-page-peek.json" &&
    showing "$ARTIFACTS/a11y-folder-page-peek.json" "Next page preview" &&
    ! showing "$ARTIFACTS/a11y-folder-page-peek.json" "Next Page" &&
    ! showing "$ARTIFACTS/a11y-folder-page-peek.json" "Previous Page"; do
    [ "$(date +%s)" -lt "$grid_peek_end" ] ||
        fail G-GRID-DRAG-CANCEL "real local folder drag did not replace its page arrow with a neighboring-page hint"
    sleep 0.1
done
# A source-tree gap can be covered by the real preview after drag begins
# (the old comparison binary allocates a much wider hint). Re-select from
# the active allocation, keeping the same owner and first-page contents.
grid_neutral_wait=$((grid_peek_end - $(date +%s)))
if [ "$grid_neutral_wait" -lt 0 ] ||
    ! cstate '.client_dnd_active == true and .overview_open and .overview_app_grid and (.locked == false)' "real folder drag active" "$grid_neutral_wait"; then
    fail G-GRID-DRAG-CANCEL "native client drag never acquired grab"
fi
neutral_coordinates="$("$PY" "$ROOT/scripts/lib/tuna_grid_cancel_proof.py" active-neutral \
    "$grid_cancel_pid" "$grid_cancel_start" "$ARTIFACTS/a11y-folder-page-peek.json" \
    "$CSTATE" "$ARTIFACTS/a11y-folder-page-source.json" \
    "$ARTIFACTS/grid-cancel-active-neutral-point.json")" ||
    fail G-GRID-DRAG-CANCEL "no actual neutral region in the active first page"
read -r grid_neutral_x grid_neutral_y <<EOF
$neutral_coordinates
EOF
xdotool mousemove --window "$WID" "$grid_neutral_x" "$grid_neutral_y"
grid_cancel_old_settle
grid_neutral_wait=$((grid_peek_end - $(date +%s)))
if [ "$grid_neutral_wait" -lt 0 ] ||
    ! cstate ".client_dnd_active == true and .overview_open and .overview_app_grid and (.locked == false) and (.pointer_position == [$grid_neutral_x, $grid_neutral_y])" "real folder drag active at observed neutral point" "$grid_neutral_wait"; then
    fail G-GRID-DRAG-CANCEL "native drag never reached the active neutral point"
fi
grid_cancel_dump "$ARTIFACTS/a11y-folder-page-peek.json" ||
    fail G-GRID-DRAG-CANCEL "active neutral dump failed"
scrot "$ARTIFACTS/11h-folder-page-peek.png" >/dev/null
snapshot_state "$CSTATE" "$ARTIFACTS/grid-cancel-before-escape.json"
"$PY" "$ROOT/scripts/lib/tuna_grid_cancel_proof.py" neutral-check \
    "$grid_cancel_pid" "$grid_cancel_start" "$ARTIFACTS/a11y-folder-page-peek.json" \
    "$ARTIFACTS/grid-cancel-before-escape.json" "$grid_neutral_x" "$grid_neutral_y" \
    "$ARTIFACTS/a11y-folder-page-source.json" "$ARTIFACTS/grid-cancel-neutral-admission.json" || fail G-GRID-DRAG-CANCEL "active neutral pointer or first page not observed"
[ "$(gsettings get org.gnome.shell app-picker-layout)" = "$folder_layout_before" ] || fail G-GRID-DRAG-CANCEL "preview already committed layout"
grid_cancel_before_frame="$(jq -er .rendered_frames "$ARTIFACTS/grid-cancel-before-escape.json")" || fail G-GRID-DRAG-CANCEL "drag frame missing"
grid_cancel_before_keys="$(jq -er .seat_pressed_key_count "$ARTIFACTS/grid-cancel-before-escape.json")" || fail G-GRID-DRAG-CANCEL "held-key baseline missing"
xdotool key Escape
if [ "$GRID_CANCEL_OLD_NEGATIVE" = 1 ]; then
    # Test-only old-source discriminator. The default/full gate NEVER accepts
    # overview close, and this branch requires the exact live old tuple above.
    cstate ".client_dnd_active == true and .overview_open == false and (.locked == false) and (.rendered_frames > $grid_cancel_before_frame)" "old drag retained before release" || fail G-GRID-DRAG-OLD-NEG "reviewed old source did not reproduce Escape routing failure"
    snapshot_state "$CSTATE" "$ARTIFACTS/grid-cancel-old-before-release.json"
    scrot "$ARTIFACTS/grid-cancel-old-before-release.png" >/dev/null
    gsettings get org.gnome.shell app-picker-layout > "$ARTIFACTS/grid-cancel-old-layout-before-release.txt"
    "$PY" - "$ROOT" "$ARTIFACTS/grid-cancel-before-escape.json" "$ARTIFACTS/grid-cancel-old-before-release.json" <<'PY_GRID_OLD'
import importlib.util, json, pathlib, sys
root, before, after = map(pathlib.Path, sys.argv[1:])
spec = importlib.util.spec_from_file_location("comparison", root / "scripts/lib/grid_cancel_comparison.py")
contract = importlib.util.module_from_spec(spec)
spec.loader.exec_module(contract)
contract.old_negative(json.loads(before.read_text()), json.loads(after.read_text()))
PY_GRID_OLD
    pass G-GRID-DRAG-OLD-NEG "exact observation-only old source retained native drag while closing grid; button still held"
    # Exit/cleanup without releasing the button; preserve pre-release evidence.
    exit 0
fi
# The source must retire while the button is STILL held. Overview close/reopen
# cannot stand in for cancellation, and mouseup must not complete an old offer.
# xdotool's Escape release reaches the seat after its press cancels the drag,
# so wait for the held-key count to return to its baseline too.
cstate ".client_dnd_active == false and .overview_open and .overview_app_grid and (.locked == false) and (.rendered_frames > $grid_cancel_before_frame) and (.seat_pressed_key_count == $grid_cancel_before_keys)" "folder cancellation before release" || fail G-GRID-DRAG-CANCEL "Escape failed to cancel native drag while keeping grid open"
snapshot_state "$CSTATE" "$ARTIFACTS/grid-cancel-before-release.json"
scrot "$ARTIFACTS/grid-cancel-before-release.png" >/dev/null
# GTK hears cancel asynchronously and removes preview widgets during traversal.
# Reject an inconsistent tree, then wait for a fresh complete owner-bound tree
# within the existing budget, with the pointer button still held.
end=$(($(date +%s) + 5))
until grid_cancel_dump "$ARTIFACTS/a11y-folder-before-release.json" &&
    showing "$ARTIFACTS/a11y-folder-before-release.json" "Next Page" &&
    ! showing "$ARTIFACTS/a11y-folder-before-release.json" "Next page preview"; do
    [ "$(date +%s)" -le "$end" ] ||
        fail G-GRID-DRAG-CANCEL "complete cancellation tree did not restore arrow before release"
    sleep 0.3
done
showing "$ARTIFACTS/a11y-folder-before-release.json" "Next Page" || fail G-GRID-DRAG-CANCEL "GTK drag cleanup did not restore arrow before release"
if showing "$ARTIFACTS/a11y-folder-before-release.json" "Next page preview"; then fail G-GRID-DRAG-CANCEL "GTK drag preview remains before release"; fi
xdotool mouseup 1
sleep 1
xdotool mousemove --window "$WID" $((WIDTH - 6)) "$folder_source_y"
sleep 1.5
grid_cancel_dump "$ARTIFACTS/a11y-folder-page-cancelled.json" || fail G-GRID-DRAG-CANCEL "cancelled dump failed"
showing "$ARTIFACTS/a11y-folder-page-cancelled.json" "Next Page" || fail G-GRID-DRAG-CANCEL "normal Next Page arrow did not return"
for name in "Previous Page" "Next page preview" "Previous page preview"; do
    if showing "$ARTIFACTS/a11y-folder-page-cancelled.json" "$name"; then
        fail G-GRID-DRAG-CANCEL "cancelled drag left '$name' visible or a timer turned the page"
    fi
done
gsettings get org.gnome.shell app-picker-layout > "$ARTIFACTS/grid-cancel-layout-after.txt"
"$PY" "$ROOT/scripts/lib/tuna_grid_cancel_proof.py" \
    "$ARTIFACTS/grid-cancel-before-escape.json" "$ARTIFACTS/grid-cancel-before-release.json" \
    "$ARTIFACTS/grid-cancel-layout-before.txt" "$ARTIFACTS/grid-cancel-layout-after.txt" || \
    fail G-GRID-DRAG-CANCEL "native cancellation evidence or saved layout invalid"
xdotool key Escape
cstate '.overview_open == false and .client_dnd_active == false' "ordinary Escape closes overview" || fail G-GRID-DRAG-CANCEL "ordinary Escape no longer closes overview"
xdotool key super+a
cstate '.overview_open and .overview_app_grid' "grid reopened after ordinary Escape" || fail G-GRID-DRAG-CANCEL "grid did not reopen"
pass G-GRID-DRAG-CANCEL "native cancel before release preserves layout; subsequent ordinary Escape closes overview"
if [ "$GRID_CANCEL_ONLY" = 1 ]; then exit 0; fi
# Restore page two for the existing app-drag proof's Previous Page action.
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-folder-page-next.json" 20 \
    --press "Next Page" || fail G-GRID-DRAG-CANCEL "could not return to page two"
sleep 1

# GNOME's page switching while dragging: an app held against the grid's
# edge turns the page (no arrow to press mid-drag).
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-back.json" 20 \
    --press "Previous Page" || fail G-GRID-DRAG-PAGE "could not press Previous Page"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-page-source.json" 20 || fail G-GRID-DRAG-PAGE "source dump failed"
grid_origin tuna-shell-appgrid
page_source="$(jq -r '[.[] | select(.showing and .role == "table cell")][0].name' "$ARTIFACTS/a11y-grid-page-source.json")"
grid_coordinates="$(grid_point "$ARTIFACTS/a11y-grid-page-source.json" "$page_source")" || fail G-GRID-DRAG-PAGE "source tile has no actual bounds"
read -r page_source_x page_source_y <<EOF
$grid_coordinates
EOF
xdotool mousemove --window "$WID" "$page_source_x" "$page_source_y"
sleep 0.3
xdotool mousedown 1
sleep 0.1
# Deliver distinct held-pointer samples so GTK recognizes the drag before
# we inspect its preview; an immediate press/jump can remain a button press.
for step in $(seq 1 6); do
    xdotool mousemove --window "$WID" $((page_source_x + step * 10)) "$page_source_y"
    sleep 0.05
done
# Wait for the drag's hint, then for its icons to finish sliding in.
a11y_settled "$ARTIFACTS/a11y-grid-page-peek.json" 'select(any(.[]; .showing and .name == "Next page preview")) | [.[] | select(.showing and .role == "image" and (.name | startswith("Tuna Page App"))) | .bounds] | select(length > 0)' ||
    fail G-GRID-PAGE-PEEK "next page hint missing or never settled during drag"
scrot "$ARTIFACTS/11h-grid-page-peek.png" >/dev/null
showing "$ARTIFACTS/a11y-grid-page-peek.json" "Next page preview" || fail G-GRID-PAGE-PEEK "next page hint missing during drag"
jq -e 'any(.[]; .showing and .role == "image" and (.name | startswith("Tuna Page App")))' "$ARTIFACTS/a11y-grid-page-peek.json" >/dev/null || fail G-GRID-PAGE-PEEK "neighboring page icons did not enter the hint"
# GNOME's hint is a tenth of the grid; wider, it covers tiles and turns
# the page under a pointer that is only crossing them.
grid_layer_width="$(jq '.layers[] | select(.namespace == "tuna-shell-appgrid") | .rect[2]' "$CSTATE")"
jq -e --argjson grid "$grid_layer_width" 'all(.[] | select(.showing and (.name | endswith("page preview"))); .bounds[2] > 0 and .bounds[2] <= ($grid / 10 | floor))' "$ARTIFACTS/a11y-grid-page-peek.json" >/dev/null ||
    fail G-GRID-PAGE-PEEK "the page hint is wider than a tenth of the grid"
peek_rect="$(jq -r --argjson ox "$grid_origin_x" --argjson oy "$grid_origin_y" '.[] | select(.showing and .name == "Next page preview") | .bounds | "\(.[0] + $ox) \(.[1] + $oy) \(.[2]) \(.[3])"' "$ARTIFACTS/a11y-grid-page-peek.json" | head -1)"
# shellcheck disable=SC2086
set -- $peek_rect
ffmpeg -nostdin -loglevel error -y -i "$ARTIFACTS/11h-grid-page-peek.png" -vf "crop=$3:$4:$1:$2,format=gray" -f rawvideo "$ARTIFACTS/grid-page-peek.gray" || fail G-GRID-PAGE-PEEK "could not inspect hint pixels"
"$PY" -c 'import sys; data=open(sys.argv[1], "rb").read(); sys.exit(0 if sum(pixel > 150 for pixel in data) > 20 else 1)' "$ARTIFACTS/grid-page-peek.gray" || fail G-GRID-PAGE-PEEK "hint contains no visible icon or label pixels"
pass G-GRID-PAGE-PEEK "neighboring page icons slide into the 10% hint over 150ms and paint real pixels"
for i in $(seq 1 20); do
    xdotool mousemove --window "$WID" $((page_source_x + 60 + (WIDTH - 6 - page_source_x - 60) * i / 20)) "$page_source_y"
    sleep 0.03
done
sleep 0.8
scrot "$ARTIFACTS/11h-grid-drag-edge.png" >/dev/null
xdotool mouseup 1
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-drag-page.json" 20 ||
    fail G-GRID-DRAG-PAGE "accessibility dump failed"
showing "$ARTIFACTS/a11y-grid-drag-page.json" "Previous Page" ||
    fail G-GRID-DRAG-PAGE "holding a dragged app at the edge did not turn the page"
pass G-GRID-DRAG-PAGE "an app dragged against the grid's edge turns the page, as GNOME's grid does"
for name in "Next page preview" "Previous page preview"; do
    if showing "$ARTIFACTS/a11y-grid-drag-page.json" "$name"; then
        fail G-GRID-DRAG-END "completed app drag left '$name' visible"
    fi
done
# Keep the pointer at the edge beyond the dwell period after releasing it.
# A stale timer must not take us back to page one or resume preview mode.
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-drag-ended.json" 20 || fail G-GRID-DRAG-END "ended dump failed"
showing "$ARTIFACTS/a11y-grid-drag-ended.json" "Previous Page" || fail G-GRID-DRAG-END "completed drag kept paging after release"
for name in "Next page preview" "Previous page preview"; do
    if showing "$ARTIFACTS/a11y-grid-drag-ended.json" "$name"; then
        fail G-GRID-DRAG-END "completed drag restored '$name' after release"
    fi
done
pass G-GRID-DRAG-END "real app drag completion restores arrows and leaves no delayed preview or edge timer"
tuna_gsettings_set org.gnome.desktop.app-folders folder-children "$grid_original_folders"
sleep 1
xdotool key Escape
cstate '.overview_open | not' "closed" || { xdotool key Escape; cstate '.overview_open | not' "closed" || fail G-APP-GRID-PAGES "overview stayed open"; }
rm -f "$XDG_DATA_HOME"/applications/tuna-page-*.desktop
sleep 1.5

folder_dnd_proof

grid_hover_proof
grid_on_demand_proof
# Moving an item to another page leaves its old page short; a catalog
# rebuild must respect those saved page boundaries instead of flattening.
"$PY" "$ROOT/scripts/lib/grid-target-settled-tests.py" >"$ARTIFACTS/grid-target-settled-tests.log" 2>&1 ||
    fail G-GRID-SHORT-PAGES "settled target negative controls failed"
tuna_gsettings_set org.gnome.shell app-picker-layout "[{'tuna-move-One.desktop': <{'position': <0>}>, 'tuna-move-Three.desktop': <{'position': <1>}>}, {'tuna-move-Two.desktop': <{'position': <0>}>}]"
printf '[Desktop Entry]\nName=ZZZ Rebuild Probe\nExec=true\nType=Application\n' >"$XDG_DATA_HOME/applications/tuna-grid-rebuild.desktop"
sleep 1.5
xdotool key super+a
cstate '.overview_open and .overview_app_grid' "short page setup" || fail G-GRID-SHORT-PAGES "app grid missing"
# The probe in the tree proves the rebuild that read the saved pages.
a11y_settled "$ARTIFACTS/a11y-grid-short-before.json" 'select(any(.[]; .name == "ZZZ Rebuild Probe")) | [.[] | select(.showing and (.role == "push button" or .role == "button") and .name == "AAA Move Three")][0].bounds | select(. != null)' ||
    fail G-GRID-SHORT-PAGES "setup grid never settled"
grid_origin
grid_shown "$ARTIFACTS/a11y-grid-short-before.json" "AAA Move Three" || fail G-GRID-SHORT-PAGES "source missing from first page"
if grid_shown "$ARTIFACTS/a11y-grid-short-before.json" "AAA Move Two"; then fail G-GRID-SHORT-PAGES "saved second page was flattened"; fi
grid_origin
grid_coordinates="$(grid_point "$ARTIFACTS/a11y-grid-short-before.json" "AAA Move Three")" || fail G-GRID-SHORT-PAGES "source tile bounds missing"
read -r source_x source_y <<EOF
$grid_coordinates
EOF
xdotool mousemove --window "$WID" "$source_x" "$source_y"
sleep 0.3
xdotool mousedown 1
sleep 0.1
for step in $(seq 1 6); do
    xdotool mousemove --window "$WID" $((source_x + step * 10)) "$source_y"
    sleep 0.05
done
# The drag starts once GTK sees the held pointer pass its threshold, which
# a loaded runner can deliver after these steps: bump the edge only then.
a11y_until "$ARTIFACTS/a11y-grid-short-drag.json" 'any(.[]; .showing and .name == "Next page preview")' ||
    fail G-GRID-SHORT-PAGES "the drag did not start"
xdotool mousemove --window "$WID" $((WIDTH - 6)) 330
# Observe the owned target while keeping the drag at the page edge. A
# merely visible tile can still move 21px before release, turning +4px
# reorder into an OnIcon folder drop. Require fully onscreen fresh bounds
# unchanged for 200ms, with one absolute 10s deadline (including AT-SPI).
grid_target_pid="$(pgrep -P "$COMPOSITOR_PID" -x tuna-shell-gtk | head -1 || true)"
[ -n "$grid_target_pid" ] || fail G-GRID-SHORT-PAGES "owned shell PID missing"
grid_coordinates="$("$PY" "$ROOT/scripts/lib/grid-target-settled.py" \
    --dump "$ROOT/scripts/lib/tuna-a11y-dump.py" --out "$ARTIFACTS/a11y-grid-short-target.json" \
    --receipt "$ARTIFACTS/grid-short-target-settled.json" --name "AAA Move Two" \
    --pid "$grid_target_pid" --origin "$grid_origin_x" "$grid_origin_y" \
    --viewport "$WIDTH" "$HEIGHT" --timeout 10)" ||
    fail G-GRID-SHORT-PAGES "owned second-page target did not settle within 10s at the edge"
read -r target_x target_y <<EOF
$grid_coordinates
EOF
xdotool mousemove --window "$WID" "$target_x" "$target_y"
sleep 0.35
xdotool mouseup 1
short_end=$(($(date +%s) + 10))
until "$PY" -c 'from gi.repository import Gio; import json; pages=Gio.Settings.new("org.gnome.shell").get_value("app-picker-layout").unpack(); print(json.dumps([sorted(page, key=lambda key: page[key]["position"]) for page in pages]))' >"$ARTIFACTS/grid-short-pages.json" &&
    jq -e '.[0] == ["tuna-move-One.desktop"] and .[1][0:2] == ["tuna-move-Three.desktop", "tuna-move-Two.desktop"]' "$ARTIFACTS/grid-short-pages.json" >/dev/null; do
    [ "$(date +%s)" -lt "$short_end" ] || fail G-GRID-SHORT-PAGES "cross-page move did not leave the source short"
    sleep 0.2
done
# Another installed entry changes the catalog. The grid lists the catalog
# as the overview opens, so reopen it and wait for the entry: a rebuild
# that must keep the saved short page.
printf '[Desktop Entry]\nName=ZZZ Rebuild Probe Two\nExec=true\nType=Application\n' >"$XDG_DATA_HOME/applications/tuna-grid-rebuild-two.desktop"
xdotool key Escape
cstate '.overview_open | not' "short grid closed for the rebuild" || fail G-GRID-SHORT-PAGES "overview stayed open"
xdotool key super+a
cstate '.overview_open and .overview_app_grid' "short grid reopened" || fail G-GRID-SHORT-PAGES "app grid missing after reopening"
a11y_settled "$ARTIFACTS/a11y-grid-short-rebuilt.json" 'select(any(.[]; .name == "ZZZ Rebuild Probe Two")) | [.[] | select(.showing and (.role == "push button" or .role == "button") and .name == "AAA Move One")][0].bounds | select(. != null)' ||
    fail G-GRID-SHORT-PAGES "the rebuilt grid never showed the new entry"
grid_shown "$ARTIFACTS/a11y-grid-short-rebuilt.json" "AAA Move One" || fail G-GRID-SHORT-PAGES "short first page lost its item"
if grid_shown "$ARTIFACTS/a11y-grid-short-rebuilt.json" "AAA Move Two" || grid_shown "$ARTIFACTS/a11y-grid-short-rebuilt.json" "AAA Move Three"; then fail G-GRID-SHORT-PAGES "rebuilding filled the short first page"; fi
pass G-GRID-SHORT-PAGES "a cross-page drag leaves its source short and the saved boundary survives a catalog rebuild"
xdotool key Escape
cstate '.overview_open | not' "short grid closed" || fail G-GRID-SHORT-PAGES "overview stayed open"
tuna_gsettings_reset org.gnome.shell app-picker-layout
rm -f "$XDG_DATA_HOME"/applications/tuna-grid-rebuild*.desktop
rm -f "$XDG_DATA_HOME"/applications/tuna-move-*.desktop
sleep 1.5

# Search providers (#57): a D-Bus provider's result lists under the
# apps, and clicking it hands the result back to the provider.
xdotool key Super_L
cstate '.overview_open' "overview" || fail G-SEARCH-PROVIDER "overview did not reopen"
sleep 1
xdotool type --delay 40 "report"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-provider.json" 20 ||
    fail G-SEARCH-PROVIDER "accessibility dump failed"
scrot "$ARTIFACTS/10b-search-provider.png" >/dev/null
showing "$ARTIFACTS/a11y-provider.json" "Quarterly Report.odt" ||
    fail G-SEARCH-PROVIDER "the provider's result is not listed"
pass G-SEARCH-PROVIDER "typing lists a D-Bus search provider's result"
cstate '.overview_search' "search view" ||
    fail G-SEARCH-VIEW "the compositor kept the workspace view during search"
cstate '.overview_search and .overview_motion.search == 1' "search fade settled" ||
    fail G-SEARCH-VIEW "the workspace view did not finish fading out for search"
pass G-SEARCH-VIEW "search results fade the workspace view out"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-provider-press.json" 20 \
    --press "Quarterly Report.odt" || fail G-SEARCH-ACTIVATE "could not press the result"
end=$(($(date +%s) + 10))
until [ -s "$SEARCH_MARKER" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q "^activate doc-1 report" "$SEARCH_MARKER" 2>/dev/null ||
    fail G-SEARCH-ACTIVATE "ActivateResult never reached the provider"
cstate '.overview_open | not' "closed" || fail G-SEARCH-ACTIVATE "overview stayed open"
cstate '.overview_search | not' "search reset" ||
    fail G-SEARCH-ACTIVATE "search state outlived the overview"
pass G-SEARCH-ACTIVATE "clicking a provider result activates it and closes the overview"

# The providers are loaded again when their settings change
# (remoteSearch.js `_reloadRemoteProviders`), as for a store such as
# Bazaar switched on in Settings or installed after login.

# Search for "report" and dump the results: GATE DUMP [FILTER [SHOT]]. With
# a jq FILTER, dump again until it holds, for at most 10 s; the caller's own
# check then reads the last dump. SHOT names a screenshot.
provider_reload_search() {
    xdotool key Super_L
    cstate '.overview_open' "overview" || fail "$1" "overview did not reopen"
    sleep 1
    xdotool type --delay 40 "report"
    cstate '.overview_search' "search view" || fail "$1" "the overview did not search"
    sleep 1.5
    if [ -n "${3:-}" ]; then
        a11y_until "$ARTIFACTS/$2.json" "$3" 10 || true
    else
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/$2.json" 20 ||
            fail "$1" "accessibility dump failed"
    fi
    if [ -n "${4:-}" ]; then scrot "$ARTIFACTS/$4" >/dev/null; fi
    xdotool key Escape
    if ! cstate '.overview_open | not' "closed" 3; then
        xdotool key Escape
        cstate '.overview_open | not' "closed" || fail "$1" "overview would not close"
    fi
}
tuna_gsettings_set org.gnome.desktop.search-providers disabled "['tuna-probe.desktop']"
sleep 1
provider_reload_search G-SEARCH-PROVIDER-RELOAD a11y-provider-off
hidden "$ARTIFACTS/a11y-provider-off.json" "Quarterly Report.odt" ||
    fail G-SEARCH-PROVIDER-RELOAD "the provider still answered after it was switched off"
tuna_gsettings_reset org.gnome.desktop.search-providers disabled
sleep 1
provider_reload_search G-SEARCH-PROVIDER-RELOAD a11y-provider-on
showing "$ARTIFACTS/a11y-provider-on.json" "Quarterly Report.odt" ||
    fail G-SEARCH-PROVIDER-RELOAD "the provider did not come back when switched on"
pass G-SEARCH-PROVIDER-RELOAD "search providers follow org.gnome.desktop.search-providers without a restart"

# The other three keys GNOME Settings writes, live (remoteSearch.js
# `loadRemoteSearchProviders`). The second provider is DefaultDisabled, and
# by default providers are listed by desktop id: tuna-probe, tuna-x-probe.

# Whether result $2 is drawn wholly above result $3 in the dump $1.
provider_result_above() {
    jq -e --arg above "$2" --arg below "$3" '
        def row($n): [.[] | select(.showing and .name == $n and (.role == "button" or .role == "push button"))
            | .bounds | select(. != null and .[3] > 0)][0];
        row($above) as $a | row($below) as $b |
        $a != null and $b != null and $a[1] + $a[3] <= $b[1]' "$1" >/dev/null
}
PROVIDER_ONE="Quarterly Report.odt"
PROVIDER_TWO="Second Report.odt"
provider_one_shows='any(.[]; .showing and .name == "Quarterly Report.odt")'
provider_both_show="$provider_one_shows"' and any(.[]; .showing and .name == "Second Report.odt")'
provider_settings_default() {
    provider_reload_search G-SEARCH-PROVIDER-SETTINGS "$1" "$provider_one_shows"
    showing "$ARTIFACTS/$1.json" "$PROVIDER_ONE" ||
        fail G-SEARCH-PROVIDER-SETTINGS "$2: the first provider's result is not listed"
    hidden "$ARTIFACTS/$1.json" "$PROVIDER_TWO" ||
        fail G-SEARCH-PROVIDER-SETTINGS "$2: a DefaultDisabled provider answered"
}
# DUMP ABOVE BELOW WHEN [SHOT]: both results, in that order.
provider_settings_order() {
    provider_reload_search G-SEARCH-PROVIDER-SETTINGS "$1" "$provider_both_show" "${5:-}"
    for provider_result in "$PROVIDER_ONE" "$PROVIDER_TWO"; do
        showing "$ARTIFACTS/$1.json" "$provider_result" ||
            fail G-SEARCH-PROVIDER-SETTINGS "$4: $provider_result is not listed"
    done
    provider_result_above "$ARTIFACTS/$1.json" "$2" "$3" ||
        fail G-SEARCH-PROVIDER-SETTINGS "$4: $2 is not above $3"
}
grep -q ready "$ARTIFACTS/provider-two.log" ||
    fail G-SEARCH-PROVIDER-SETTINGS "the second provider did not start"
provider_settings_default a11y-provider-defaults "with default settings"
tuna_gsettings_set org.gnome.desktop.search-providers enabled "['tuna-x-probe.desktop']"
sleep 1
provider_settings_order a11y-provider-enabled "$PROVIDER_ONE" "$PROVIDER_TWO" "with enabled set"
tuna_gsettings_set org.gnome.desktop.search-providers sort-order "['tuna-x-probe.desktop']"
sleep 1
provider_settings_order a11y-provider-sorted "$PROVIDER_TWO" "$PROVIDER_ONE" "with sort-order set" 10c-search-provider-order.png
tuna_gsettings_set org.gnome.desktop.search-providers disable-external true
sleep 1
provider_reload_search G-SEARCH-PROVIDER-SETTINGS a11y-provider-external-off
for provider_result in "$PROVIDER_ONE" "$PROVIDER_TWO"; do
    hidden "$ARTIFACTS/a11y-provider-external-off.json" "$provider_result" ||
        fail G-SEARCH-PROVIDER-SETTINGS "with disable-external set: $provider_result is still listed"
done
tuna_gsettings_reset org.gnome.desktop.search-providers disable-external
sleep 1
provider_settings_order a11y-provider-external-on "$PROVIDER_TWO" "$PROVIDER_ONE" "with disable-external reset"
for provider_key in enabled sort-order disable-external; do
    tuna_gsettings_reset org.gnome.desktop.search-providers "$provider_key"
done
sleep 1
provider_settings_default a11y-provider-reset "after resetting every key"
pass G-SEARCH-PROVIDER-SETTINGS "enabled, sort-order and disable-external change the overview's provider results without a restart"

xdotool key Super_L
cstate '.overview_open' "overview" || fail G-OV-APPGRID "overview did not reopen"
sleep 1
grid_slide_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid.json" 20 --press "Show Apps" ||
    fail G-OV-APPGRID "could not press Show Apps"
showing "$ARTIFACTS/a11y-grid.json" "Tuna Probe" ||
    fail G-OV-APPGRID "app grid does not list installed apps"
cstate '.overview_app_grid and .overview_motion.last_morph.cause == "app-grid" and .overview_motion.last_morph.curve == "ease-out-sine" and .overview_motion.last_morph.duration_ms == 250' "picker to grid morph" ||
    fail G-OV-APPGRID "the window picker did not ease into the app grid (250 ms out-sine)"
# GNOME keeps the workspace strip above the app display: the shell's grid
# surface starts at or below every card the compositor draws (himachal,
# 1920x1200, drew the strip over the first icon row).
cstate '.overview_app_grid and (.workspace_cards | length) > 0 and ([.layers[] | select(.namespace == "tuna-shell-appgrid")] | length) > 0 and ([.workspace_cards[] | .rect[1] + .rect[3]] | max) <= ([.layers[] | select(.namespace == "tuna-shell-appgrid") | .rect[1]] | first)' "workspace strip above the grid" ||
    fail G-OV-APPGRID "the workspace strip overlaps the app grid"
# GNOME 51 draws the app grid's cards square: its clip radius ends at 0.
cstate '.overview_app_grid and .overview_motion.card_radius == 0' "square app grid card" ||
    fail G-OV-APPGRID "the app grid card's corners are not square: $(jq -c .overview_motion.card_radius "$CSTATE")"
# The grid's surface reaches the monitor's bottom; the dash draws over it.
cstate '([.layers[].namespace] | index("tuna-shell-appgrid")) as $grid | ([.layers[].namespace] | index("tuna-shell-dash")) as $dash | $grid != null and $dash != null and $grid < $dash' "dash above the app grid" ||
    fail G-OV-APPGRID "the app grid is stacked over the dash"
# GNOME's app display rises from below the monitor over 250 ms
# ease-out-sine and goes back, at full opacity (overviewControls.js
# `_getAppDisplayBoxForState`; overview-transitions-reference.json).
log_wait "$grid_slide_mark" "grid-anim grid-slide-rest shown=true opacity=1.000 dy=0.0" ||
    fail G-OV-APPGRID "the app grid never slid into place"
log_has "$grid_slide_mark" "grid-anim grid-slide in start from=568.0 to=0.0 ms=250 motion=full" ||
    fail G-OV-APPGRID "Show Apps did not slide the grid over 250 ms"
scrot "$ARTIFACTS/11-app-grid.png" >/dev/null
grid_press() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-slide.json" 20 --press "Show Apps" ||
        { real_clock; fail G-OV-APPGRID "could not press Show Apps"; }
}
grid_traced() {
    for grid_line in "$@"; do
        log_wait "$grid_slide_mark" "grid-anim $grid_line" ||
            { real_clock; fail G-OV-APPGRID "no trace: $grid_line"; }
    done
}
# Start, progress and settle both ways at exact delays on the frozen
# proof clock: `dy` is how far below its place the grid is drawn.
anim_clock 0
cstate '.animation_clock_manual' "frozen grid-slide clock" ||
    fail G-OV-APPGRID "the clock file did not freeze animation time"
grid_slide_mark="$(log_mark)"
grid_press
grid_traced "grid-slide out start from=0.0 to=568.0 ms=250 motion=full clock=manual"
anim_clock 125
grid_traced "grid-slide frame dy=401.6"
anim_clock 250
grid_traced "grid-slide-rest shown=false opacity=1.000 dy=0.0"
grid_slide_mark="$(log_mark)"
grid_press
grid_traced "grid-slide in start from=568.0 to=0.0 ms=250 motion=full clock=manual"
anim_clock 375
grid_traced "grid-slide frame dy=166.4"
anim_clock 500
grid_traced "grid-slide-rest shown=true opacity=1.000 dy=0.0"
real_clock || fail G-OV-APPGRID "removing the clock file did not resume real time"
# Reduced Motion does not slide: the grid fades, out over 400 ms and in
# over 400 ms after 100 ms (AppDisplay animateSwitch).
motion_policy FadesOnly
sleep 0.3
grid_slide_mark="$(log_mark)"
grid_press
grid_traced "grid-fade-out start ms=400 motion=fade-only" "grid-fade-out settle"
grid_press
grid_traced "grid-fade-in start ms=500 motion=fade-only" "grid-fade-in settle"
grid_fade_ms="$(settle_ms "$grid_slide_mark" grid-fade-in)"
[ "${grid_fade_ms:-0}" -ge 490 ] || fail G-GRID-FADE "the grid fade settled after ${grid_fade_ms:-?} ms, not 500"
! log_has "$grid_slide_mark" "grid-anim grid-slide" || fail G-OV-APPGRID "Reduced Motion slid the grid"
pass G-GRID-FADE "Reduced Motion fades the grid in over GNOME's 400 ms after a 100 ms delay instead of sliding it"
motion_policy Off
sleep 0.3
grid_slide_mark="$(log_mark)"
grid_press
grid_traced "grid-fade-out instant motion=off"
grid_press
grid_traced "grid-fade-in instant motion=off"
! log_has "$grid_slide_mark" "grid-anim grid-slide" || fail G-OV-APPGRID "animations off slid the grid"
motion_policy Full
sleep 0.3
pass G-OV-APPGRID "Show Apps eases the window picker into the app grid, the workspace strip above it and the dash over it; the grid slides up from below the monitor and back over 250 ms ease-out-sine, fades under Reduced Motion and is instant with animations off"
xdotool key Escape

# App folders, from GNOME's own keys.
xdotool key Escape
if ! cstate '.overview_open | not' "closed" 3; then
    xdotool key Super_L
    cstate '.overview_open | not' "closed" || fail G-APP-FOLDERS "overview would not close"
fi
FOLDER=org.gnome.desktop.app-folders.folder:/org/gnome/desktop/app-folders/folders/ProbeTools/
tuna_gsettings_set org.gnome.desktop.app-folders folder-children "['ProbeTools']"
tuna_gsettings_set "$FOLDER" name 'Probe Tools'
tuna_gsettings_set "$FOLDER" apps "['tuna-probe.desktop']"
xdotool key Super_L
cstate '.overview_open' "overview" || fail G-APP-FOLDERS "overview did not open"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-folders.json" 20 --press "Show Apps" ||
    fail G-APP-FOLDERS "could not press Show Apps"
showing "$ARTIFACTS/a11y-folders.json" "Probe Tools" ||
    fail G-APP-FOLDERS "the grid has no Probe Tools folder"
if showing "$ARTIFACTS/a11y-folders.json" "Tuna Probe"; then
    fail G-APP-FOLDERS "a foldered app still shows loose in the grid"
fi
# Mutate root and child settings while the same app grid remains open.
folder_watch_pid="$(pgrep -P "$COMPOSITOR_PID" -x tuna-shell-gtk)"
case "$folder_watch_pid" in *[!0-9]*|'') fail G-APP-FOLDERS "GTK child PID is not unique" ;; esac
folder_watch_observe() {
    timeout --kill-after=2s 10s "$PY" "$ROOT/scripts/lib/gtk-folder-watch-proof.py" --pid "$folder_watch_pid" \
        --parent "$COMPOSITOR_PID" --binary "$privacy_expected_shell" \
        --output "$ARTIFACTS/folder-watch-$1.json" --present "$2" --absent "$3" || \
        fail G-APP-FOLDERS "live settings change did not update the owned grid: $1"
}
tuna_gsettings_set "$FOLDER" name 'Probe Tools Live'
folder_watch_observe rename 'Probe Tools Live' 'Probe Tools'
tuna_gsettings_set "$FOLDER" apps "[]"
folder_watch_observe child-remove 'Tuna Probe' 'Probe Tools Live'
tuna_gsettings_set "$FOLDER" apps "['tuna-probe.desktop']"
folder_watch_observe child-readd 'Probe Tools Live' 'Tuna Probe'
tuna_gsettings_set org.gnome.desktop.app-folders folder-children "[]"
folder_watch_observe remove 'Tuna Probe' 'Probe Tools Live'
tuna_gsettings_set "$FOLDER" name 'Probe Tools'
tuna_gsettings_set org.gnome.desktop.app-folders folder-children "['ProbeTools']"
folder_watch_observe readd 'Probe Tools' 'Tuna Probe'
folder_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-folder-open.json" 20 --press "Probe Tools" ||
    fail G-APP-FOLDERS "could not open the folder"
# Screenshot the dialog once its zoom has settled.
log_wait "$folder_mark" "grid-anim folder-zoom-in settle" || fail G-FOLDER-ZOOM "the folder dialog's zoom never settled"
sleep 0.3
scrot "$ARTIFACTS/11b-app-folder.png" >/dev/null
showing "$ARTIFACTS/a11y-folder-open.json" "Tuna Probe" ||
    fail G-APP-FOLDERS "the open folder does not show its app"
pass G-APP-FOLDERS "GNOME's app folders group the grid and open to their apps"

# Escape closes the dialog alone, and so does a click on the shade beside
# it.
folder_shade_click() {
    xdotool mousemove --window "$WID" 40 $((HEIGHT / 2)) click 1
}
# GNOME's _zoomAndFadeIn/_zoomAndFadeOut: 200 ms out of the folder's
# icon and back, the icon fading out over the first half and back over
# the last half of the closing.
log_has "$folder_mark" "grid-anim folder-zoom-in start ms=200 motion=full" ||
    fail G-FOLDER-ZOOM "opening did not zoom out of the folder icon over 200 ms"
log_has "$folder_mark" "grid-anim folder-icon start ms=100" ||
    fail G-FOLDER-ZOOM "the folder icon did not fade out over 100 ms"
folder_ms="$(settle_ms "$folder_mark" folder-zoom-in)"
[ "${folder_ms:-0}" -ge 190 ] || fail G-FOLDER-ZOOM "the zoom settled after ${folder_ms:-?} ms, not 200"
folder_mark="$(log_mark)"
xdotool key Escape
log_wait "$folder_mark" "grid-anim folder-zoom-out settle" ||
    fail G-FOLDER-ZOOM "Escape did not zoom the dialog back into the folder icon"
cstate '.overview_open and .overview_app_grid' "app grid under the closed folder" 3 ||
    fail G-FOLDER-ZOOM "Escape in the folder closed the overview"
log_has "$folder_mark" "grid-anim folder-zoom-out start ms=200 motion=full" ||
    fail G-FOLDER-ZOOM "closing did not take 200 ms"
log_has "$folder_mark" "grid-anim folder-icon start ms=200" ||
    fail G-FOLDER-ZOOM "the folder icon did not fade back over the closing's last 100 ms"
sleep 0.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-folder-closed.json" 20 ||
    fail G-FOLDER-ZOOM "accessibility dump failed"
showing "$ARTIFACTS/a11y-folder-closed.json" "Tuna Probe" &&
    fail G-FOLDER-ZOOM "the dialog still showed after its zoom settled"
showing "$ARTIFACTS/a11y-folder-closed.json" "Probe Tools" ||
    fail G-FOLDER-ZOOM "the grid did not stay open under the closed dialog"
# Animations off: the dialog jumps open and shut.
motion_policy Off
folder_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-folder-open-off.json" 20 --press "Probe Tools" ||
    fail G-FOLDER-ZOOM "could not open the folder with animations off"
log_wait "$folder_mark" "grid-anim folder-zoom-in instant motion=off" ||
    fail G-FOLDER-ZOOM "with animations off the dialog still zoomed open"
showing "$ARTIFACTS/a11y-folder-open-off.json" "Tuna Probe" ||
    fail G-FOLDER-ZOOM "with animations off the dialog did not show its app"
folder_mark="$(log_mark)"
folder_shade_click
log_wait "$folder_mark" "grid-anim folder-zoom-out instant motion=off" ||
    fail G-FOLDER-ZOOM "with animations off the dialog still zoomed shut"
# Reduced Motion: the shade, dialog and icon still fade over 200 ms, but
# nothing zooms (the zoom part settles at once).
motion_policy FadesOnly
folder_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-folder-open-reduced.json" 20 --press "Probe Tools" ||
    fail G-FOLDER-ZOOM "could not open the folder with Reduced Motion"
log_wait "$folder_mark" "grid-anim folder-zoom-in start ms=200 motion=fade-only" ||
    fail G-FOLDER-ZOOM "Reduced Motion dropped the dialog's fade"
log_wait "$folder_mark" "grid-anim folder-zoom-in settle" ||
    fail G-FOLDER-ZOOM "the Reduced Motion fade never settled"
pass G-FOLDER-ZOOM "the folder dialog zooms from and back to its icon over 200 ms; Escape closes it and not the overview; off it jumps, Reduced Motion only fades"

# GNOME's launch animation (zoomOutActor): the launched icon grows to
# three times its size and fades over 250 ms while the overview closes;
# the dialog closes at once rather than zooming back.
motion_policy Full
rm -f "$PROBE_MARKER"
launch_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-folder-launch.json" 20 --press "Tuna Probe" ||
    fail G-LAUNCH-ZOOM "could not press the folder's app"
log_wait "$launch_mark" "grid-anim launch-zoom settle" ||
    fail G-LAUNCH-ZOOM "the launch zoom never settled"
log_has "$launch_mark" "grid-anim launch-zoom start ms=250 motion=full" ||
    fail G-LAUNCH-ZOOM "the launch zoom did not run 250 ms"
# zoomOutActor clones BaseIcon's child, the icon with its label: the
# clone is the tile's drawn icon-and-label box, not an empty frame.
log_has "$launch_mark" "grid-anim launch-zoom clone size=[0-9]*x[0-9]* drawn=[1-9][0-9]*x[1-9][0-9]* label=1" ||
    fail G-LAUNCH-ZOOM "the launch clone was not the tile's drawn icon and label"
launch_ms="$(settle_ms "$launch_mark" launch-zoom)"
[ "${launch_ms:-0}" -ge 240 ] || fail G-LAUNCH-ZOOM "the launch zoom settled after ${launch_ms:-?} ms, not 250"
log_has "$launch_mark" "grid-anim folder-zoom-out" &&
    fail G-LAUNCH-ZOOM "the dialog zoomed back into its icon behind a launch"
anim_end=$(($(date +%s) + 10))
until [ -f "$PROBE_MARKER" ] || [ "$(date +%s)" -gt "$anim_end" ]; do sleep 0.3; done
[ -f "$PROBE_MARKER" ] || fail G-LAUNCH-ZOOM "the folder's app did not launch"
cstate '.overview_open | not' "closed" || fail G-LAUNCH-ZOOM "the overview stayed open after the launch"
sleep 0.5
cstate '.layers | all(.namespace != "tuna-shell-launch-zoom")' "launch zoom gone" ||
    fail G-LAUNCH-ZOOM "the launch zoom's surface outlived its animation"
pass G-LAUNCH-ZOOM "a launch from the grid zooms its icon out over 250 ms and leaves nothing behind"

# GNOME's AppIcon.activate (appDisplay.js:3053-3071): a running app's
# grid tile raises its window and neither launches it again nor zooms;
# Ctrl+click opens a new window (here, shell_app_open_new_window's
# relaunch) with the zoom. A test app with an unfocused window gets a
# visible desktop entry for the gate, then its hidden one back.
running_app="$(jq -r '.focused as $f | [.windows[] | select((.app_id // "") | startswith("tuna-test-"))]
    | group_by(.app_id) | map(select(all(.[]; .id != $f))) | (.[0] // []) | (.[0].app_id // empty)' "$CSTATE")"
[ -n "$running_app" ] || fail G-GRID-ACTIVATE-RUNNING "no unfocused test app window to raise"
running_raise="$(jq -r --arg a "$running_app" '[.windows[] | select(.app_id == $a) | .id] | min' "$CSTATE")"
running_count="$(jq -r --arg a "$running_app" '[.windows[] | select(.app_id == $a)] | length' "$CSTATE")"
running_desktop="$XDG_DATA_HOME/applications/$running_app.desktop"
cp "$running_desktop" "$ARTIFACTS/running-app-hidden.desktop"
RUNNING_MARKER="$ARTIFACTS/running-app-relaunched"
rm -f "$RUNNING_MARKER"
printf '[Desktop Entry]\nName=Tuna Running Probe\nExec=touch %s\nType=Application\n' "$RUNNING_MARKER" >"$running_desktop"
sleep 1.5
# A showing button's centre on the output, from one shell window's own
# nodes ($2: its frame's name) at that window's origin ($4, $5).
frame_point() {
    jq -er --arg frame "$2" --arg name "$3" --argjson ox "$4" --argjson oy "$5" --argjson width "$WIDTH" '
        [foreach .[] as $n (null; if $n.role == "frame" then $n.name else . end; [., $n])]
        | map(select(.[0] == $frame) | .[1]
            | select(.showing and (.role == "push button" or .role == "button") and .name == $name
                and .bounds[2] > 0 and .bounds[3] > 0
                and .bounds[0] + $ox >= 0 and .bounds[0] + $ox + .bounds[2] <= $width))
        | first | .bounds | "\((.[0] + $ox + .[2] / 2) | floor) \((.[1] + $oy + .[3] / 2) | floor)"' "$1"
}
# The tile, on whichever grid page holds it (the dash lists the app too).
running_tile() {
    frame_point "$1" "App Grid" "Tuna Running Probe" "$grid_origin_x" "$grid_origin_y"
}
running_open_grid() {
    xdotool key super+a
    cstate '.overview_open and .overview_app_grid' "app grid" || fail G-GRID-ACTIVATE-RUNNING "Super+A did not show the app grid"
    sleep 1.5
    grid_origin
    running_point=""
    for running_page in 2 3 4; do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-running-grid.json" 20 ||
            fail G-GRID-ACTIVATE-RUNNING "accessibility dump failed"
        running_point="$(running_tile "$ARTIFACTS/a11y-running-grid.json")" && break
        running_point=""
        # Not on this page: turn to the next, if there is one.
        showing "$ARTIFACTS/a11y-running-grid.json" "Page $running_page" || break
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-running-page.json" 20 \
            --press "Page $running_page" >/dev/null || fail G-GRID-ACTIVATE-RUNNING "could not turn to page $running_page"
        sleep 0.5
    done
    [ -n "$running_point" ] || fail G-GRID-ACTIVATE-RUNNING "the running app has no grid tile"
}
running_open_grid
running_mark="$(log_mark)"
# shellcheck disable=SC2086
xdotool mousemove --window "$WID" $running_point click 1
cstate ".focused == $running_raise and (.overview_open | not)" "running app raised" ||
    fail G-GRID-ACTIVATE-RUNNING "clicking the running app's tile did not raise its window and close the overview"
sleep 1.5
cstate "[.windows[] | select(.app_id == \"$running_app\")] | length == $running_count" "no new window" ||
    fail G-GRID-ACTIVATE-RUNNING "clicking the running app's tile opened another window"
[ -e "$RUNNING_MARKER" ] && fail G-GRID-ACTIVATE-RUNNING "clicking the running app's tile launched it again"
log_has "$running_mark" "grid-anim launch-zoom" &&
    fail G-GRID-ACTIVATE-RUNNING "raising a running app drew the launch zoom"
cstate '.layers | all(.namespace != "tuna-shell-launch-zoom")' "no launch zoom" ||
    fail G-GRID-ACTIVATE-RUNNING "raising a running app mapped a launch zoom surface"
# Ctrl+click: can_open_new_window (no SingleMainWindow, no action) and
# open_new_window launches the app again, with the zoom.
running_open_grid
running_mark="$(log_mark)"
xdotool keydown Control_L
sleep 0.3
# shellcheck disable=SC2086
xdotool mousemove --window "$WID" $running_point click 1
sleep 0.3
xdotool keyup Control_L
log_wait "$running_mark" "grid-anim launch-zoom settle" ||
    fail G-GRID-ACTIVATE-RUNNING "Ctrl+click on the running app drew no launch zoom"
anim_end=$(($(date +%s) + 10))
until [ -e "$RUNNING_MARKER" ] || [ "$(date +%s)" -gt "$anim_end" ]; do sleep 0.3; done
[ -e "$RUNNING_MARKER" ] || fail G-GRID-ACTIVATE-RUNNING "Ctrl+click on the running app did not open a new window"
cstate '.overview_open | not' "closed after Ctrl+click" ||
    fail G-GRID-ACTIVATE-RUNNING "the overview stayed open after Ctrl+click"
cp "$ARTIFACTS/running-app-hidden.desktop" "$running_desktop"
sleep 1.5
pass G-GRID-ACTIVATE-RUNNING "a running app's grid tile raises its window without relaunching or zooming; Ctrl+click opens another with the zoom"

# GNOME's dash (dash.js:16-190, 640-780): an app joining the dash zooms
# and fades in over DASH_ANIMATION_TIME 200 ms ease-out-quad and one
# leaving zooms and fades out from where it is drawn; a hovered item's
# label fades in above it over 150 ms after DASH_ITEM_HOVER_TIMEOUT
# 300 ms and out over 100 ms. The shell reads this proof's animation
# clock, so its traced frames (TUNA_DASH_TRACE) are sampled at exact
# delays. Delta has a desktop entry and shows as that app; Epsilon has
# none and shows as its windows.
motion_policy Full
xdotool key Super_L
cstate '.overview_open and .overview_progress == 1' "overview for the dash" ||
    fail G-DASH-MOTION "the overview did not open"
sleep 1
anim_clock 0
cstate '.animation_clock_manual' "frozen dash clock" ||
    fail G-DASH-MOTION "the clock file did not freeze animation time"
dash_clock=0
# Move the frozen animation clock on by $1 ms.
dash_after() {
    dash_clock=$((dash_clock + $1))
    anim_clock "$dash_clock"
}
# Map test window $1 ($2: its colour); dash_key names its dash item.
dash_window() {
    dash_windows=$(jq '.windows | length' "$CSTATE")
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "$1" "$2" \
        >"$ARTIFACTS/window-dash-$1.log" 2>&1 &
    dash_pid=$!
    cstate "(.windows | length) == $((dash_windows + 1))" "$1 mapped" ||
        fail G-DASH-MOTION "$1 never mapped"
    dash_app="tuna-test-$(echo "$1" | tr '[:upper:]' '[:lower:]')"
    dash_key="windows:$dash_app"
    [ ! -f "$XDG_DATA_HOME/applications/$dash_app.desktop" ] || dash_key="app:$dash_app"
    cstate '.overview_open' "overview kept" || fail G-DASH-MOTION "mapping $1 closed the overview"
}
dash_close() {
    kill "$1"
    cstate "(.windows | length) == $dash_windows" "window gone" ||
        fail G-DASH-MOTION "a test window did not close"
}
dash_mark="$(log_mark)"
dash_window Delta '#c061cb'
delta_pid=$dash_pid
delta_key=$dash_key
delta_name="Tuna Desktop Test delta"
log_wait "$dash_mark" "dash item $delta_key show start from=0.0000,0.0000 ms=200 motion=full clock=manual" ||
    fail G-DASH-MOTION "a new running app did not start GNOME's 200 ms zoom in on the frozen clock"
dash_after 100
log_wait "$dash_mark" "dash item $delta_key frame scale=0.7500 opacity=0.7500" ||
    fail G-DASH-MOTION "100 ms in, the new item was not at ease-out-quad 75% size and opacity"
# The icon as GTK draws it: GNOME's (80 * 0.75 - 16) * 0.75, not 64 * 0.75.
log_wait "$dash_mark" "dash item $delta_key icon drawn=33.0x33.0 scale=0.7500" ||
    fail G-DASH-MOTION "100 ms in, the new item's icon was not drawn at GNOME's size"
scrot "$ARTIFACTS/dash-add-100ms.png" >/dev/null
dash_after 100
log_wait "$dash_mark" "dash item $delta_key settle scale=1.0000 opacity=1.0000" ||
    fail G-DASH-MOTION "the new item did not settle 200 ms in"
log_wait "$dash_mark" "dash item $delta_key icon drawn=64.0x64.0 scale=1.0000" ||
    fail G-DASH-MOTION "the settled item's icon was not drawn whole"
# Its hover label, above it.
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dash-motion.json" 20 ||
    fail G-DASH-MOTION "accessibility dump failed"
cstate '.layers | any(.namespace == "tuna-shell-dash")' "dash layer" || fail G-DASH-MOTION "dash layer missing"
dash_ox="$(jq '.layers[] | select(.namespace == "tuna-shell-dash") | .rect[0]' "$CSTATE")"
dash_oy="$(jq '.layers[] | select(.namespace == "tuna-shell-dash") | .rect[1]' "$CSTATE")"
dash_point="$(frame_point "$ARTIFACTS/a11y-dash-motion.json" Dash "$delta_name" "$dash_ox" "$dash_oy")" ||
    fail G-DASH-MOTION "the new dash item has no bounds"
dash_mark="$(log_mark)"
# shellcheck disable=SC2086
xdotool mousemove --window "$WID" $dash_point
sleep 0.1
log_has "$dash_mark" "dash label $delta_key show" &&
    fail G-DASH-MOTION "the label showed before GNOME's 300 ms hover timeout"
log_wait "$dash_mark" "dash label $delta_key show start from=0.0000 ms=150 motion=full clock=manual" ||
    fail G-DASH-MOTION "hovering the item did not start its label's 150 ms fade"
dash_after 75
log_wait "$dash_mark" "dash label $delta_key frame opacity=0.7500" ||
    fail G-DASH-MOTION "75 ms in, the label was not at ease-out-quad 75%"
scrot "$ARTIFACTS/dash-label-75ms.png" >/dev/null
dash_after 75
log_wait "$dash_mark" "dash label $delta_key settle opacity=1.0000" ||
    fail G-DASH-MOTION "the label did not settle 150 ms in"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dash-label.json" 20 ||
    fail G-DASH-MOTION "accessibility dump failed"
# The label shows as a plain label (GNOME's chrome St.Label); the item's
# button stays the one control carrying the name.
jq -e --arg name "$delta_name" 'any(.[]; .showing and .role == "label" and .name == $name)' \
    "$ARTIFACTS/a11y-dash-label.json" >/dev/null ||
    fail G-DASH-MOTION "the hovered item's label did not show"
[ "$(jq --arg name "$delta_name" '[.[] | select(.showing and .role != "label" and .name == $name)] | length' "$ARTIFACTS/a11y-dash-label.json")" = 1 ] ||
    fail G-DASH-MOTION "the label added a second control named like the item"
dash_mark="$(log_mark)"
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 3))
log_wait "$dash_mark" "dash label $delta_key hide start from=1.0000 ms=100 motion=full clock=manual" ||
    fail G-DASH-MOTION "leaving the item did not start its label's 100 ms fade out"
dash_after 50
log_wait "$dash_mark" "dash label $delta_key frame opacity=0.2500" ||
    fail G-DASH-MOTION "50 ms out, the label was not at ease-out-quad 25%"
dash_after 50
log_wait "$dash_mark" "dash label $delta_key settle opacity=0.0000" ||
    fail G-DASH-MOTION "the label did not fade out in 100 ms"
# An item leaving while it still zooms in shrinks back from where it is
# drawn, over the whole 200 ms.
dash_mark="$(log_mark)"
dash_window Epsilon '#986a44'
log_wait "$dash_mark" "dash item $dash_key show start from=0.0000,0.0000 ms=200" ||
    fail G-DASH-MOTION "the second item did not zoom in"
dash_after 100
log_wait "$dash_mark" "dash item $dash_key frame scale=0.7500 opacity=0.7500" ||
    fail G-DASH-MOTION "the second item was not at 75% 100 ms in"
dash_close "$dash_pid"
log_wait "$dash_mark" "dash item $dash_key hide start from=0.7500,0.7500 ms=200 motion=full clock=manual" ||
    fail G-DASH-MOTION "the item leaving mid-zoom did not reverse from where it was drawn"
log_has "$dash_mark" "dash item $dash_key frame scale=0.0000" &&
    fail G-DASH-MOTION "the item leaving mid-zoom jumped"
dash_after 100
log_wait "$dash_mark" "dash item $dash_key frame scale=0.1875 opacity=0.1875" ||
    fail G-DASH-MOTION "100 ms into the reversal the item was not at ease-out-quad from 75%"
dash_after 100
log_wait "$dash_mark" "dash item $dash_key settle scale=0.0000 opacity=0.0000" ||
    fail G-DASH-MOTION "the reversed item did not leave 200 ms after its window closed"
dash_mark="$(log_mark)"
dash_windows=$(($(jq '.windows | length' "$CSTATE") - 1))
dash_close "$delta_pid"
log_wait "$dash_mark" "dash item $delta_key hide start from=1.0000,1.0000 ms=200 motion=full clock=manual" ||
    fail G-DASH-MOTION "a closed app's item did not start zooming out"
dash_after 100
log_wait "$dash_mark" "dash item $delta_key frame scale=0.2500 opacity=0.2500" ||
    fail G-DASH-MOTION "100 ms out, the item was not at ease-out-quad 25%"
log_wait "$dash_mark" "dash item $delta_key icon drawn=1.0x1.0 scale=0.2500" ||
    fail G-DASH-MOTION "100 ms out, the leaving item's icon was not drawn at GNOME's size"
dash_after 100
log_wait "$dash_mark" "dash item $delta_key settle scale=0.0000 opacity=0.0000" ||
    fail G-DASH-MOTION "the closed app's item did not leave in 200 ms"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dash-removed.json" 20 ||
    fail G-DASH-MOTION "accessibility dump failed"
showing "$ARTIFACTS/a11y-dash-removed.json" "$delta_name" &&
    fail G-DASH-MOTION "the removed item stayed in the dash"
# Reduced Motion: the item keeps its size and only fades.
motion_policy FadesOnly
dash_mark="$(log_mark)"
dash_window Epsilon '#986a44'
log_wait "$dash_mark" "dash item $dash_key show start from=0.0000,0.0000 ms=200 motion=fade-only clock=manual" ||
    fail G-DASH-MOTION "Reduced Motion dropped the item's fade"
dash_after 100
log_wait "$dash_mark" "dash item $dash_key frame scale=1.0000 opacity=0.7500" ||
    fail G-DASH-MOTION "under Reduced Motion the item zoomed, or did not fade"
dash_after 100
log_wait "$dash_mark" "dash item $dash_key settle scale=1.0000 opacity=1.0000" ||
    fail G-DASH-MOTION "under Reduced Motion the item did not settle"
dash_close "$dash_pid"
log_wait "$dash_mark" "dash item $dash_key hide start from=1.0000,1.0000 ms=200 motion=fade-only" ||
    fail G-DASH-MOTION "under Reduced Motion the leaving item did not fade"
dash_after 100
log_wait "$dash_mark" "dash item $dash_key frame scale=1.0000 opacity=0.2500" ||
    fail G-DASH-MOTION "under Reduced Motion the leaving item shrank"
dash_after 100
log_wait "$dash_mark" "dash item $dash_key settle scale=1.0000 opacity=0.0000" ||
    fail G-DASH-MOTION "under Reduced Motion the leaving item did not settle"
# Animations off: in and out at once.
motion_policy Off
dash_mark="$(log_mark)"
dash_window Epsilon '#986a44'
log_wait "$dash_mark" "dash item $dash_key show instant motion=off" ||
    fail G-DASH-MOTION "with animations off the item still zoomed in"
dash_close "$dash_pid"
log_wait "$dash_mark" "dash item $dash_key hide instant motion=off" ||
    fail G-DASH-MOTION "with animations off the item still zoomed out"
motion_policy Full
real_clock || fail G-DASH-MOTION "removing the clock file did not resume real time"
xdotool key Escape
cstate '.overview_open | not' "dash overview closed" || fail G-DASH-MOTION "the overview would not close"
pass G-DASH-MOTION "dash items zoom and fade in and out over 200 ms ease-out-quad, their icons drawn at GNOME's size, a leaving item reverses from where it stands, hover labels fade 150/100 ms after 300 ms; Reduced Motion only fades, off is instant"

# GNOME 51's dash dims to opacity 128/255 over 125 ms ease-out-quad while
# a window preview is dragged and restores ease-in-quad
# (`_onWindowDragBegin`/`_onWindowDragEnd`, dash.js; wire 0.67
# `OverviewWindowDrag`, #499).
motion_policy Full
# The held preview is translucent: a plain window on a plain background leaves
# its icon the only detail under it.
drag_before_options=$(gsettings get org.gnome.desktop.background picture-options)
drag_before_shading=$(gsettings get org.gnome.desktop.background color-shading-type)
tuna_gsettings_set org.gnome.desktop.background picture-options none
tuna_gsettings_set org.gnome.desktop.background color-shading-type solid
xdotool key Super_L
cstate '.overview_open and .overview_progress == 1' "overview for drag fade" ||
    fail G-DASH-DRAG-FADE "the overview did not open"
sleep 0.5
export TUNA_TEST_SOLID_BACKGROUND=1
dash_window Zeta '#3584e4'
unset TUNA_TEST_SOLID_BACKGROUND
zeta_pid=$dash_pid
cstate '.previews | any(.app_id == "tuna-test-zeta")' "Zeta preview" ||
    fail G-DASH-DRAG-FADE "no preview for Zeta"
# A window that maps into the open overview eases into its slot: read the
# preview once it has stopped, or the icon is expected at a smaller size.
drag_rect=""
drag_reads=0
while drag_seen="$(jq -r '[.previews[] | select(.app_id == "tuna-test-zeta")][0].rect | join(" ")' "$CSTATE")" &&
    [ "$drag_seen" != "$drag_rect" ]; do
    drag_reads=$((drag_reads + 1))
    [ "$drag_reads" -le 20 ] || fail G-DASH-DRAG-FADE "Zeta's preview did not come to rest"
    drag_rect="$drag_seen"
    sleep 0.3
done
drag_px="$(echo "$drag_rect" | awk '{ print int($1 + $3 / 2), int($2 + $4 / 2) }')"
drag_x="${drag_px% *}"
drag_y="${drag_px#* }"
# Where the icon belongs $1 of the way home from the drop below: "x y size".
# The preview is let go 24 px down and right of its slot, 125 ms into its
# 250 ms ease-out-quad shrink to 256 px (three quarters of it), and glides
# from there. The icon is centred on it, 70% above its bottom edge.
icon_home() {
    echo "$drag_rect" | awk -v p="$1" '{
        long = $3 > $4 ? $3 : $4
        fit = long > 256 ? 256 / long : 1
        from = 1 - 0.75 * (1 - fit)
        k = from + (1 - from) * p
        off = 24 * (1 - p)
        size = 64 * k
        printf "%.1f %.1f %.1f\n", $1 + $3 / 2 + off - size / 2,
            $2 + $4 / 2 + off + $4 * k / 2 - 0.7 * size, size
    }'
}
# Wait until GTK has drawn Zeta's icon there since log mark $1. The pointer
# rests on the slot, whose hover moves the icon up to 5 px down (and may have
# grown drag_rect as much); its size does not change with that.
icon_drawn() {
    # Split icon_home's "x y size" without a here-string: this file is
    # sourced into a #!/bin/sh proof and linted as sh, where <<< is undefined.
    icon_home_out=$(icon_home "$2")
    icon_x=${icon_home_out%% *}
    icon_home_rest=${icon_home_out#* }
    icon_y=${icon_home_rest%% *}
    icon_size=${icon_home_rest#* }
    icon_end=$(($(date +%s) + 6))
    until tail -c +"$(($1 + 1))" "$LOG" |
        sed -n "s/.*grid-anim preview-icon-place window=$drag_zeta_id at=\([-0-9.]*\),\([-0-9.]*\) size=\([0-9.]*\).*/\1 \2 \3/p" |
        awk -v x="$icon_x" -v y="$icon_y" -v s="$icon_size" '
            function off(a, b) { return a > b ? a - b : b - a }
            off($1, x) <= 2 && $2 >= y - 5 && $2 <= y + 7 && off($3, s) <= 1 { found = 1 }
            END { exit !found }'; do
        [ "$(date +%s)" -le "$icon_end" ] || {
            echo "tuna-gtk-shell-proof: no icon near $icon_x,$icon_y size $icon_size; drawn:" >&2
            tail -c +"$(($1 + 1))" "$LOG" | grep "preview-icon-place" >&2
            return 1
        }
        sleep 0.2
    done
}
# Screenshot $1 shows the icon at $2, "x y size", on a plain preview: the
# boxes two icons to either side of it are alike, and the icon's differs. Only
# the upper 60% is read; the rest hangs below the preview.
icon_box() {
    ffmpeg -nostdin -v error -i "$1" -vf "crop=$2" -frames:v 1 \
        -f rawvideo -pix_fmt rgb24 - | sha256sum
}
icon_on_screen() {
    icon_boxes=$(echo "$2" | awk '{
        x = int($1); y = int($2); w = int($3); h = int($3 * 0.6)
        printf "%d:%d:%d:%d %d:%d:%d:%d %d:%d:%d:%d",
            w, h, x, y, w, h, x - 2 * w, y, w, h, x + 2 * w, y
    }')
    icon_bare=$(icon_box "$1" "$(echo "$icon_boxes" | cut -d ' ' -f 2)")
    [ "$icon_bare" = "$(icon_box "$1" "${icon_boxes##* }")" ] &&
        [ "$icon_bare" != "$(icon_box "$1" "${icon_boxes%% *}")" ]
}
cstate '.layers | any(.namespace == "tuna-shell-dash")' "dash layer for drag" ||
    fail G-DASH-DRAG-FADE "dash layer missing"
dash_rect="$(jq -r '[.layers[] | select(.namespace == "tuna-shell-dash")][0].rect | "\(.[0] + 6) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
cstate '(.transitions.wallpaper_crossfade.active | not)' "plain backdrop for drag fade" ||
    fail G-DASH-DRAG-FADE "the plain background did not finish fading in"
sleep 0.5
scrot "$ARTIFACTS/dash-drag-before.png" >/dev/null
dash_rect_x="${dash_rect% *}"
dash_rect_y="${dash_rect#* }"
dash_before_px="$(px "$ARTIFACTS/dash-drag-before.png" "$dash_rect_x" "$dash_rect_y")"
anim_clock 0
cstate '.animation_clock_manual' "frozen drag-fade clock" ||
    fail G-DASH-DRAG-FADE "the clock file did not freeze animation time"
dash_clock=0
drag_mark="$(log_mark)"
xdotool mousemove --window "$WID" "$drag_x" "$drag_y"
sleep 0.2
xdotool mousedown 1
xdotool mousemove --window "$WID" $((drag_x + 24)) $((drag_y + 24))
log_wait "$drag_mark" "dash drag-fade dim start from=1.0000 ms=125 motion=full clock=manual" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "dragging a preview did not start the dash's 125 ms dim"; }
dash_after 62
log_wait "$drag_mark" "dash drag-fade frame opacity=0.6285" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "62 ms in, the dash was not on its ease-out-quad curve"; }
dash_after 63
log_wait "$drag_mark" "dash drag-fade settle opacity=0.5020" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "125 ms in, the dash did not settle at opacity 128/255"; }
drag_zeta_id="$(jq -r '[.windows[] | select(.app_id == "tuna-test-zeta")][0].id' "$CSTATE")"
# While the preview is held its app icon stays on it, at the drag actor's
# size and opacity (windowPreview.js, dnd.js, #499). The shrink stands 125 ms
# in, so the icon is where the drop below leaves from.
log_wait "$drag_mark" "grid-anim preview-icon window=$drag_zeta_id opacity=0.3922" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "the held preview's icon was not at 100/255"; }
icon_drawn "$drag_mark" 0 ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "the held preview's icon was not drawn on it"; }
sleep 0.3
scrot "$ARTIFACTS/dash-drag-dimmed.png" >/dev/null
dash_dim_px="$(px "$ARTIFACTS/dash-drag-dimmed.png" "$dash_rect_x" "$dash_rect_y")"
[ "$dash_dim_px" != "$dash_before_px" ] ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "the dash pixels did not dim on screen ($dash_before_px -> $dash_dim_px)"; }
# And it is on screen, over the preview.
icon_on_screen "$ARTIFACTS/dash-drag-dimmed.png" "$(icon_home 0)" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "the held preview's icon is not on screen"; }
drag_mark="$(log_mark)"
# A drop onto nothing: the app icon takes its gliding preview's opacity,
# GNOME's 100/255 to 255 over 250 ms ease-out-quad (`overview-drag`, #499),
# and its place and size: a child of GNOME's preview, it travels with it.
xdotool mouseup 1
icon_drawn "$drag_mark" 0 ||
    { real_clock; fail G-DASH-DRAG-FADE "the snapping-back preview's icon did not start on the preview where it was dropped"; }
log_wait "$drag_mark" "dash drag-fade restore start from=0.5020 ms=125 motion=full clock=manual" ||
    { real_clock; fail G-DASH-DRAG-FADE "releasing the drag did not start the 125 ms restore"; }
dash_after 62
log_wait "$drag_mark" "dash drag-fade frame opacity=0.6245" ||
    { real_clock; fail G-DASH-DRAG-FADE "62 ms into restore, the dash was not on its ease-in-quad curve"; }
icon_mark="$(log_mark)"
dash_after 63
log_wait "$drag_mark" "dash drag-fade settle opacity=1.0000" ||
    { real_clock; fail G-DASH-DRAG-FADE "125 ms into restore, the dash did not return to full opacity"; }
log_wait "$drag_mark" "grid-anim preview-icon window=$drag_zeta_id opacity=0.8471" ||
    { real_clock; fail G-DASH-DRAG-FADE "125 ms into the snap-back, the preview's icon was not at 216/255"; }
icon_drawn "$icon_mark" 0.75 ||
    { real_clock; fail G-DASH-DRAG-FADE "125 ms into the snap-back, the preview's icon was not three quarters of the way home"; }
icon_mark="$(log_mark)"
# Wait out the compositor's 250 ms snap-back on the frozen clock so the
# preview sits back in its resting rect for the policy checks.
dash_after 250
log_wait "$drag_mark" "grid-anim preview-icon window=$drag_zeta_id opacity=1.0000" ||
    { real_clock; fail G-DASH-DRAG-FADE "after the snap-back the preview's icon was not opaque"; }
icon_drawn "$icon_mark" 1 ||
    { real_clock; fail G-DASH-DRAG-FADE "after the snap-back the preview's icon was not whole in its resting place"; }
# A drop that changes nothing (onto the thumbnail of the window's own
# workspace) reverts: the preview fades back in over 750 ms and GNOME ends
# the window drag, so restores the dash, only when that fade completes
# (`_onWindowDragEnd`, as the gnome51-overview-drag capture shows). The
# thumbnails need three workspaces; Zeta moves to the next one if the
# overview does not show its own.
real_clock || fail G-DASH-DRAG-FADE "removing the clock file did not resume real time"
revert_zeta_ws() {
    jq -r '.windows[] | select(.app_id == "tuna-test-zeta") | .workspace' "$CSTATE"
}
revert_zeta_ws_before="$(revert_zeta_ws)"
if ! jq -e --argjson ws "$revert_zeta_ws_before" 'any(.thumbnails[]?; .workspace == $ws)' "$CSTATE" >/dev/null; then
    xdotool mousemove --window "$WID" "$drag_x" "$drag_y" click 1
    cstate '.overview_open | not' "Zeta focused" ||
        fail G-DASH-DRAG-FADE "clicking Zeta's preview did not focus it"
    xdotool key super+shift+Page_Down
    cstate "any(.windows[]; .app_id == \"tuna-test-zeta\" and .workspace != $revert_zeta_ws_before)" "Zeta moved" ||
        fail G-DASH-DRAG-FADE "Super+Shift+Page_Down did not move Zeta to the next workspace"
    xdotool key Super_L
    cstate '.overview_open and .overview_progress == 1' "overview for the revert" ||
        fail G-DASH-DRAG-FADE "the overview did not reopen for the revert"
fi
revert_zeta_ws_now="$(revert_zeta_ws)"
cstate "any(.thumbnails[]?; .workspace == $revert_zeta_ws_now) and any(.previews[]; .app_id == \"tuna-test-zeta\")" "Zeta's thumbnail and preview" ||
    fail G-DASH-DRAG-FADE "the overview shows no thumbnail of Zeta's workspace to drop on"
sleep 1
drag_px="$(jq -r '[.previews[] | select(.app_id == "tuna-test-zeta")][0].rect | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
drag_x="${drag_px% *}"
drag_y="${drag_px#* }"
anim_clock 0
cstate '.animation_clock_manual' "frozen revert clock" ||
    fail G-DASH-DRAG-FADE "the clock file did not freeze animation time"
dash_clock=0
motion_policy Full
drag_mark="$(log_mark)"
xdotool mousemove --window "$WID" "$drag_x" "$drag_y"
sleep 0.2
xdotool mousedown 1
xdotool mousemove --window "$WID" $((drag_x + 24)) $((drag_y + 24))
log_wait "$drag_mark" "dash drag-fade dim start from=1.0000 ms=125 motion=full clock=manual" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "dragging Zeta's preview did not dim the dash before the revert"; }
dash_after 125
log_wait "$drag_mark" "dash drag-fade settle opacity=0.5020" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "the dash did not settle at 128/255 before the revert"; }
revert_thumb="$(jq -r --argjson ws "$revert_zeta_ws_now" '[.thumbnails[] | select(.workspace == $ws)][0].rect | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
revert_x="${revert_thumb% *}"
revert_y="${revert_thumb#* }"
xdotool mousemove --window "$WID" "$revert_x" "$revert_y"
sleep 0.2
drag_mark="$(log_mark)"
xdotool mouseup 1
cstate '.overview_motion.revert != null' "revert running" ||
    { real_clock; fail G-DASH-DRAG-FADE "dropping on the window's own workspace did not start the 750 ms revert"; }
# 749 ms into the revert the dash is still dimmed.
dash_after 749
sleep 0.5
cstate '.overview_motion.revert != null' "revert still running at 749 ms" ||
    { real_clock; fail G-DASH-DRAG-FADE "the revert ended before 750 ms"; }
log_has "$drag_mark" "dash drag-fade restore" &&
    { real_clock; fail G-DASH-DRAG-FADE "the dash restored while the preview was still fading back in"; }
# At 750 ms the revert completes and the dash fades back, ease-in-quad.
dash_after 1
log_wait "$drag_mark" "dash drag-fade restore start from=0.5020 ms=125 motion=full clock=manual" ||
    { real_clock; fail G-DASH-DRAG-FADE "the dash did not start its 125 ms restore when the 750 ms revert ended"; }
cstate '.overview_motion.revert == null' "revert done" ||
    { real_clock; fail G-DASH-DRAG-FADE "the revert did not end at 750 ms"; }
dash_after 62
log_wait "$drag_mark" "dash drag-fade frame opacity=0.6245" ||
    { real_clock; fail G-DASH-DRAG-FADE "62 ms into the restore after the revert, the dash was not on its ease-in-quad curve"; }
dash_after 63
log_wait "$drag_mark" "dash drag-fade settle opacity=1.0000" ||
    { real_clock; fail G-DASH-DRAG-FADE "125 ms into the restore after the revert, the dash did not return to full opacity"; }
# Reduced Motion: dimming the dash is a fade, so it still runs over 125 ms.
motion_policy FadesOnly
drag_mark="$(log_mark)"
xdotool mousemove --window "$WID" "$drag_x" "$drag_y"
sleep 0.2
xdotool mousedown 1
xdotool mousemove --window "$WID" $((drag_x + 24)) $((drag_y + 24))
log_wait "$drag_mark" "dash drag-fade dim start from=1.0000 ms=125 motion=fade-only clock=manual" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "Reduced Motion dropped the dash drag fade"; }
dash_after 62
log_wait "$drag_mark" "dash drag-fade frame opacity=0.6285" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "62 ms in under Reduced Motion, the dash was not on its fade curve"; }
dash_after 63
log_wait "$drag_mark" "dash drag-fade settle opacity=0.5020" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "under Reduced Motion the dash did not settle at 128/255"; }
drag_mark="$(log_mark)"
xdotool mouseup 1
log_wait "$drag_mark" "dash drag-fade restore start from=0.5020 ms=125 motion=fade-only clock=manual" ||
    { real_clock; fail G-DASH-DRAG-FADE "under Reduced Motion releasing the drag did not restore the dash"; }
dash_after 125
log_wait "$drag_mark" "dash drag-fade settle opacity=1.0000" ||
    { real_clock; fail G-DASH-DRAG-FADE "under Reduced Motion the dash did not finish restoring"; }
# Animations off: both dim and restore land at once.
motion_policy Off
drag_mark="$(log_mark)"
xdotool mousemove --window "$WID" "$drag_x" "$drag_y"
sleep 0.2
xdotool mousedown 1
xdotool mousemove --window "$WID" $((drag_x + 24)) $((drag_y + 24))
log_wait "$drag_mark" "dash drag-fade dim instant opacity=0.5020 motion=off" ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "with animations off the dash dim did not land at once"; }
drag_mark="$(log_mark)"
xdotool mouseup 1
log_wait "$drag_mark" "dash drag-fade restore instant opacity=1.0000 motion=off" ||
    { real_clock; fail G-DASH-DRAG-FADE "with animations off the dash restore did not land at once"; }
motion_policy Full
real_clock || fail G-DASH-DRAG-FADE "removing the clock file did not resume real time"
tuna_gsettings_set org.gnome.desktop.background picture-options "$drag_before_options"
tuna_gsettings_set org.gnome.desktop.background color-shading-type "$drag_before_shading"
dash_windows=$(($(jq '.windows | length' "$CSTATE") - 1))
dash_close "$zeta_pid"
xdotool key Escape
cstate '.overview_open | not' "drag-fade overview closed" ||
    fail G-DASH-DRAG-FADE "the overview would not close"
pass G-DASH-DRAG-FADE "a window preview drag dims the dash to 128/255 over 125 ms ease-out-quad and restores it ease-in-quad on the proof clock ($dash_before_px -> $dash_dim_px); a preview dropped on nothing fades its app icon from 100/255 with the 250 ms snap-back and carries it home at its scale; a drop that changes nothing keeps it dimmed until the 750 ms revert completes, then restores it; Reduced Motion keeps the fade, animations off is instant"

# GNOME 51's post-revert preview hover (`drag-revert`, 750-950 ms): while a
# 750 ms revert runs, preview hover and chrome overlays stay suppressed; after
# the 750 ms revert completes (`window-drag-end`), hover enables and the shell
# runs its 200 ms overlay fade and chrome travel (#499). This gate polls
# `cstate` on the frozen proof clock (it does not isolate the single 750 ms
# tick).
motion_policy Full
xdotool key Super_L
cstate '.overview_open and .overview_progress == 1' "overview for drag revert hover" ||
    fail G-OV-DRAG-REVERT-HOVER "the overview did not open"
dash_window Zeta '#3584e4'
zeta_pid=$dash_pid
rh_ws_now() {
    jq -r '.windows[] | select(.app_id == "tuna-test-zeta") | .workspace' "$CSTATE"
}
rh_ws_before="$(rh_ws_now)"
if ! jq -e --argjson ws "$rh_ws_before" 'any(.thumbnails[]?; .workspace == $ws)' "$CSTATE" >/dev/null; then
    rh_px="$(jq -r '[.previews[] | select(.app_id == "tuna-test-zeta")][0].rect | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
    xdotool mousemove --window "$WID" "${rh_px% *}" "${rh_px#* }" click 1
    cstate '.overview_open | not' "Zeta focused for revert hover" ||
        fail G-OV-DRAG-REVERT-HOVER "clicking Zeta's preview did not focus it"
    xdotool key super+shift+Page_Down
    cstate "any(.windows[]; .app_id == \"tuna-test-zeta\" and .workspace != $rh_ws_before)" "Zeta moved" ||
        fail G-OV-DRAG-REVERT-HOVER "Super+Shift+Page_Down did not move Zeta to the next workspace"
    xdotool key Super_L
    cstate '.overview_open and .overview_progress == 1' "overview reopened for revert hover" ||
        fail G-OV-DRAG-REVERT-HOVER "the overview did not reopen for the revert hover check"
fi
rh_ws_active="$(rh_ws_now)"
dash_window Eta '#2ec27e'
eta_pid=$dash_pid
cstate "any(.thumbnails[]?; .workspace == $rh_ws_active) and any(.previews[]; .app_id == \"tuna-test-zeta\") and any(.previews[]; .app_id == \"tuna-test-eta\")" "Zeta and Eta previews with thumbnail" ||
    fail G-OV-DRAG-REVERT-HOVER "the overview shows no Zeta/Eta previews or workspace thumbnail"
sleep 1
rh_zeta_id="$(jq -r '[.windows[] | select(.app_id == "tuna-test-zeta")][0].id' "$CSTATE")"
rh_eta_id="$(jq -r '[.windows[] | select(.app_id == "tuna-test-eta")][0].id' "$CSTATE")"
rh_thumb="$(jq -r --argjson ws "$rh_ws_active" '[.thumbnails[] | select(.workspace == $ws)][0].rect | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
rh_thumb_x="${rh_thumb% *}"
rh_thumb_y="${rh_thumb#* }"
rh_check_revert_hover() {
    rh_mode="$1"
    rh_dash_mode="$2"
    rh_expect_travel="$3"
    real_clock || fail G-OV-DRAG-REVERT-HOVER "removing the clock file did not resume real time ($rh_mode)"
    motion_policy "$rh_mode"
    rh_leave_mark="$(log_mark)"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT - 20))
    cstate '.preview_hovered == null' "hover cleared before revert ($rh_mode)" ||
        fail G-OV-DRAG-REVERT-HOVER "hover did not clear before starting the revert ($rh_mode)"
    sleep 0.3
    if log_has "$rh_leave_mark" "grid-anim preview-overlay out start"; then
        log_wait "$rh_leave_mark" "grid-anim preview-overlay out done" ||
            fail G-OV-DRAG-REVERT-HOVER "prior preview overlay fade-out did not finish ($rh_mode)"
    fi
    rh_zeta_px="$(jq -r '[.previews[] | select(.app_id == "tuna-test-zeta")][0].rect | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
    rh_zeta_x="${rh_zeta_px% *}"
    rh_zeta_y="${rh_zeta_px#* }"
    rh_eta_px="$(jq -r '[.previews[] | select(.app_id == "tuna-test-eta")][0].rect | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
    rh_eta_x="${rh_eta_px% *}"
    rh_eta_y="${rh_eta_px#* }"
    anim_clock 0
    cstate '.animation_clock_manual' "frozen revert hover clock ($rh_mode)" ||
        fail G-OV-DRAG-REVERT-HOVER "the clock file did not freeze animation time ($rh_mode)"
    dash_clock=0
    rh_drag_mark="$(log_mark)"
    xdotool mousemove --window "$WID" "$rh_zeta_x" "$rh_zeta_y"
    sleep 0.2
    xdotool mousedown 1
    xdotool mousemove --window "$WID" $((rh_zeta_x + 24)) $((rh_zeta_y + 24))
    log_wait "$rh_drag_mark" "dash drag-fade dim start from=1.0000 ms=125 motion=$rh_dash_mode clock=manual" ||
        { xdotool mouseup 1 || true; real_clock; fail G-OV-DRAG-REVERT-HOVER "dragging Zeta's preview did not start drag fade ($rh_mode)"; }
    dash_after 125
    log_wait "$rh_drag_mark" "dash drag-fade settle opacity=0.5020" ||
        { xdotool mouseup 1 || true; real_clock; fail G-OV-DRAG-REVERT-HOVER "the dash did not settle dimmed before revert ($rh_mode)"; }
    xdotool mousemove --window "$WID" "$rh_thumb_x" "$rh_thumb_y"
    sleep 0.2
    xdotool mouseup 1
    cstate '.overview_motion.revert != null' "revert running ($rh_mode)" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "dropping on Zeta's own workspace thumbnail did not start the 750 ms revert ($rh_mode)"; }
    log_wait "$rh_drag_mark" "grid-anim preview-icon window=$rh_zeta_id opacity=0.0000" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "the reverting preview's icon did not start transparent ($rh_mode)"; }
    rh_hover_mark="$(log_mark)"
    xdotool mousemove --window "$WID" "$rh_eta_x" "$rh_eta_y"
    sleep 0.2
    cstate '.overview_motion.revert != null and .preview_hovered == null' "hover suppressed at revert start ($rh_mode)" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "hover was not suppressed at the start of the revert ($rh_mode)"; }
    dash_after 749
    sleep 0.5
    cstate '.overview_motion.revert != null and .preview_hovered == null' "hover still suppressed at 749 ms ($rh_mode)" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "hover enabled before the 750 ms revert ended ($rh_mode)"; }
    log_wait "$rh_drag_mark" "grid-anim preview-icon window=$rh_zeta_id opacity=0.9961" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "the reverting preview's icon was not still dimmed at 749 ms ($rh_mode)"; }
    log_has "$rh_hover_mark" "grid-anim preview-overlay in" &&
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "preview overlay faded in before 750 ms ($rh_mode)"; }
    dash_after 1
    cstate ".overview_motion.revert == null and .preview_hovered == $rh_eta_id" "hover returned after 750 ms revert ($rh_mode)" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "hover did not return after the 750 ms revert ended ($rh_mode)"; }
    log_wait "$rh_hover_mark" "grid-anim preview-icon window=$rh_zeta_id opacity=1.0000" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "the reverted preview's icon did not return to opaque ($rh_mode)"; }
    log_wait "$rh_hover_mark" "grid-anim preview-overlay in start from=0.0000 ms=200 window=$rh_eta_id" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "post-revert preview overlay fade-in did not start after the 750 ms revert ($rh_mode)"; }
    log_wait "$rh_hover_mark" "grid-anim preview-overlay in done window=$rh_eta_id" ||
        { real_clock; fail G-OV-DRAG-REVERT-HOVER "post-revert preview overlay fade-in did not complete ($rh_mode)"; }
    if [ "$rh_expect_travel" = yes ]; then
        log_wait "$rh_hover_mark" "grid-anim preview-travel in done close=" ||
            { real_clock; fail G-OV-DRAG-REVERT-HOVER "post-revert close-button travel did not complete ($rh_mode)"; }
    fi
}
rh_check_revert_hover Full full yes
rh_check_revert_hover FadesOnly fade-only no
motion_policy Full
real_clock || fail G-OV-DRAG-REVERT-HOVER "removing the clock file did not resume real time"
dash_windows=$(($(jq '.windows | length' "$CSTATE") - 1))
dash_close "$eta_pid"
dash_windows=$(($(jq '.windows | length' "$CSTATE") - 1))
dash_close "$zeta_pid"
xdotool key Escape
cstate '.overview_open | not' "drag-revert hover overview closed" ||
    fail G-OV-DRAG-REVERT-HOVER "the overview would not close"
pass G-OV-DRAG-REVERT-HOVER "hovering another preview during a 750 ms drag revert suppresses preview_hovered and overlays through 749 ms, fades the reverting preview's app icon from transparent to opaque over the revert, then restores preview_hovered after the 750 ms revert completes with 200 ms overlay fade and chrome travel under Full and Reduced Motion"

# GNOME 51 fades search in and out over 250 ms ease-out-quad, and the app
# grid under it the other way (overviewControls.js `_onSearchChanged`,
# #499).
motion_policy Full
xdotool key super+a
cstate '.overview_open and .overview_app_grid' "app grid for search fade" ||
    fail G-SEARCH-FADE "Super+A did not show the app grid"
sleep 1.5
anim_clock 0
cstate '.animation_clock_manual' "frozen search-fade clock" ||
    fail G-SEARCH-FADE "the clock file did not freeze animation time"
search_fade_clock=0
search_fade_after() {
    search_fade_clock=$((search_fade_clock + $1))
    anim_clock "$search_fade_clock"
}
# MARK, then each line the shell must have traced since.
search_fade_traced() {
    search_fade_mark="$1"
    shift
    for search_fade_line in "$@"; do
        log_wait "$search_fade_mark" "grid-anim $search_fade_line" ||
            { real_clock; fail G-SEARCH-FADE "no trace: $search_fade_line"; }
    done
}
for search_fade_policy in Full:full FadesOnly:fade-only; do
    motion_policy "${search_fade_policy%:*}"
    sleep 0.3
    search_fade_motion="ms=250 motion=${search_fade_policy#*:} clock=manual"
    fade_mark="$(log_mark)"
    xdotool type --delay 40 "report"
    search_fade_traced "$fade_mark" "search-results in start from=0.0000 $search_fade_motion" \
        "search-grid out start from=1.0000 $search_fade_motion"
    search_fade_after 125
    search_fade_traced "$fade_mark" "search-results frame opacity=0.7500" \
        "search-grid frame opacity=0.2500"
    search_fade_after 125
    search_fade_traced "$fade_mark" "search-results settle opacity=1.0000" \
        "search-grid settle opacity=0.0000"
    fade_mark="$(log_mark)"
    xdotool key Escape
    search_fade_traced "$fade_mark" "search-results out start from=1.0000 $search_fade_motion" \
        "search-grid in start from=0.0000 $search_fade_motion"
    search_fade_after 125
    search_fade_traced "$fade_mark" "search-results frame opacity=0.2500" \
        "search-grid frame opacity=0.7500"
    search_fade_after 125
    search_fade_traced "$fade_mark" "search-results settle opacity=0.0000" \
        "search-grid settle opacity=1.0000"
done
a11y_until "$ARTIFACTS/a11y-search-faded.json" \
    'any(.[]; .name == "Quarterly Report.odt" and .showing) | not' 10 ||
    { real_clock; fail G-SEARCH-FADE "a faded-out result stayed in the accessibility tree"; }
motion_policy Off
sleep 0.3
fade_mark="$(log_mark)"
xdotool type --delay 40 "report"
search_fade_traced "$fade_mark" "search-results in instant motion=off" \
    "search-grid out instant motion=off"
fade_mark="$(log_mark)"
xdotool key Escape
search_fade_traced "$fade_mark" "search-results out instant motion=off" \
    "search-grid in instant motion=off"
motion_policy Full
real_clock || fail G-SEARCH-FADE "removing the clock file did not resume real time"
xdotool key Escape
if ! cstate '.overview_open | not' "search-fade overview closed" 3; then
    xdotool key Escape
    cstate '.overview_open | not' "search-fade overview closed" ||
        fail G-SEARCH-FADE "the overview would not close"
fi
pass G-SEARCH-FADE "search results fade in and out over 250 ms ease-out-quad on the proof clock, the app grid under them the other way; Reduced Motion keeps the fades, animations off is instant"

# GNOME 51 slides the app display up from below the screen on Show Apps, and
# back down, over 250 ms ease-out-sine at full opacity
# (overviewControls.js `_getAppDisplayBoxForState`, #499). From y=800 to
# y=232 here, 568 px.
motion_policy Full
xdotool key Super_L
cstate '.overview_open and (.overview_app_grid | not)' "picker for grid slide" ||
    fail G-GRID-SLIDE "the overview did not open on the window picker"
sleep 1.5
anim_clock 0
cstate '.animation_clock_manual' "frozen grid-slide clock" ||
    fail G-GRID-SLIDE "the clock file did not freeze animation time"
grid_slide_mark="$(log_mark)"
xdotool key super+a
grid_slide_traced() {
    log_wait "$grid_slide_mark" "grid-anim grid-slide $1" ||
        { real_clock; fail G-GRID-SLIDE "no trace: $1"; }
}
grid_slide_traced "in start from=568.0 to=0.0 ms=250 motion=full clock=manual"
anim_clock 125
grid_slide_traced "frame dy=166.4"
anim_clock 250
grid_slide_traced "settle dy=0.0"
# The way down on real time: the grid hides once the slide lands.
real_clock || fail G-GRID-SLIDE "removing the clock file did not resume real time"
grid_slide_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-slide-hide.json" 20 --press "Show Apps" ||
    fail G-GRID-SLIDE "could not press Show Apps"
grid_slide_traced "out start from=0.0 to=568.0 ms=250 motion=full clock=real"
grid_slide_traced "settle dy=568.0"
for grid_slide_policy in FadesOnly:fade-only Off:off; do
    motion_policy "${grid_slide_policy%:*}"
    sleep 1
    grid_slide_mark="$(log_mark)"
    xdotool key super+a
    log_wait "$grid_slide_mark" "grid-anim grid-fade-in " ||
        fail G-GRID-SLIDE "no fade in place of the slide in (${grid_slide_policy#*:})"
    cstate '.overview_app_grid' "app grid without a slide" ||
        fail G-GRID-SLIDE "Super+A did not show the app grid"
    sleep 1
    grid_slide_mark="$(log_mark)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-slide-${grid_slide_policy%:*}.json" 20 --press "Show Apps" ||
        fail G-GRID-SLIDE "could not press Show Apps"
    log_wait "$grid_slide_mark" "grid-anim grid-fade-out " ||
        fail G-GRID-SLIDE "no fade in place of the slide out (${grid_slide_policy#*:})"
    ! log_has "$grid_slide_mark" "grid-anim grid-slide" ||
        fail G-GRID-SLIDE "the grid slid with motion ${grid_slide_policy#*:}"
done
motion_policy Full
xdotool key Escape
if ! cstate '.overview_open | not' "grid-slide overview closed" 3; then
    xdotool key Escape
    cstate '.overview_open | not' "grid-slide overview closed" ||
        fail G-GRID-SLIDE "the overview would not close"
fi
pass G-GRID-SLIDE "Show Apps slides the app grid up 568 px over 250 ms ease-out-sine on the proof clock and back down; Reduced Motion and animations off do not slide it"

# Notifications (#56). Close whatever the grid left open first (#97).
xdotool key Escape
if ! cstate '.overview_open | not' "closed" 3; then
    xdotool key Super_L
    cstate '.overview_open | not' "closed" || notify_fail G-NOTIFY-BANNER "overview would not close"
fi
sleep 1
notify_hinted() {
    gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify \
        -- "Tuna Desktop Proof" 0 "" "$1" "$2" "[]" "{'desktop-entry': <'$POLICY_APP'>}" -1 >>"$ARTIFACTS/notify.log" 2>&1
}
# Two quiet seconds first: the banner arrives while the user is away.
sleep 2
notify "Proof Banner" "Sent over D-Bus" || notify_fail G-NOTIFY-BANNER "Notify call failed"
sleep 1
scrot "$ARTIFACTS/12-banner.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-banner.json" 20 ||
    notify_fail G-NOTIFY-BANNER "accessibility dump failed"
showing "$ARTIFACTS/a11y-banner.json" "Proof Banner" ||
    notify_fail G-NOTIFY-BANNER "no banner showing for the notification"
pass G-NOTIFY-BANNER "a D-Bus notification shows a banner"

# GNOME's message tray: a banner that arrives while the user is away
# waits for them (org.gnome.Mutter.IdleMonitor), then goes 2 s after
# their next input.
sleep 6
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-away.json" 20 ||
    notify_fail G-NOTIFY-EXPIRE "accessibility dump failed"
showing "$ARTIFACTS/a11y-away.json" "Proof Banner" ||
    notify_fail G-NOTIFY-EXPIRE "the banner left while the user was away"
xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
sleep 3.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-expired.json" 20 ||
    notify_fail G-NOTIFY-EXPIRE "accessibility dump failed"
if showing "$ARTIFACTS/a11y-expired.json" "Proof Banner"; then
    notify_fail G-NOTIFY-EXPIRE "banner still showing 2 s after the user came back"
fi
pass G-NOTIFY-EXPIRE "the banner waits for an away user and goes 2 s after their input"

open_calendar
scrot "$ARTIFACTS/13-notification-list.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-list.json" 20 ||
    notify_fail G-NOTIFY-LIST "accessibility dump failed"
showing "$ARTIFACTS/a11y-list.json" "Proof Banner" ||
    notify_fail G-NOTIFY-LIST "the calendar does not list the notification"
if showing "$ARTIFACTS/a11y-list.json" "No Notifications"; then
    notify_fail G-NOTIFY-LIST "the empty state shows next to a notification"
fi
pass G-NOTIFY-LIST "the calendar lists the notification"

"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cleared.json" 20 --press "Clear all notifications" ||
    notify_fail G-NOTIFY-CLEAR "could not press Clear"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cleared.json" 20 ||
    notify_fail G-NOTIFY-CLEAR "accessibility dump failed"
showing "$ARTIFACTS/a11y-cleared.json" "No Notifications" ||
    notify_fail G-NOTIFY-CLEAR "Clear did not empty the list"
pass G-NOTIFY-CLEAR "Clear empties the list"

xdotool key Escape
sleep 1
# libnotify asks GetServerInformation before every Notify; the spec
# makes it mandatory and gnome-shell answers spec 1.2 (#843).
server_info="$(gdbus call --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.GetServerInformation 2>&1)" ||
    notify_fail G-NOTIFY-SEND "GetServerInformation failed: $server_info"
echo "GetServerInformation: $server_info" >>"$ARTIFACTS/notify.log"
case "$server_info" in
    *"'1.2')") ;;
    *) notify_fail G-NOTIFY-SEND "GetServerInformation answered $server_info, not spec 1.2" ;;
esac
notify-send -a "Tuna Desktop Proof" "Proof notify-send" \
    'Sent <b>with</b> <a href="https://example.org">libnotify</a> &amp; <blink><img src="x"/>' >>"$ARTIFACTS/notify.log" 2>&1 ||
    notify_fail G-NOTIFY-SEND "notify-send failed: $(tail -1 "$ARTIFACTS/notify.log")"
sleep 1
scrot "$ARTIFACTS/13b-notify-send.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-send.json" 20 ||
    notify_fail G-NOTIFY-SEND "accessibility dump failed"
showing "$ARTIFACTS/a11y-notify-send.json" "Proof notify-send" ||
    notify_fail G-NOTIFY-SEND "no banner for the notify-send notification"
pass G-NOTIFY-SEND "notify-send (libnotify) gets server information and shows its banner"

# Its body is freedesktop body-markup (#1982): the subset is drawn as
# markup, <img> is stripped, and an unknown tag is literal text.
capabilities="$(gdbus call --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.GetCapabilities 2>&1)" ||
    notify_fail G-NOTIFY-MARKUP "GetCapabilities failed: $capabilities"
case "$capabilities" in
    *"'body-markup'"*) ;;
    *) notify_fail G-NOTIFY-MARKUP "GetCapabilities answered $capabilities, without body-markup" ;;
esac
showing "$ARTIFACTS/a11y-notify-send.json" "Sent with libnotify & <blink>" ||
    notify_fail G-NOTIFY-MARKUP "the banner does not show the sanitized body"
pass G-NOTIFY-MARKUP "body-markup is advertised; a banner draws its subset, strips <img> and shows an unknown tag as text"

# GNOME 51 panel.js sets messageTray.bannerBlocked while the date menu
# is open: the notification is only in the menu's list (#845). The open
# menu must show the title as often as the banner alone did (the list
# card and the banner card are built alike), not twice.
title_count() {
    jq --arg n "Proof notify-send" '[.[] | select(.showing and .name == $n)] | length' "$1"
}
banner_alone="$(title_count "$ARTIFACTS/a11y-notify-send.json")"
open_calendar
scrot "$ARTIFACTS/13c-banner-blocked.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-banner-blocked.json" 20 ||
    notify_fail G-NOTIFY-BLOCKED "accessibility dump failed"
with_menu="$(title_count "$ARTIFACTS/a11y-banner-blocked.json")"
[ "$with_menu" -ge 1 ] || notify_fail G-NOTIFY-BLOCKED "the date menu does not list the notification"
[ "$with_menu" = "$banner_alone" ] ||
    notify_fail G-NOTIFY-BLOCKED "the banner stays drawn over the open date menu ($with_menu showing, $banner_alone from the banner alone)"
pass G-NOTIFY-BLOCKED "the banner hides while the date menu is open; the notification shows only in its list"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-blocked-cleared.json" 20 --press "Clear all notifications" ||
    notify_fail G-NOTIFY-BLOCKED "could not press Clear"
sleep 1

xdotool key Escape
sleep 1

# The notification above had a link, and assistive tools read its cards.
# Once another banner replaces them, the next tool to connect must find the
# same shell: GTK aborted it on the link's stale label (#2385). Full CI runs on
# main failed first at G-NOTIFY-DND's press and then, once G-NOTIFY-IMAGE ran
# before it, at that gate's "Clear all notifications", because the next tool to connect aborts
# the shell.
link_shell="$(a11y_shell_pid)" || notify_fail G-NOTIFY-LINK-A11Y "expected exactly one owned shell"
notify "Proof After Link" "Replaces the banner with a link" || notify_fail G-NOTIFY-LINK-A11Y "Notify call failed"
sleep 1
open_calendar
for _ in 1 2; do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-after-link.json" 20 ||
        notify_fail G-NOTIFY-LINK-A11Y "accessibility dump failed"
done
[ "$(a11y_shell_pid || true)" = "$link_shell" ] ||
    notify_fail G-NOTIFY-LINK-A11Y "the shell exited when an assistive tool connected after a notification with a link"
showing "$ARTIFACTS/a11y-after-link.json" "Proof After Link" ||
    notify_fail G-NOTIFY-LINK-A11Y "the date menu does not list the next notification"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-after-link-cleared.json" 20 --press "Clear all notifications" ||
    notify_fail G-NOTIFY-LINK-A11Y "could not press Clear"
pass G-NOTIFY-LINK-A11Y "assistive tools connect to the same shell after a notification with a link is gone"
xdotool key Escape
sleep 1

# The image hints (#1982): a sender's picture is drawn beside the text,
# in the banner and in the date menu's list. image-data holds raw pixels;
# image-path names a file. Each is a solid colour nothing else draws.
notify_image() {
    gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify \
        -- "Tuna Desktop Proof" 0 "" "$1" "Sent with a picture" "[]" "$2" -1 >>"$ARTIFACTS/notify.log" 2>&1
}
# Pixels of colour $2 (R,G,B) in the screenshot $1.
color_count() {
    "$PY" - "$1" "$2" <<'PYEOF'
import sys
from PIL import Image
want = tuple(int(part) for part in sys.argv[2].split(","))
colors = Image.open(sys.argv[1]).convert("RGB").getcolors(1 << 24)
print(sum(n for n, color in colors if all(abs(a - b) <= 4 for a, b in zip(color, want))))
PYEOF
}
# The card draws 48x48 (2304 px); $1 is the screenshot, $2 the colour,
# $3 where it must show.
image_drawn() {
    drawn="$(color_count "$1" "$2")" || notify_fail G-NOTIFY-IMAGE "could not count the pixels of $1"
    [ "$drawn" -ge 2000 ] || notify_fail G-NOTIFY-IMAGE "$3 draws $drawn px of the picture, not its 48x48"
}
clear_image_list() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-image-cleared.json" 20 --press "Clear all notifications" ||
        notify_fail G-NOTIFY-IMAGE "could not press Clear"
    sleep 1
    xdotool key Escape
    sleep 1
}
data_color=255,0,200
path_color=0,255,120
scrot "$ARTIFACTS/13d-image-before.png" >/dev/null
for color in "$data_color" "$path_color"; do
    before="$(color_count "$ARTIFACTS/13d-image-before.png" "$color")" ||
        notify_fail G-NOTIFY-IMAGE "could not count the pixels before the banner"
    [ "$before" -lt 50 ] || notify_fail G-NOTIFY-IMAGE "$before px of $color show before any picture was sent"
done
image_data="$("$PY" -c 'import sys
side = 48
pixel = ", ".join(f"byte {part}" for part in sys.argv[1].split(","))
data = ", ".join([pixel] * (side * side))
print(f"{{\"image-data\": <({side}, {side}, {side * 3}, false, 8, 3, [{data}])>}}")' "$data_color")"
notify_image "Proof Image Data" "$image_data" ||
    notify_fail G-NOTIFY-IMAGE "Notify with image-data failed: $(tail -c 300 "$ARTIFACTS/notify.log")"
sleep 1
scrot "$ARTIFACTS/13e-image-data-banner.png" >/dev/null
image_drawn "$ARTIFACTS/13e-image-data-banner.png" "$data_color" "the image-data banner"
open_calendar
scrot "$ARTIFACTS/13f-image-data-list.png" >/dev/null
image_drawn "$ARTIFACTS/13f-image-data-list.png" "$data_color" "the date menu's list"
clear_image_list
image_file="$("$PY" -c 'import os, sys
from PIL import Image
path = os.path.abspath(sys.argv[1])
Image.new("RGB", (96, 96), tuple(int(part) for part in sys.argv[2].split(","))).save(path)
print(path)' "$ARTIFACTS/notify-image-path.png" "$path_color")" ||
    notify_fail G-NOTIFY-IMAGE "could not write the image-path picture"
notify_image "Proof Image Path" "{'image-path': <'$image_file'>}" ||
    notify_fail G-NOTIFY-IMAGE "Notify with image-path failed: $(tail -c 300 "$ARTIFACTS/notify.log")"
sleep 1
scrot "$ARTIFACTS/13g-image-path-banner.png" >/dev/null
image_drawn "$ARTIFACTS/13g-image-path-banner.png" "$path_color" "the image-path banner"
open_calendar
clear_image_list
pass G-NOTIFY-IMAGE "an image-data picture shows in the banner and the date menu's list, an image-path one in the banner"

# Inline reply (#1981), a Tuna addition: the banner's inline-reply action
# opens a field; what is typed there reaches the sender on Enter.
case "$capabilities" in
    *"'inline-reply'"*) ;;
    *) notify_fail G-NOTIFY-REPLY "GetCapabilities answered $capabilities, without inline-reply" ;;
esac
REPLY_SIGNALS="$ARTIFACTS/notify-reply-signals.txt"
gdbus monitor --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications >"$REPLY_SIGNALS" 2>&1 &
reply_monitor=$!
sleep 0.5
reply_fail() {
    kill "$reply_monitor" 2>/dev/null || true
    notify_fail G-NOTIFY-REPLY "$1"
}
# Critical: it opens expanded, its buttons showing, and never times out.
reply_id="$(gdbus call --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.Notify \
    -- "Tuna Desktop Proof" 0 "" "Proof Reply" "Lunch?" "['inline-reply', 'Reply']" \
    "{'urgency': <byte 2>}" -1 2>>"$ARTIFACTS/notify.log")" ||
    reply_fail "Notify failed: $(tail -1 "$ARTIFACTS/notify.log")"
reply_id="${reply_id#(uint32 }"
reply_id="${reply_id%,)}"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-reply-open.json" 20 --press "Reply" ||
    reply_fail "the banner has no Reply button"
sleep 1
xdotool type --delay 40 "on my way"
sleep 0.5
scrot "$ARTIFACTS/13h-inline-reply.png" >/dev/null
xdotool key Return
for _ in $(seq 1 50); do
    if grep -q "NotificationReplied" "$REPLY_SIGNALS"; then break; fi
    sleep 0.1
done
grep -qF "org.freedesktop.Notifications.NotificationReplied (uint32 $reply_id, 'on my way')" "$REPLY_SIGNALS" ||
    reply_fail "the sender did not receive the typed reply to $reply_id: $(tail -c 300 "$REPLY_SIGNALS")"
kill "$reply_monitor" 2>/dev/null || true
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-reply-sent.json" 20 ||
    notify_fail G-NOTIFY-REPLY "accessibility dump failed"
if showing "$ARTIFACTS/a11y-reply-sent.json" "Proof Reply"; then
    notify_fail G-NOTIFY-REPLY "the banner stays after its reply was sent"
fi
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-reply-cleared.json" 20 --press "Clear all notifications" ||
    notify_fail G-NOTIFY-REPLY "could not press Clear"
sleep 1
xdotool key Escape
sleep 1
pass G-NOTIFY-REPLY "a reply typed into a banner reaches the sender as NotificationReplied and the banner goes"

# Do Not Disturb from the quick-settings tile (the calendar's switch
# shares the same store).
xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd.json" 20 --press "Do Not Disturb" ||
    notify_fail G-NOTIFY-DND "could not press Do Not Disturb"
xdotool key Escape
sleep 1
notify "Quiet Note" "Held back by Do Not Disturb" || notify_fail G-NOTIFY-DND "Notify call failed"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-banner.json" 20 ||
    notify_fail G-NOTIFY-DND "accessibility dump failed"
if showing "$ARTIFACTS/a11y-dnd-banner.json" "Quiet Note"; then
    notify_fail G-NOTIFY-DND "a banner showed with Do Not Disturb on"
fi
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-list.json" 20 ||
    notify_fail G-NOTIFY-DND "accessibility dump failed"
showing "$ARTIFACTS/a11y-dnd-list.json" "Quiet Note" ||
    notify_fail G-NOTIFY-DND "the held-back notification is missing from the list"
pass G-NOTIFY-DND "Do Not Disturb holds banners back but keeps the list"
scrot "$ARTIFACTS/14-dnd-list.png" >/dev/null

# GNOME 51 groups an app's notifications: collapsed, the newest card
# shows in full with the older ones peeking out under it; pressing the
# group expands it under a header with a Collapse button.
notify "Quiet Two" "A second note from the same app" || notify_fail G-NOTIFY-GROUP "Notify call failed"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-group.json" 20 ||
    notify_fail G-NOTIFY-GROUP "accessibility dump failed"
scrot "$ARTIFACTS/14b-notification-group.png" >/dev/null
jq -e 'any(.[]; .name == "Tuna Desktop Proof" and (.role == "push button" or .role == "button") and .showing)' \
    "$ARTIFACTS/a11y-group.json" >/dev/null ||
    notify_fail G-NOTIFY-GROUP "no collapsed group named for the app"
showing "$ARTIFACTS/a11y-group.json" "Quiet Two" ||
    notify_fail G-NOTIFY-GROUP "the collapsed group does not show its newest card"
if showing "$ARTIFACTS/a11y-group.json" "Quiet Note"; then
    notify_fail G-NOTIFY-GROUP "the older card shows in full in a collapsed group"
fi
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-group-open.json" 20 \
    --press "Tuna Desktop Proof" || notify_fail G-NOTIFY-GROUP "could not press the group"
scrot "$ARTIFACTS/14c-notification-group-expanded.png" >/dev/null
for name in "Quiet Two" "Quiet Note" "Collapse"; do
    showing "$ARTIFACTS/a11y-group-open.json" "$name" ||
        notify_fail G-NOTIFY-GROUP "the expanded group does not show \"$name\""
done
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-group-cleared.json" 20 \
    --press "Clear all notifications" || notify_fail G-NOTIFY-GROUP "could not press Clear"
showing "$ARTIFACTS/a11y-group-cleared.json" "No Notifications" ||
    notify_fail G-NOTIFY-GROUP "Clear did not empty the grouped list"
pass G-NOTIFY-GROUP "an app's notifications group, collapsed, and expand on press"

# Conversations (#1982), a Tuna addition: two notifications sharing a
# category and an x-tuna-thread stack as their own group with a visible
# count; one alone in its conversation stays in the app's group with the
# plain one. The calendar is open on an empty list.
notify_thread() {
    gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify \
        -- "Tuna Desktop Proof" 0 "" "$1" "Sent in a conversation" "[]" \
        "{'category': <'im.received'>, 'x-tuna-thread': <'$2'>}" -1 >>"$ARTIFACTS/notify.log" 2>&1
}
# In the dump $1, a showing group (not its title label) named $2 holds a
# showing node named $3. The dump lists each node before its children.
group_holds() {
    jq -e --arg group "$2" --arg name "$3" '
        . as $all
        | any(range(length);
            . as $at | $all[$at] as $node
            | $node.name == $group and $node.showing and $node.role != "label"
            and ([label $end | $all[$at + 1:][]
                    | if .depth <= $node.depth then break $end else . end]
                | any(.[]; .showing and .name == $name)))' "$1" >/dev/null
}
notify_thread "Thread One" "room-7" || notify_fail G-NOTIFY-THREAD "Notify call failed"
notify_thread "Other Thread" "room-8" || notify_fail G-NOTIFY-THREAD "Notify call failed"
notify_thread "Thread Two" "room-7" || notify_fail G-NOTIFY-THREAD "Notify call failed"
notify "No Thread" "A note outside any conversation" || notify_fail G-NOTIFY-THREAD "Notify call failed"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-thread.json" 20 ||
    notify_fail G-NOTIFY-THREAD "accessibility dump failed"
scrot "$ARTIFACTS/14d-notification-thread.png" >/dev/null
THREAD_GROUP="Tuna Desktop Proof: Thread Two"
button_showing "$ARTIFACTS/a11y-thread.json" "$THREAD_GROUP" ||
    notify_fail G-NOTIFY-THREAD "no collapsed group named for the conversation"
group_holds "$ARTIFACTS/a11y-thread.json" "$THREAD_GROUP" "2" ||
    notify_fail G-NOTIFY-THREAD "the collapsed conversation does not show its count"
button_showing "$ARTIFACTS/a11y-thread.json" "Tuna Desktop Proof" ||
    notify_fail G-NOTIFY-THREAD "the app's other notifications have no group of their own"
group_holds "$ARTIFACTS/a11y-thread.json" "Tuna Desktop Proof" "No Thread" ||
    notify_fail G-NOTIFY-THREAD "the app's group does not show its newest card"
for name in "Thread One" "Other Thread"; do
    if showing "$ARTIFACTS/a11y-thread.json" "$name"; then
        notify_fail G-NOTIFY-THREAD "\"$name\" shows in full in a collapsed group"
    fi
done
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-thread-open.json" 20 \
    --press "$THREAD_GROUP" || notify_fail G-NOTIFY-THREAD "could not press the conversation"
scrot "$ARTIFACTS/14e-notification-thread-expanded.png" >/dev/null
for name in "Thread Two" "Thread One" "2" "Collapse"; do
    group_holds "$ARTIFACTS/a11y-thread-open.json" "$THREAD_GROUP" "$name" ||
        notify_fail G-NOTIFY-THREAD "the expanded conversation does not show \"$name\""
done
button_showing "$ARTIFACTS/a11y-thread-open.json" "Tuna Desktop Proof" ||
    notify_fail G-NOTIFY-THREAD "the app's group did not stay collapsed"
if showing "$ARTIFACTS/a11y-thread-open.json" "Other Thread"; then
    notify_fail G-NOTIFY-THREAD "expanding the conversation expanded the app's group"
fi
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-thread-cleared.json" 20 \
    --press "Clear all notifications" || notify_fail G-NOTIFY-THREAD "could not press Clear"
showing "$ARTIFACTS/a11y-thread-cleared.json" "No Notifications" ||
    notify_fail G-NOTIFY-THREAD "Clear did not empty the list"
pass G-NOTIFY-THREAD "a conversation groups apart from its app's others, with its count, and expands on press"
xdotool key Escape
# The next click belongs to the panel, after the calendar's popup grab
# has actually closed and returned pointer focus.
for _ in $(seq 1 20); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-group-closed.json" 20 || notify_fail G-NOTIFY-GROUP "post-Escape calendar dump failed"
    showing "$ARTIFACTS/a11y-group-closed.json" "No Notifications" || break
    sleep 0.1
done
if showing "$ARTIFACTS/a11y-group-closed.json" "No Notifications"; then notify_fail G-NOTIFY-GROUP "Escape did not close the calendar before opening quick settings"; fi

# Per-app notification policy (#348): the first notification registers
# the app in application-children so GNOME Settings lists it; disabling
# the app drops its banners and keeps it out of the list.
POLICY_APP="tuna-proof-notes"
POLICY_DESKTOP_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
POLICY_DESKTOP_FILE="$POLICY_DESKTOP_DIR/$POLICY_APP.desktop"
POLICY_CHILDREN_BEFORE=$(gsettings get org.gnome.desktop.notifications application-children)
POLICY_BANNERS_BEFORE=$(gsettings get org.gnome.desktop.notifications show-banners)
# Banners must be globally allowed for this gate; the key mirrors to the
# DND toggle live, whatever the preceding gates left behind.
tuna_gsettings_set org.gnome.desktop.notifications show-banners true
sleep 1
mkdir -p "$POLICY_DESKTOP_DIR"
printf '[Desktop Entry]\nName=Tuna Proof Notes\nExec=true\nType=Application\n' >"$POLICY_DESKTOP_FILE"
notify_hinted "Policy First" "Filed while the app is enabled" || notify_fail G-NOTIFY-POLICY "Notify call failed"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-first.json" 20 ||
    notify_fail G-NOTIFY-POLICY "accessibility dump failed"
showing "$ARTIFACTS/a11y-policy-first.json" "Policy First" ||
    notify_fail G-NOTIFY-POLICY "no banner for a notification from an enabled app"
gsettings get org.gnome.desktop.notifications application-children | grep -q "$POLICY_APP" ||
    notify_fail G-NOTIFY-POLICY "the first notification did not register the app in application-children"
tuna_gsettings_set "org.gnome.desktop.notifications.application:/org/gnome/desktop/notifications/application/$POLICY_APP/" enable false
sleep 1
notify_hinted "Policy Held" "Hidden while the app is disabled" || notify_fail G-NOTIFY-POLICY "Notify call failed"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-held.json" 20 ||
    notify_fail G-NOTIFY-POLICY "accessibility dump failed"
if showing "$ARTIFACTS/a11y-policy-held.json" "Policy Held"; then
    notify_fail G-NOTIFY-POLICY "a disabled app's notification showed a banner"
fi
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-list.json" 20 ||
    notify_fail G-NOTIFY-POLICY "accessibility dump failed"
# GNOME takes the disabled app's whole source out of the tray
# (`_onSourceEnableChanged`): what it filed while enabled hides too.
for policy_title in "Policy First" "Policy Held"; do
    if showing "$ARTIFACTS/a11y-policy-list.json" "$policy_title"; then
        notify_fail G-NOTIFY-POLICY "the disabled app's \"$policy_title\" is in the list"
    fi
done
# Enabled again, its source comes back with both notifications.
tuna_gsettings_set "org.gnome.desktop.notifications.application:/org/gnome/desktop/notifications/application/$POLICY_APP/" enable true
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-restored.json" 20 ||
    notify_fail G-NOTIFY-POLICY "accessibility dump failed"
# The two come back as one collapsed group showing the newest; pressing
# the group (named for the app) shows both.
showing "$ARTIFACTS/a11y-policy-restored.json" "Policy Held" ||
    notify_fail G-NOTIFY-POLICY "re-enabling the app did not bring \"Policy Held\" back to the list"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-restored-open.json" 20 \
    --press "Tuna Proof Notes" || notify_fail G-NOTIFY-POLICY "could not press the restored group"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-restored-open.json" 20 ||
    notify_fail G-NOTIFY-POLICY "accessibility dump failed"
for policy_title in "Policy First" "Policy Held"; do
    showing "$ARTIFACTS/a11y-policy-restored-open.json" "$policy_title" ||
        notify_fail G-NOTIFY-POLICY "re-enabling the app did not bring \"$policy_title\" back to the list"
done
pass G-NOTIFY-POLICY "first notify registers the app; disabling it hides its banners and list entries, re-enabling brings them back"
# Leave the list empty and the settings as found for the next gates.
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-cleared.json" 20 \
    --press "Clear all notifications" || notify_fail G-NOTIFY-POLICY "could not press Clear"
showing "$ARTIFACTS/a11y-policy-cleared.json" "No Notifications" ||
    notify_fail G-NOTIFY-POLICY "Clear did not empty the policy list"
xdotool key Escape
sleep 1
tuna_gsettings_set org.gnome.desktop.notifications application-children "$POLICY_CHILDREN_BEFORE"
tuna_gsettings_set org.gnome.desktop.notifications show-banners "$POLICY_BANNERS_BEFORE"
rm -f "$POLICY_DESKTOP_FILE"

# Quick-settings services (#55): each toggle is read back from its daemon.
sysprop() {
    gdbus call --system --dest "$1" --object-path "$2" \
        --method org.freedesktop.DBus.Properties.Get "$3" "$4" 2>>"$ARTIFACTS/stubs.log"
}
qs_press() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-$2.json" 20 --press "$1"
}
open_qs
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-services.json" 20 ||
    fail G-QS-SERVICES "accessibility dump failed"
scrot "$ARTIFACTS/15-quick-settings-services.png" >/dev/null
for label in "Wi-Fi" "Wired" "Bluetooth" "Power Mode" "Brightness" "Volume"; do
    showing "$ARTIFACTS/a11y-qs-services.json" "$label" ||
        fail G-QS-SERVICES "no '$label' control with its daemon on the bus"
done
pass G-QS-SERVICES "quick settings shows a tile per service on the bus"
# Its menu toggles exist while their daemons are on the bus.
xdotool key Escape
sleep 1
keyboard_quick_settings_proof
open_qs

# An external writer must update both DND chrome and the banner policy.
tuna_gsettings_set org.gnome.desktop.notifications show-banners true
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-external-off.json" 20 ||
    fail G-SETTINGS-NOTIFICATIONS "DND off dump failed"
jq -e 'any(.[]; .name == "Do Not Disturb" and .role == "toggle button" and .showing and (.checked | not))' \
    "$ARTIFACTS/a11y-dnd-external-off.json" >/dev/null || fail G-SETTINGS-NOTIFICATIONS "external true did not uncheck DND"
tuna_gsettings_set org.gnome.desktop.notifications show-banners false
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-external-on.json" 20 ||
    fail G-SETTINGS-NOTIFICATIONS "DND on dump failed"
jq -e 'any(.[]; .name == "Do Not Disturb" and .role == "toggle button" and .showing and .checked)' \
    "$ARTIFACTS/a11y-dnd-external-on.json" >/dev/null || fail G-SETTINGS-NOTIFICATIONS "external false did not check DND"
xdotool key Escape
sleep 1
notify "External Quiet" "External show-banners false" || fail G-SETTINGS-NOTIFICATIONS "Notify failed"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-external-quiet.json" 20 ||
    fail G-SETTINGS-NOTIFICATIONS "quiet banner dump failed"
if showing "$ARTIFACTS/a11y-dnd-external-quiet.json" "External Quiet"; then
    fail G-SETTINGS-NOTIFICATIONS "external false allowed a banner"
fi
tuna_gsettings_set org.gnome.desktop.notifications show-banners true
sleep 1
notify "External Banner" "External show-banners true" || fail G-SETTINGS-NOTIFICATIONS "Notify failed"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-external-banner.json" 20 ||
    fail G-SETTINGS-NOTIFICATIONS "allowed banner dump failed"
showing "$ARTIFACTS/a11y-dnd-external-banner.json" "External Banner" ||
    fail G-SETTINGS-NOTIFICATIONS "external true did not allow a banner"
# Expire the banner and return to the preceding proof's DND-on state.
xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
sleep 3.5
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-external-cleared.json" 20 --press "Clear all notifications" ||
    fail G-SETTINGS-NOTIFICATIONS "could not clear external proof notifications"
xdotool key Escape
tuna_gsettings_set org.gnome.desktop.notifications show-banners false
sleep 1
open_qs
pass G-SETTINGS-NOTIFICATIONS "external show-banners flips update DND toggle and suppress/allow banners"

# GNOME's Wi-Fi menu: opening it scans; the saved network comes first,
# then by signal; the hidden one is left out; a saved network activates
# its connection and becomes the tile's subtitle.
qs_press "Wi-Fi Menu" wifi-menu || fail G-QS-WIFI-MENU "could not open the Wi-Fi menu"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wifi-menu.json" 20 ||
    fail G-QS-WIFI-MENU "accessibility dump failed"
scrot "$ARTIFACTS/15b-wifi-menu.png" >/dev/null
grep -q '^RequestScan' "$TUNA_STUB_NM_LOG" 2>/dev/null ||
    fail G-QS-WIFI-MENU "opening the menu did not ask NetworkManager to scan"
order="$(jq -r '[.[] | select(.showing) | .name | select(test("Signal strength"))] | join("|")' \
    "$ARTIFACTS/a11y-qs-wifi-menu.json")"
want="Tuna Desktop Home, Secure, Signal strength 70%|Tuna Desktop Cafe, Not secure, Signal strength 85%|Tuna Desktop Office, Secure, Signal strength 60%|Tuna Desktop Guest, Secure, Signal strength 50%"
[ "$order" = "$want" ] || fail G-QS-WIFI-MENU "networks are '$order', not '$want'"
qs_press "Tuna Desktop Home, Secure, Signal strength 70%" wifi-home ||
    fail G-QS-WIFI-MENU "could not press Tuna Desktop Home"
grep -q "^ActivateConnection /org/freedesktop/NetworkManager/Settings/1" "$TUNA_STUB_NM_LOG" ||
    fail G-QS-WIFI-MENU "Tuna Desktop Home did not activate its saved connection"
# Picking a network closes the panel, as GNOME's menus do.
sleep 1.5
open_qs
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wifi-on.json" 20 ||
    fail G-QS-WIFI-MENU "accessibility dump failed"
showing "$ARTIFACTS/a11y-qs-wifi-on.json" "Tuna Desktop Home" ||
    fail G-QS-WIFI-MENU "the tile does not name the connected network"
pass G-QS-WIFI-MENU "the Wi-Fi menu scans, lists networks as GNOME does, and activates a saved one"

# GNOME's wired menu: the active profile is one row named for the device
# with a Disconnect subtitle; it takes the device down. The toggle then
# brings the profile back and shows checked.
wired_checked() {
    jq -e --arg want "$2" 'any(.[]; .name == "Wired" and .role == "toggle button"
        and (.checked | tostring) == $want)' "$1" >/dev/null
}
wired_checked "$ARTIFACTS/a11y-qs-wifi-on.json" true ||
    fail G-QS-WIRED "the Wired tile is not checked with its profile up"
qs_press "Wired Menu" wired-menu || fail G-QS-WIRED "could not open the wired menu"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wired-menu.json" 20 ||
    fail G-QS-WIRED "accessibility dump failed"
scrot "$ARTIFACTS/15e-wired-menu.png" >/dev/null
# GNOME 51 quickSettings.js _setDimmed darkens only the grid behind an
# open menu; the panel stays opaque (#847: libadwaita's .dimmed made it
# 55% opaque). The open frame must hold the opaque dimmed surface
# #202023 in the panel's padding, not a blend with what is behind it.
"$PY" - "$ARTIFACTS/15e-wired-menu.png" <<'PYEOF' || fail G-QS-DIM-OPAQUE "the dimmed panel is not opaque #202023 (translucent?)"
import sys
from PIL import Image
img = Image.open(sys.argv[1]).convert("RGB")
w, h = img.size
px = img.load()
def near(p):
    return all(abs(a - b) <= 3 for a, b in zip(p, (0x20, 0x20, 0x23)))
rows = 0
for y in range(h):
    run = best = 0
    for x in range(w // 2, w):
        run = run + 1 if near(px[x, y]) else 0
        best = max(best, run)
    rows += best >= 12
print(f"rows with an opaque #202023 run: {rows}")
sys.exit(0 if rows >= 20 else 1)
PYEOF
pass G-QS-DIM-OPAQUE "an open toggle menu dims the grid while the panel stays opaque"
showing "$ARTIFACTS/a11y-qs-wired-menu.json" "Disconnect Wired" ||
    fail G-QS-WIRED "the menu has no Disconnect row for the active profile"
showing "$ARTIFACTS/a11y-qs-wired-menu.json" "Wired Settings" ||
    fail G-QS-WIRED "the menu has no Wired Settings item"
qs_press "Disconnect Wired" wired-off || fail G-QS-WIRED "could not press Disconnect"
grep -q "^Disconnect /org/freedesktop/NetworkManager/Devices/1" "$TUNA_STUB_NM_LOG" ||
    fail G-QS-WIRED "Disconnect did not take the device down"
sleep 1.5
open_qs
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wired-off.json" 20 ||
    fail G-QS-WIRED "accessibility dump failed"
wired_checked "$ARTIFACTS/a11y-qs-wired-off.json" false ||
    fail G-QS-WIRED "the Wired tile stayed checked with the device down"
qs_press "Wired" wired-on || fail G-QS-WIRED "could not press the Wired tile"
grep -q "^ActivateConnection /org/freedesktop/NetworkManager/Settings/3 /org/freedesktop/NetworkManager/Devices/1" \
    "$TUNA_STUB_NM_LOG" || fail G-QS-WIRED "the Wired tile did not bring its profile back"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wired-on.json" 20 ||
    fail G-QS-WIRED "accessibility dump failed"
wired_checked "$ARTIFACTS/a11y-qs-wired-on.json" true ||
    fail G-QS-WIRED "the Wired tile is not checked again"
pass G-QS-WIRED "the wired menu disconnects the profile and the Wired tile brings it back, as GNOME's do"

# GNOME's network agent: an unsaved WPA2 network makes NetworkManager
# ask the shell's agent, which shows GNOME's dialog; the typed password
# goes back to NetworkManager.
grep -q "network agent registered" "$LOG" || fail G-NM-AGENT "the shell never registered a secret agent"
qs_press "Wi-Fi Menu" wifi-menu-again || fail G-NM-AGENT "could not reopen the Wi-Fi menu"
sleep 1
qs_press "Tuna Desktop Guest, Secure, Signal strength 50%" wifi-guest ||
    fail G-NM-AGENT "could not press Tuna Desktop Guest"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-nm-agent.json" 20 ||
    fail G-NM-AGENT "accessibility dump failed"
showing "$ARTIFACTS/a11y-nm-agent.json" "Authentication required" ||
    fail G-NM-AGENT "no Authentication required dialog"
scrot "$ARTIFACTS/15d-network-agent.png" >/dev/null
xdotool type --delay 30 "guest-pass-$$"
xdotool key Return
for _ in $(seq 1 20); do grep -q "^Secrets" "$TUNA_STUB_NM_LOG" && break; sleep 0.5; done
grep -q "^Secrets psk=guest-pass-$$" "$TUNA_STUB_NM_LOG" ||
    fail G-NM-AGENT "NetworkManager got $(grep "^Secrets" "$TUNA_STUB_NM_LOG" || echo nothing), not the typed password"
pass G-NM-AGENT "an unsaved secured network asks for its password in GNOME's dialog"
sleep 1

# A real private Secret Service, accessed by libsecret's secret-tool.
command -v secret-tool >/dev/null || fail G-NM-ENTERPRISE "libsecret secret-tool is required"
command -v gnome-keyring-daemon >/dev/null || fail G-NM-ENTERPRISE "GNOME Keyring is required"
printf 'tuna-proof-keyring\n' | gnome-keyring-daemon --unlock --components=secrets --control-directory="$ARTIFACTS/keyring-control" >"$ARTIFACTS/keyring.log" 2>&1
# The daemon's parent returns before the child owns org.freedesktop.secrets.
# A lookup in that gap makes the bus activate a second, locked keyring
# daemon whose store needs gcr-prompter, which has no display here (#528).
# Wait until the name belongs to the daemon unlocked above.
keyring_owns_secrets() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.freedesktop.secrets 2>/dev/null | grep -q true || return 1
    owner="$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner org.freedesktop.secrets | sed -n "s/^('\(.*\)',)$/\1/p")"
    pid="$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetConnectionUnixProcessID "$owner" | sed -n 's/^(uint32 \([0-9]*\),)$/\1/p')"
    [ -n "$pid" ] && tr '\0' ' ' <"/proc/$pid/cmdline" | grep -qF -- "--control-directory=$ARTIFACTS/keyring-control"
}
for _ in $(seq 1 100); do keyring_owns_secrets && break; sleep 0.1; done
keyring_owns_secrets || fail G-NM-ENTERPRISE "the unlocked GNOME Keyring never owned org.freedesktop.secrets"
TUNA_NM_VPN_PLUGIN_DIR="$ARTIFACTS/vpn-plugins"
TUNA_NM_VPN_PROOF=1
export TUNA_NM_VPN_PLUGIN_DIR TUNA_NM_VPN_PROOF
# The shell inherited this directory at startup (set beside the NM log).
mkdir -p "$TUNA_NM_VPN_PLUGIN_DIR"
cat >"$TUNA_NM_VPN_PLUGIN_DIR/proof-auth" <<'VPNHELPER'
#!/bin/sh
# A real external-ui plugin protocol: consume connection data through DONE.
while IFS= read -r line; do [ "$line" = DONE ] && break; done
cat <<'UI'
[VPN Plugin UI]
Version=2
Title=VPN authentication
Description=Connect to Tuna Desktop VPN
[username]
Value=alice
ShouldAsk=false
[password]
Value=
ShouldAsk=true
Label=VPN Password
IsSecret=true
UI
VPNHELPER
chmod +x "$TUNA_NM_VPN_PLUGIN_DIR/proof-auth"
cat >"$TUNA_NM_VPN_PLUGIN_DIR/proof.name" <<VPNNAME
[VPN Connection]
service=org.tuna.Proof.VPN
[GNOME]
auth-dialog=$TUNA_NM_VPN_PLUGIN_DIR/proof-auth
supports-external-ui-mode=true
supports-hints=true
VPNNAME
nm_request() {
    gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
        --object-path /org/freedesktop/NetworkManager --method org.tuna.Proof.Network.RequestSecrets "$1" "$2" >/dev/null
}
nm_answered() {
    for _ in $(seq 1 30); do grep -q "$1" "$TUNA_STUB_NM_LOG" && return 0; sleep 0.5; done
    return 1
}
nm_request enterprise 1
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-nm-enterprise.json" 20 || fail G-NM-ENTERPRISE "dump failed"
showing "$ARTIFACTS/a11y-nm-enterprise.json" Username || fail G-NM-ENTERPRISE "no identity field"
showing "$ARTIFACTS/a11y-nm-enterprise.json" Password || fail G-NM-ENTERPRISE "no EAP password field"
scrot "$ARTIFACTS/15e-network-enterprise.png" >/dev/null
xdotool key ctrl+a
xdotool type --delay 20 alice
xdotool key Tab
xdotool type --delay 20 enterprise-password
xdotool key Return
nm_answered '^ProofSecrets enterprise flags=1 identity=alice password=enterprise-password' || fail G-NM-ENTERPRISE "identity and password did not reach NM"
# No interaction: the second request must use the actual keyring item.
nm_request enterprise 0
nm_answered '^ProofSecrets enterprise flags=0 identity=alice password=enterprise-password' || fail G-NM-ENTERPRISE "keyring lookup did not answer without a dialog"
secret-tool lookup connection-uuid 00000000-0000-4000-8000-000000000211 setting-name 802-1x setting-key password | grep -qx enterprise-password || fail G-NM-ENTERPRISE "secret is absent from GNOME Keyring"
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager --method org.tuna.Proof.Network.DeleteSecrets enterprise >/dev/null
nm_answered '^ProofSecrets enterprise deleted' || fail G-NM-ENTERPRISE "DeleteSecrets failed"
if secret-tool lookup connection-uuid 00000000-0000-4000-8000-000000000211 setting-name 802-1x setting-key password >/dev/null; then fail G-NM-ENTERPRISE "DeleteSecrets retained the keyring item"; fi
nm_request tls 1
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-nm-tls.json" 20 || fail G-NM-ENTERPRISE "TLS dump failed"
showing "$ARTIFACTS/a11y-nm-tls.json" "Private key password" || fail G-NM-ENTERPRISE "TLS did not ask for the private-key password"
xdotool type --delay 20 private-key-password
xdotool key Return
nm_answered '^ProofSecrets tls flags=1 private-key-password=private-key-password' || fail G-NM-ENTERPRISE "TLS secret did not reach NM"
pass G-NM-ENTERPRISE "802.1X identity/password and TLS key password; user secret stored, reused without interaction and deleted through libsecret"
nm_request vpn 1
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-nm-vpn.json" 20 || fail G-NM-VPN "VPN dump failed"
showing "$ARTIFACTS/a11y-nm-vpn.json" "VPN authentication" || fail G-NM-VPN "no plugin-provided title"
showing "$ARTIFACTS/a11y-nm-vpn.json" "VPN Password" || fail G-NM-VPN "no plugin-provided secret field"
scrot "$ARTIFACTS/15f-network-vpn.png" >/dev/null
xdotool type --delay 20 vpn-password
xdotool key Return
nm_answered '^ProofSecrets vpn flags=1 password=vpn-password username=alice' || fail G-NM-VPN "VPN secrets dictionary is wrong"
nm_request vpn 0
nm_answered '^ProofSecrets vpn flags=0 password=vpn-password username=alice' || fail G-NM-VPN "stored VPN password not reused"
pass G-NM-VPN "external-UI VPN helper drives shell prompt, returned secret dictionary and keyring reuse"

# PopupSubMenu.open/close in the running shell (#3021): the shell traces
# each distinct frame it draws, read here on the frozen proof clock.
submenu_clock_fail() {
    real_clock
    fail G-TRANSIENT-POPUP-SUBMENU-CLOCK "$1"
}
# The popup-submenu lines the shell logged from line $1 of its log on.
submenu_lines() {
    sed -n "$1,\$p" "$LOG" | grep -a '^tuna-shell-gtk: transient popup-submenu ' || true
}
# Wait up to 5 s for a frame logged from line $1 on whose extent and arrow
# angle are $2 and $3.
submenu_frame() {
    sf_end=$(($(date +%s) + 5))
    while [ "$(date +%s)" -le "$sf_end" ]; do
        submenu_lines "$1" | awk -v e="$2" -v a="$3" '
            $4 == "frame" {
                split($5, x, "="); split($6, y, "=")
                de = x[2] - e; da = y[2] - a
                if (de * de < 0.000004 && da * da < 0.04) found = 1
            }
            END { exit !found }' && return 0
        sleep 0.05
    done
    return 1
}
# Press the adapter's item with the clock at $2 ms, then step it 50 and
# 250 ms on: $1 names the direction, $3/$4, $5/$6 and $7/$8 are the extent
# and angle due 0, 50 and 250 ms in.
submenu_samples() {
    ss_press=$(($(wc -l <"$LOG") + 1))
    qs_press "Wired (enp1s0)" "submenu-clock-$1" ||
        submenu_clock_fail "could not press the adapter's item to $1 its submenu"
    wait_log "$ss_press" '^tuna-shell-gtk: transient popup-submenu frame ' 5 ||
        submenu_clock_fail "the submenu drew no frame on $1"
    # A menu that needs a scrollbar lands its submenu at once, as GNOME's does.
    submenu_frame "$ss_press" "$3" "$4" ||
        submenu_clock_fail "the submenu did not start its $1 animation at extent $3, angle $4 (if it landed at once, the quick settings menu needs a scrollbar at this size, or animations are off): $(submenu_lines "$ss_press" | head -3)"
    ss_mark=$(($(wc -l <"$LOG") + 1))
    anim_clock $(($2 + 50))
    submenu_frame "$ss_mark" "$5" "$6" ||
        submenu_clock_fail "50 ms into its $1 the submenu was not at extent $5, angle $6 (250 ms ease-out expo): $(submenu_lines "$ss_mark" | tail -3)"
    ! submenu_lines "$ss_press" | grep -q ' settled ' ||
        submenu_clock_fail "the submenu's $1 settled before 250 ms"
    ss_mark=$(($(wc -l <"$LOG") + 1))
    anim_clock $(($2 + 250))
    submenu_frame "$ss_mark" "$7" "$8" ||
        submenu_clock_fail "250 ms into its $1 the submenu was not at extent $7, angle $8: $(submenu_lines "$ss_mark" | tail -3)"
    wait_log "$ss_mark" '^tuna-shell-gtk: transient popup-submenu settled after 250 ms of 250 ms$' 5 ||
        submenu_clock_fail "the submenu's $1 did not settle at 250 ms"
}

# NMSectionItem use-submenu changes live when a second adapter arrives.
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager --method org.tuna.Proof.Network.SecondWired true >/dev/null
sleep 1
open_qs
submenu_menu_mark=$(($(wc -l <"$LOG") + 1))
qs_press "Wired Menu" wired-several || fail G-NM-WIRED "could not open wired menu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wired-several.json" 20 || fail G-NM-WIRED "dump failed"
showing "$ARTIFACTS/a11y-wired-several.json" "Wired (enp1s0)" || fail G-NM-WIRED "first adapter has no submenu"
showing "$ARTIFACTS/a11y-wired-several.json" "Wired (enp2s0)" || fail G-NM-WIRED "second adapter has no submenu"
# The Wired menu's own open runs on the real clock: let it end first.
wait_log "$submenu_menu_mark" '^tuna-shell-gtk: transient submenu settled ' 10 ||
    fail G-TRANSIENT-POPUP-SUBMENU-CLOCK "the Wired menu never finished opening"
anim_clock 0
cstate '.animation_clock_manual' "submenu frozen clock" ||
    submenu_clock_fail "the clock did not freeze"
# Expanded at 0 ms, then collapsed at 250 ms, which leaves it closed for
# G-NM-WIRED.
submenu_samples open 0 0 0 0.75 67.5 1 90
submenu_samples close 250 1 90 0.25 22.5 0 0
real_clock
pass G-TRANSIENT-POPUP-SUBMENU-CLOCK "in the running shell, the wired adapter's popup submenu expands and collapses over 250 ms ease-out expo on the proof clock: traced extent 0, 0.75, 1 and arrow 0, 67.5, 90 degrees at 0, 50 and 250 ms, the reverse on close, settled only at 250 ms"
qs_press "Wired (enp1s0)" wired-submenu || fail G-NM-WIRED "could not expand adapter submenu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wired-submenu.json" 20 || fail G-NM-WIRED "submenu dump failed"
"$PY" - "$ARTIFACTS/a11y-wired-submenu.json" <<'WIREDTREE' || fail G-NM-WIRED "connection action not inside expanded adapter"
import json, sys
nodes = json.load(open(sys.argv[1]))
# PopupSubMenuMenuItem and its submenu share one group: the rows sit in
# the group of the adapter's item, not in the other adapter's.
item = next(i for i, n in enumerate(nodes) if n['name'] == 'Wired (enp1s0)' and n['role'] != 'label')
start = max(i for i in range(item) if nodes[i]['depth'] < nodes[item]['depth'])
end = next((i for i in range(start + 1, len(nodes)) if nodes[i]['depth'] <= nodes[start]['depth']), len(nodes))
assert not any(n['name'] == 'Wired (enp2s0)' for n in nodes[start + 1:end])
assert any(n['showing'] and n['name'] == 'Disconnect Wired' for n in nodes[start + 1:end])
WIREDTREE
scrot "$ARTIFACTS/15g-wired-submenus.png" >/dev/null
xdotool key Escape
sleep 0.5
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager --method org.tuna.Proof.Network.SecondWired false >/dev/null
pass G-NM-WIRED "each wired adapter has its own expandable connection submenu"
open_qs

qs_press "Wi-Fi" wifi || fail G-QS-WIFI "could not press Wi-Fi"
sysprop org.freedesktop.NetworkManager /org/freedesktop/NetworkManager \
    org.freedesktop.NetworkManager WirelessEnabled | grep -q false ||
    fail G-QS-WIFI "NetworkManager's WirelessEnabled is still true"
pass G-QS-WIFI "the Wi-Fi tile turns NetworkManager's radio off"

# With the radio off, pulling the cable leaves no connection at all: the
# panel says so, until the profile comes back.
offline_mark=$(($(wc -l <"$LOG") + 1))
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager/Devices/1 \
    --method org.freedesktop.NetworkManager.Device.Disconnect >/dev/null
wait_log "$offline_mark" '^tuna-shell-gtk: network indicator network-offline-symbolic$' 5 ||
    fail G-NET-OFFLINE "the panel did not show the disconnected indicator"
offline_mark=$(($(wc -l <"$LOG") + 1))
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager \
    --method org.freedesktop.NetworkManager.ActivateConnection \
    /org/freedesktop/NetworkManager/Settings/3 /org/freedesktop/NetworkManager/Devices/1 / >/dev/null
wait_log "$offline_mark" '^tuna-shell-gtk: network indicator network-wired-symbolic$' 5 ||
    fail G-NET-OFFLINE "the indicator did not return with the cable"
pass G-NET-OFFLINE "the panel shows network-offline-symbolic while NetworkManager has no connection"

# GNOME's Bluetooth menu: paired devices only, connected first; the
# tile names the connected one; a row connects its device.
qs_press "Bluetooth Menu" bt-menu || fail G-QS-BT-MENU "could not open the Bluetooth menu"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-bt-menu.json" 20 ||
    fail G-QS-BT-MENU "accessibility dump failed"
scrot "$ARTIFACTS/15c-bluetooth-menu.png" >/dev/null
order="$(jq -r '[.[] | select(.showing) | .name | select(test("^(Connect to|Disconnect) "))] | join("|")' \
    "$ARTIFACTS/a11y-qs-bt-menu.json")"
want="Disconnect Keyboard|Connect to Headphones"
[ "$order" = "$want" ] || fail G-QS-BT-MENU "devices are '$order', not '$want'"
[ "$(jq '[.[] | select(.showing and .name == "Keyboard")] | length' "$ARTIFACTS/a11y-qs-bt-menu.json")" -gt 0 ] ||
    fail G-QS-BT-MENU "the tile does not name the connected device"
qs_press "Connect to Headphones" bt-connect || fail G-QS-BT-MENU "could not press Headphones"
grep -q "^Connect /org/bluez/hci0/dev_AA_AA_AA_AA_AA_01" "$TUNA_STUB_BT_LOG" ||
    fail G-QS-BT-MENU "Headphones did not connect through BlueZ"
sleep 1
open_qs
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-bt-two.json" 20 ||
    fail G-QS-BT-MENU "accessibility dump failed"
showing "$ARTIFACTS/a11y-qs-bt-two.json" "2 Connected" ||
    fail G-QS-BT-MENU "the tile does not count two connected devices"
pass G-QS-BT-MENU "the Bluetooth menu lists paired devices as GNOME does and connects one"

# Printers (#362 P-ST-10): the menu lists one compact row per printer
# from the CUPS stub; a row opens GNOME Settings on Printers, which owns
# adding, removing and managing them. The stub's call log proves live
# discovery, and a stand-in gnome-control-center records its arguments.
cat >"$ARTIFACTS/bin/gnome-control-center" <<GCC
#!/bin/sh
echo "\$*" >>"$ARTIFACTS/gnome-control-center-calls"
GCC
chmod +x "$ARTIFACTS/bin/gnome-control-center"
# Line-count marker: the panel queries at construction and the tile ticks,
# so only queries AFTER the press prove the menu-open refresh (f118's
# presence assertions passed vacuously on startup evidence).
cups_mark=$(wc -l < "$TUNA_STUB_CUPS_LOG")
qs_press "Printers Menu" printers-menu || fail G-QS-PRINTERS "could not open the Printers menu"
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-printers-menu.json" 20 ||
    fail G-QS-PRINTERS "accessibility dump failed"
scrot "$ARTIFACTS/15d-printers-menu.png" >/dev/null
tail -n +"$((cups_mark + 1))" "$TUNA_STUB_CUPS_LOG" | grep -qE "^[0-9.]+ CUPS-Get-Printers$" ||
    fail G-QS-PRINTERS "opening the menu did not query CUPS for printers"
tail -n +"$((cups_mark + 1))" "$TUNA_STUB_CUPS_LOG" | grep -qE "^[0-9.]+ Get-Jobs " ||
    fail G-QS-PRINTERS "opening the menu did not query CUPS for jobs"
# Menu-lifetime split: if the menu did not stay open for the dump, say so
# instead of misattributing bare-desktop evidence to row population.
showing "$ARTIFACTS/a11y-qs-printers-menu.json" "Print Settings" ||
    fail G-QS-PRINTERS "the Printers menu did not stay open for the dump (menu lifetime, not rows)"
for name in "OfficeJet Pro (Default) — Ready — 1 Job" "LabelPrinter — Stopped" \
    "Print Settings" "1 Job"; do
    showing "$ARTIFACTS/a11y-qs-printers-menu.json" "$name" ||
        fail G-QS-PRINTERS "no '$name' in the Printers menu"
done
rm -f "$ARTIFACTS/gnome-control-center-calls"
qs_press "OfficeJet Pro (Default) — Ready — 1 Job" printers-settings ||
    fail G-QS-PRINTERS "could not press the printer row"
for _ in $(seq 1 20); do grep -qx printers "$ARTIFACTS/gnome-control-center-calls" 2>/dev/null && break; sleep 0.5; done
grep -qx printers "$ARTIFACTS/gnome-control-center-calls" ||
    fail G-QS-PRINTERS "the printer row did not open GNOME Settings on Printers"
rm -f "$ARTIFACTS/bin/gnome-control-center"
pass G-QS-PRINTERS "the Printers menu lists the print server's printers, and a row opens GNOME Settings on Printers"
sleep 1

# With the print server gone the menu says "No Print Service" (tile and
# menu agree) instead of hanging or showing stale printers.
kill "$CUPS_STUB_PID" 2>/dev/null || true
CUPS_STUB_PID=""
sleep 1
open_qs
qs_press "Printers Menu" printers-absent || fail G-QS-PRINTERS-ABSENT "could not open the Printers menu"
sleep 2
absent_ok=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-printers-absent.json" 20 ||
        fail G-QS-PRINTERS-ABSENT "accessibility dump failed (shell hung?)"
    # The menu placeholder and the tile subtitle both say it.
    if [ "$(jq '[.[] | select(.showing and .name == "No Print Service")] | length' \
        "$ARTIFACTS/a11y-qs-printers-absent.json")" -ge 2 ]; then
        absent_ok=1
        break
    fi
    sleep 1
done
scrot "$ARTIFACTS/15e-printers-absent.png" >/dev/null
[ -n "$absent_ok" ] || fail G-QS-PRINTERS-ABSENT "tile and menu do not both say No Print Service"
if showing "$ARTIFACTS/a11y-qs-printers-absent.json" "OfficeJet Pro (Default) — Ready — 1 Job"; then
    fail G-QS-PRINTERS-ABSENT "stale printers still listed with the server gone"
fi
pass G-QS-PRINTERS-ABSENT "without a print server the Printers tile and menu honestly say No Print Service"
sleep 1
xdotool key Escape
sleep 1
open_qs

# GNOME's sound output menu: both outputs, the default checked; picking
# one makes it the default.
qs_press "Open sound output menu" sound-menu || fail G-QS-SOUND-MENU "could not open the sound output menu"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-sound.json" 20 ||
    fail G-QS-SOUND-MENU "accessibility dump failed"
for name in "Speakers – Built-in Audio Analog Stereo" "Headphones – Built-in Audio Analog Stereo" "Tuna Desktop HDMI Output"; do
    showing "$ARTIFACTS/a11y-qs-sound.json" "$name" ||
        fail G-QS-SOUND-MENU "no '$name' output listed"
done
qs_press "Headphones – Built-in Audio Analog Stereo" sound-headphones || fail G-QS-SOUND-PORT "could not select the headphone port"
for _ in $(seq 1 10); do [ "$(cat "$ARTIFACTS/audio-route" 2>/dev/null || true)" = 2 ] && break; sleep 0.1; done
[ "$(cat "$ARTIFACTS/audio-route")" = 2 ] || fail G-QS-SOUND-PORT "the device route did not switch"
grep -q '^set-param 40 Route { index: 2, device: 0, save: true }$' "$ARTIFACTS/audio-route-calls" || fail G-QS-SOUND-PORT "wrong route or profile device"
pass G-QS-SOUND-PORT "Speakers and Headphones are separate routes on the same sink; selecting Headphones switches and saves device route 2"
sleep 1
open_qs
qs_press "Open sound output menu" sound-menu-again || fail G-QS-SOUND-MENU "could not reopen the menu"
qs_press "Tuna Desktop HDMI Output" sound-hdmi || fail G-QS-SOUND-MENU "could not press Tuna Desktop HDMI Output"
for _ in $(seq 1 10); do [ "$(cat "$SINK_FILE")" = 52 ] && break; sleep 0.3; done
[ "$(cat "$SINK_FILE")" = 52 ] || fail G-QS-SOUND-MENU "the default sink is $(cat "$SINK_FILE"), not 52"
pass G-QS-SOUND-MENU "the volume slider's menu lists the outputs and makes the picked one the default"

# The built-in Audio Devices Hider and Renamer (audio_devices.rs): the
# shell lists the original names, a hidden output leaves the menu, a
# renamed one shows its custom name, and the output in use stays even
# when hidden.
sleep 1
avail=""
for _ in $(seq 1 20); do
    avail="$(gsettings get org.tuna.shell.audio-devices available-output-names 2>/dev/null || true)"
    case "$avail" in *"Speakers – Built-in Audio Analog Stereo"*"Tuna Desktop HDMI Output"*|*"Tuna Desktop HDMI Output"*"Speakers – Built-in Audio Analog Stereo"*) break ;; esac
    sleep 0.2
done
case "$avail" in *"Speakers – Built-in Audio Analog Stereo"*) ;; *)
    fail G-QS-SOUND-HIDE-RENAME "available-output-names does not list the outputs: $avail" ;; esac
tuna_gsettings_set org.tuna.shell.audio-devices excluded-output-names \
    "['Speakers – Built-in Audio Analog Stereo', 'Tuna Desktop HDMI Output']"
tuna_gsettings_set org.tuna.shell.audio-devices output-names-map "{'Tuna Desktop HDMI Output': 'Living Room TV'}"
sleep 1
open_qs
qs_press "Open sound output menu" sound-menu-hidden || fail G-QS-SOUND-HIDE-RENAME "could not open the sound output menu"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-sound-hidden.json" 20 ||
    fail G-QS-SOUND-HIDE-RENAME "accessibility dump failed"
hidden "$ARTIFACTS/a11y-qs-sound-hidden.json" "Speakers – Built-in Audio Analog Stereo" ||
    fail G-QS-SOUND-HIDE-RENAME "the hidden Speakers output is still listed"
showing "$ARTIFACTS/a11y-qs-sound-hidden.json" "Headphones – Built-in Audio Analog Stereo" ||
    fail G-QS-SOUND-HIDE-RENAME "an output nobody hid is gone"
showing "$ARTIFACTS/a11y-qs-sound-hidden.json" "Living Room TV" ||
    fail G-QS-SOUND-HIDE-RENAME "the output in use is not listed under its custom name"
hidden "$ARTIFACTS/a11y-qs-sound-hidden.json" "Tuna Desktop HDMI Output" ||
    fail G-QS-SOUND-HIDE-RENAME "the renamed output still shows its original name"
scrot "$ARTIFACTS/15f-sound-hide-rename.png" >/dev/null 2>&1 || true
qs_press "Living Room TV" sound-renamed || fail G-QS-SOUND-HIDE-RENAME "could not press the renamed output"
tuna_gsettings_reset org.tuna.shell.audio-devices excluded-output-names
tuna_gsettings_reset org.tuna.shell.audio-devices output-names-map
pass G-QS-SOUND-HIDE-RENAME "hidden outputs leave the sound menu, renamed ones show their custom name, and the output in use stays"
sleep 1
open_qs

qs_press "Bluetooth" bt || fail G-QS-BLUETOOTH "could not press Bluetooth"
sysprop org.bluez /org/bluez/hci0 org.bluez.Adapter1 Powered | grep -q false ||
    fail G-QS-BLUETOOTH "the BlueZ adapter is still powered"
pass G-QS-BLUETOOTH "the Bluetooth tile powers the adapter off"

qs_press "Power Mode" power || fail G-QS-POWER "could not press Power Mode"
sysprop org.freedesktop.UPower.PowerProfiles /org/freedesktop/UPower/PowerProfiles \
    org.freedesktop.UPower.PowerProfiles ActiveProfile | grep -q power-saver ||
    fail G-QS-POWER "power-profiles-daemon did not switch to power-saver"
pass G-QS-POWER "the Power Mode tile switches to power saver"

# GNOME's Power Mode tile returns to the last non-balanced profile
# (powerProfiles.js LAST_PROFILE_KEY), not always to power saver.
power_active() {
    sysprop org.freedesktop.UPower.PowerProfiles /org/freedesktop/UPower/PowerProfiles \
        org.freedesktop.UPower.PowerProfiles ActiveProfile
}
power_wait() {
    for _ in $(seq 1 30); do power_active | grep -q "'$1'" && return 0; sleep 0.2; done
    return 1
}
power_wait power-saver || fail G-QS-POWER-LAST "the daemon is not on power-saver"
[ "$(gsettings get org.gnome.shell last-selected-power-profile)" = "'power-saver'" ] ||
    fail G-QS-POWER-LAST "an active non-balanced profile was not remembered"
# A profile picked elsewhere (powerprofilesctl, the Settings app) is
# remembered once the shell sees it.
gdbus call --system --dest org.freedesktop.UPower.PowerProfiles \
    --object-path /org/freedesktop/UPower/PowerProfiles \
    --method org.freedesktop.DBus.Properties.Set org.freedesktop.UPower.PowerProfiles \
    ActiveProfile "<'performance'>" >/dev/null 2>>"$ARTIFACTS/stubs.log" ||
    fail G-QS-POWER-LAST "could not select performance"
for _ in $(seq 1 30); do
    [ "$(gsettings get org.gnome.shell last-selected-power-profile)" = "'performance'" ] && break
    sleep 0.2
done
[ "$(gsettings get org.gnome.shell last-selected-power-profile)" = "'performance'" ] ||
    fail G-QS-POWER-LAST "performance was not remembered"
qs_press "Power Mode" power-last-off || fail G-QS-POWER-LAST "could not press Power Mode"
power_wait balanced || fail G-QS-POWER-LAST "the tile did not return to balanced"
[ "$(gsettings get org.gnome.shell last-selected-power-profile)" = "'performance'" ] ||
    fail G-QS-POWER-LAST "balanced overwrote the remembered profile"
qs_press "Power Mode" power-last-on || fail G-QS-POWER-LAST "could not press Power Mode again"
power_wait performance || fail G-QS-POWER-LAST "the tile did not go back to performance, the last selected profile"
# Leave the daemon on power saver, as G-QS-POWER did, for later gates.
gdbus call --system --dest org.freedesktop.UPower.PowerProfiles \
    --object-path /org/freedesktop/UPower/PowerProfiles \
    --method org.freedesktop.DBus.Properties.Set org.freedesktop.UPower.PowerProfiles \
    ActiveProfile "<'power-saver'>" >/dev/null 2>>"$ARTIFACTS/stubs.log" ||
    fail G-QS-POWER-LAST "could not restore power-saver"
power_wait power-saver || fail G-QS-POWER-LAST "the daemon did not return to power-saver"
pass G-QS-POWER-LAST "the Power Mode tile toggles between balanced and org.gnome.shell last-selected-power-profile, which follows the active non-balanced profile"

qs_press "Dark Style" dark || fail G-QS-DARK "could not press Dark Style"
scheme="$(gsettings get org.gnome.desktop.interface color-scheme 2>/dev/null)"
[ "$scheme" = "'prefer-dark'" ] ||
    fail G-QS-DARK "color-scheme is $scheme, not 'prefer-dark'"
pass G-QS-DARK "the Dark Style tile writes GNOME's color-scheme key"

qs_press "Night Light" night-on || fail G-QS-NIGHT "could not enable Night Light"
[ "$(gsettings get org.gnome.settings-daemon.plugins.color night-light-enabled)" = true ] ||
    fail G-QS-NIGHT "Night Light did not enable its GNOME color key"
qs_press "Night Light" night-off || fail G-QS-NIGHT "could not disable Night Light"
[ "$(gsettings get org.gnome.settings-daemon.plugins.color night-light-enabled)" = false ] ||
    fail G-QS-NIGHT "Night Light did not disable its GNOME color key"
# Caffeine, built in for Dakota's default extension (caffeine.rs): on
# holds an org.gnome.SessionManager suspend+idle inhibitor from the shell
# (the compositor's manager), off releases it.
caffeine_inhibitors() {
    "$PY" - <<'PY'
from gi.repository import Gio
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
def call(path, iface, method, sig):
    return bus.call_sync("org.gnome.SessionManager", path, iface, method,
                         None, None, 0, 3000, None).unpack()
held = 0
for path in call("/org/gnome/SessionManager", "org.gnome.SessionManager", "GetInhibitors", None)[0]:
    iface = "org.gnome.SessionManager.Inhibitor"
    if call(path, iface, "GetAppId", None)[0] == "org.tuna.Shell":
        held |= call(path, iface, "GetFlags", None)[0]
print(held)
PY
}
tuna_gsettings_set org.tuna.shell.caffeine show-toggle true
sleep 1
qs_press "Caffeine" caffeine-on || fail G-QS-CAFFEINE "could not turn Caffeine on"
sleep 1
[ "$(caffeine_inhibitors)" = 12 ] ||
    fail G-QS-CAFFEINE "Caffeine on holds flags '$(caffeine_inhibitors)', not suspend+idle (12)"
[ "$(gsettings get org.tuna.shell.caffeine user-enabled)" = true ] ||
    fail G-QS-CAFFEINE "Caffeine on did not write user-enabled"
qs_press "Caffeine" caffeine-off || fail G-QS-CAFFEINE "could not turn Caffeine off"
sleep 1
[ "$(caffeine_inhibitors)" = 0 ] ||
    fail G-QS-CAFFEINE "Caffeine off still holds an inhibitor"
pass G-QS-CAFFEINE "the Caffeine tile holds and releases a suspend+idle SessionManager inhibitor"
# GNOME 51 darkMode.js / nightLight.js: the tiles follow their keys when
# something else (Settings, gsettings) writes them (#844).
qs_tile_checked() {
    jq -e --arg n "$2" --arg want "$3" 'any(.[]; .name == $n and .role == "toggle button"
        and .showing and (.checked | tostring) == $want)' "$1" >/dev/null
}
tuna_gsettings_set org.gnome.desktop.interface color-scheme default
tuna_gsettings_set org.gnome.settings-daemon.plugins.color night-light-enabled true
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-external-a.json" 20 ||
    fail G-QS-EXTERNAL-SYNC "accessibility dump failed"
qs_tile_checked "$ARTIFACTS/a11y-qs-external-a.json" "Dark Style" false ||
    fail G-QS-EXTERNAL-SYNC "Dark Style stayed on after color-scheme became default"
qs_tile_checked "$ARTIFACTS/a11y-qs-external-a.json" "Night Light" true ||
    fail G-QS-EXTERNAL-SYNC "Night Light stayed off after night-light-enabled became true"
tuna_gsettings_set org.gnome.desktop.interface color-scheme prefer-dark
tuna_gsettings_set org.gnome.settings-daemon.plugins.color night-light-enabled false
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-external-b.json" 20 ||
    fail G-QS-EXTERNAL-SYNC "accessibility dump failed"
qs_tile_checked "$ARTIFACTS/a11y-qs-external-b.json" "Dark Style" true ||
    fail G-QS-EXTERNAL-SYNC "Dark Style stayed off after color-scheme became prefer-dark"
qs_tile_checked "$ARTIFACTS/a11y-qs-external-b.json" "Night Light" false ||
    fail G-QS-EXTERNAL-SYNC "Night Light stayed on after night-light-enabled became false"
[ "$(gsettings get org.gnome.desktop.interface color-scheme)" = "'prefer-dark'" ] ||
    fail G-QS-EXTERNAL-SYNC "following the key wrote it back"
pass G-QS-EXTERNAL-SYNC "Dark Style and Night Light follow color-scheme and night-light-enabled written outside the tile"
# GNOME 51 autoRotate.js: Auto Rotate shows only while DisplayConfig's
# PanelOrientationManaged is true (built-in panel + accelerometer + touch
# mode). The nested output is no built-in panel, so even with the
# touchscreen schema installed the toggle must not show.
gsettings list-keys org.gnome.settings-daemon.peripherals.touchscreen 2>/dev/null |
    grep -qx orientation-lock ||
    echo "G-QS-AUTOROTATE-HIDDEN: touchscreen schema not installed; checking hidden anyway" >&2
if jq -e 'any(.[]; .name == "Auto Rotate" and .role == "toggle button" and .showing)' \
    "$ARTIFACTS/a11y-qs-external-b.json" >/dev/null; then
    fail G-QS-AUTOROTATE-HIDDEN "Auto Rotate shows without a managed built-in panel"
fi
pass G-QS-AUTOROTATE-HIDDEN "without a built-in panel the Auto Rotate toggle stays hidden, as GNOME's does"
# GNOME Settings' slider path: write the key, then NightLightPreview
# forces it even though Night Light is off. The compositor's own
# org.gnome.SettingsDaemon.Color must ease the applied Temperature
# there over gsd's 5 s smoothing, then back to 6500 K after expiry.
color_call() {
    gdbus call --session --dest org.gnome.SettingsDaemon.Color \
        --object-path /org/gnome/SettingsDaemon/Color "$@" 2>/dev/null
}
color_prop() {
    color_call --method org.freedesktop.DBus.Properties.Get org.gnome.SettingsDaemon.Color "$1"
}
color_temp() {
    color_prop Temperature | sed -n 's/^(<uint32 \([0-9]*\)>,)$/\1/p'
}
tuna_gsettings_set org.gnome.settings-daemon.plugins.color night-light-temperature 3000
# The tile just switched Night Light off: let any ease back finish.
for _ in $(seq 1 70); do
    [ "$(color_temp)" = 6500 ] && break
    sleep 0.1
done
[ "$(color_temp)" = 6500 ] || fail G-QS-NIGHT "Temperature is $(color_temp), not 6500 K, with Night Light off"
if color_call --method org.gnome.SettingsDaemon.Color.NightLightPreview 0 >/dev/null; then
    fail G-QS-NIGHT "NightLightPreview accepted a zero duration"
fi
# Watch the signals GNOME Settings' proxy reacts to, not only polling.
NIGHT_SIGNALS="$ARTIFACTS/night-light-signals.txt"
gdbus monitor --session --dest org.gnome.SettingsDaemon.Color \
    --object-path /org/gnome/SettingsDaemon/Color >"$NIGHT_SIGNALS" 2>&1 &
night_monitor=$!
sleep 0.5
color_call --method org.gnome.SettingsDaemon.Color.NightLightPreview 10 >/dev/null ||
    fail G-QS-NIGHT "NightLightPreview(10) failed"
night_eased="" night_reached=""
for _ in $(seq 1 100); do
    night_temp="$(color_temp)"
    if [ "$night_temp" = 3000 ]; then
        night_reached=1
        break
    fi
    if [ -n "$night_temp" ] && [ "$night_temp" -gt 3000 ] && [ "$night_temp" -lt 6500 ]; then
        night_eased=1
    fi
    sleep 0.1
done
[ -n "$night_reached" ] || fail G-QS-NIGHT "the preview never applied 3000 K (Temperature $(color_temp))"
[ -n "$night_eased" ] || fail G-QS-NIGHT "the preview jumped to 3000 K without gsd's smoothing"
color_prop NightLightActive | grep -q true ||
    fail G-QS-NIGHT "NightLightActive is not true during the preview"
night_restored=""
for _ in $(seq 1 200); do
    if [ "$(color_temp)" = 6500 ]; then
        night_restored=1
        break
    fi
    sleep 0.1
done
[ -n "$night_restored" ] || fail G-QS-NIGHT "the preview never expired back to 6500 K (Temperature $(color_temp))"
color_prop NightLightActive | grep -q false ||
    fail G-QS-NIGHT "NightLightActive stayed true after the preview expired"
kill "$night_monitor" 2>/dev/null || true
wait "$night_monitor" 2>/dev/null || true
night_signal() {
    grep -F "org.freedesktop.DBus.Properties.PropertiesChanged ('org.gnome.SettingsDaemon.Color', {'$1': $2" \
        "$NIGHT_SIGNALS" >/dev/null
}
night_signal NightLightActive '<true>' ||
    fail G-QS-NIGHT "no PropertiesChanged NightLightActive=true during the preview ($(wc -l <"$NIGHT_SIGNALS") lines)"
night_signal NightLightActive '<false>' ||
    fail G-QS-NIGHT "no PropertiesChanged NightLightActive=false after the preview"
night_signal Temperature '<uint32 3000>' ||
    fail G-QS-NIGHT "no PropertiesChanged Temperature=3000 during the preview"
night_signal Temperature '<uint32 6500>' ||
    fail G-QS-NIGHT "no PropertiesChanged Temperature=6500 after the preview"
tuna_gsettings_reset org.gnome.settings-daemon.plugins.color night-light-temperature
pass G-QS-NIGHT "the real tile toggles night-light-enabled; NightLightPreview eases Temperature to the key and back, announced by PropertiesChanged"

"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-brightness.json" 20 \
    --set Brightness 30 || fail G-QS-BRIGHTNESS "could not set Brightness"
[ "$(cat "$BACKLIGHT/brightness")" = 300 ] ||
    fail G-QS-BRIGHTNESS "backlight is $(cat "$BACKLIGHT/brightness"), not 300"
pass G-QS-BRIGHTNESS "the brightness slider sets the backlight through logind"

"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-volume.json" 20 \
    --set Volume 40 || fail G-QS-VOLUME "could not set Volume"
[ "$(cat "$VOLUME_FILE")" = 0.40 ] ||
    fail G-QS-VOLUME "sink volume is $(cat "$VOLUME_FILE"), not 0.40"
pass G-QS-VOLUME "the volume slider sets the PipeWire sink volume"

# GNOME's microphone: while an app records, an orange indicator leads
# the panel and a Microphone slider sets the default source; both go
# when the recording stops.
mic_shown() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-mic-$1.json" 20 &&
        showing "$ARTIFACTS/a11y-mic-$1.json" "$2"
}
mic_shown idle Microphone && fail G-QS-MIC "the Microphone slider shows with nothing recording"
# Start with one input only (the fixture's second microphone removed), so
# G-QS-INPUT-MENU can show the arrow absent first.
touch "$ARTIFACTS/no-usb-mic"
touch "$RECORDING_FILE"
"$PY" "$ROOT/scripts/lib/tuna-audio-fixture.py" "$ARTIFACTS" --event
for _ in $(seq 1 20); do grep -q "audio recording frame true" "$LOG" && break; sleep 0.05; done
grep -q "audio recording frame true" "$LOG" || fail G-QS-MIC-EVENT "recording event was not reflected by the next frame"
mic_shown recording Microphone || fail G-QS-MIC "no Microphone slider while an app records"
showing "$ARTIFACTS/a11y-mic-recording.json" "Microphone in use" ||
    fail G-QS-MIC "no microphone indicator in the panel while an app records"
scrot "$ARTIFACTS/16b-microphone.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-mic.json" 20 \
    --set Microphone 30 || fail G-QS-MIC "could not set Microphone"
[ "$(cat "$MIC_FILE")" = 0.30 ] ||
    fail G-QS-MIC "source volume is $(cat "$MIC_FILE"), not 0.30"

# GNOME's microphone slider has a device menu like the output slider's
# (volume.js): offered with more than one input, and picking an input makes
# it the default source. Negative controls: with one input there is no
# arrow; a microphone unplugged with the menu open leaves its row and is
# never written as the default.
showing "$ARTIFACTS/a11y-mic-recording.json" "Open sound input menu" &&
    fail G-QS-INPUT-MENU "the input menu is offered with a single input"
[ ! -s "$SOURCE_CALLS" ] || fail G-QS-INPUT-MENU "a source default was set before any pick"
rm -f "$ARTIFACTS/no-usb-mic"
"$PY" "$ROOT/scripts/lib/tuna-audio-fixture.py" "$ARTIFACTS" --event
input_arrow=""
for _ in $(seq 1 20); do
    mic_shown two-inputs "Open sound input menu" && input_arrow=1 && break
    sleep 0.25
done
[ -n "$input_arrow" ] || fail G-QS-INPUT-MENU "no input menu arrow with two microphones"
qs_press "Open sound input menu" input-menu || fail G-QS-INPUT-MENU "could not open the sound input menu"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-input.json" 20 ||
    fail G-QS-INPUT-MENU "accessibility dump failed"
showing "$ARTIFACTS/a11y-qs-input.json" "USB Microphone" || fail G-QS-INPUT-MENU "no 'USB Microphone' input listed"
touch "$ARTIFACTS/no-usb-mic"
"$PY" "$ROOT/scripts/lib/tuna-audio-fixture.py" "$ARTIFACTS" --event
gone=""
for _ in $(seq 1 20); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-input-gone.json" 20 &&
        ! showing "$ARTIFACTS/a11y-qs-input-gone.json" "USB Microphone" && gone=1 && break
    sleep 0.25
done
[ -n "$gone" ] || fail G-QS-INPUT-MENU "the unplugged microphone is still listed"
qs_press "USB Microphone" input-gone-pick && fail G-QS-INPUT-MENU "an unplugged microphone could be picked"
[ ! -s "$SOURCE_CALLS" ] || fail G-QS-INPUT-MENU "a pick of the unplugged microphone was written"
rm -f "$ARTIFACTS/no-usb-mic"
"$PY" "$ROOT/scripts/lib/tuna-audio-fixture.py" "$ARTIFACTS" --event
back=""
for _ in $(seq 1 20); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-input-back.json" 20 &&
        showing "$ARTIFACTS/a11y-qs-input-back.json" "USB Microphone" && back=1 && break
    sleep 0.25
done
[ -n "$back" ] || fail G-QS-INPUT-MENU "the replugged microphone is not listed"
qs_press "USB Microphone" input-pick || fail G-QS-INPUT-MENU "could not pick the USB Microphone"
for _ in $(seq 1 10); do [ "$(cat "$SOURCE_FILE")" = 53 ] && break; sleep 0.3; done
[ "$(cat "$SOURCE_FILE")" = 53 ] || fail G-QS-INPUT-MENU "the default source is $(cat "$SOURCE_FILE"), not 53"
[ "$(cat "$SOURCE_CALLS")" = "set-default 53" ] ||
    fail G-QS-INPUT-MENU "wpctl calls were '$(tr '\n' ';' <"$SOURCE_CALLS")', not one set-default 53"
[ "$(cat "$SINK_FILE")" != 53 ] || fail G-QS-INPUT-MENU "the pick changed the default sink"
pass G-QS-INPUT-MENU "the microphone slider's menu appears with two inputs, hides with one, ignores an unplugged microphone, and makes the picked one the default source"
echo 49 >"$SOURCE_FILE"
open_qs

rm -f "$RECORDING_FILE"
"$PY" "$ROOT/scripts/lib/tuna-audio-fixture.py" "$ARTIFACTS" --event
for _ in $(seq 1 20); do grep -q "audio recording frame false" "$LOG" && break; sleep 0.05; done
grep -q "audio recording frame false" "$LOG" || fail G-QS-MIC-EVENT "recording removal was not reflected by the next frame"
pass G-QS-MIC-EVENT "PipeWire node creation/removal updates recording widgets in the event callback before the next frame, without polling"
mic_shown stopped "Microphone in use" &&
    fail G-QS-MIC "the microphone indicator stayed after the recording stopped"
pass G-QS-MIC "an app recording shows the microphone indicator and slider; the slider sets the source"
scrot "$ARTIFACTS/16-quick-settings-toggled.png" >/dev/null
xdotool key Escape
sleep 1

# WWAN (#362): the modem lists with its live ModemManager enrichment
# (operator, connected state) and its connection's APN; the tile flips
# NetworkManager's master WwanEnabled switch.
wwan_checked() {
    jq -e --arg want "$2" 'any(.[]; .name == "Mobile Network" and .role == "toggle button"
        and (.checked | tostring) == $want)' "$1" >/dev/null
}
open_qs
wl_mark=$(wc -l < "$TUNA_STUB_WWANLOC_LOG")
qs_press "Mobile Network Menu" wwan-menu || fail G-QS-WWAN "could not open the Mobile Network menu"
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wwan-menu.json" 20 ||
    fail G-QS-WWAN "accessibility dump failed"
scrot "$ARTIFACTS/16c-wwan-menu.png" >/dev/null
tail -n +"$((wl_mark + 1))" "$TUNA_STUB_WWANLOC_LOG" | grep -qE "^[0-9.]+ Modem3gpp.Get OperatorName$" ||
    fail G-QS-WWAN "opening the menu did not re-read the 3GPP operator"
# Invented shapes stay rejected: no OperatorName on base Modem, no
# Modem path on NM Device.Modem (the shell reads Udi + Modem3gpp).
if tail -n +"$((wl_mark + 1))" "$TUNA_STUB_WWANLOC_LOG" | grep -qE "^[0-9.]+ Modem.Get OperatorName$"; then
    fail G-QS-WWAN "shell read OperatorName from base Modem instead of Modem3gpp"
fi
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager/Devices/4 \
    --method org.freedesktop.DBus.Properties.Get org.freedesktop.NetworkManager.Device.Modem Modem \
    >/dev/null 2>&1 && fail G-QS-WWAN "stub answers invented Device.Modem.Modem"
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.ModemManager1 \
    --object-path /org/freedesktop/ModemManager1/Modem/0 \
    --method org.freedesktop.DBus.Properties.Get org.freedesktop.ModemManager1.Modem OperatorName \
    >/dev/null 2>&1 && fail G-QS-WWAN "stub answers invented Modem.OperatorName"
# Real linkage reads back: Udi names the modem, 3GPP names the operator.
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager/Devices/4 \
    --method org.freedesktop.DBus.Properties.Get org.freedesktop.NetworkManager.Device Udi \
    2>/dev/null | grep -q "ModemManager1/Modem/0" ||
    fail G-QS-WWAN "Device.Udi does not name the ModemManager modem"
# Menu-lifetime split: if the menu did not stay open for the dump, say so
# instead of misattributing bare-desktop evidence to row population.
showing "$ARTIFACTS/a11y-qs-wwan-menu.json" "Mobile Network Settings" ||
    fail G-QS-WWAN "the Mobile Network menu did not stay open for the dump (menu lifetime, not rows)"
jq -e 'any(.[]; .showing and (.name | contains("ExampleTel")))' \
    "$ARTIFACTS/a11y-qs-wwan-menu.json" >/dev/null ||
    fail G-QS-WWAN "no ExampleTel operator in the Mobile Network menu"
jq -e 'any(.[]; .showing and (.name | contains("APN internet.example")))' \
    "$ARTIFACTS/a11y-qs-wwan-menu.json" >/dev/null ||
    fail G-QS-WWAN "no APN internet.example in the Mobile Network menu"
wwan_checked "$ARTIFACTS/a11y-qs-wwan-menu.json" true ||
    fail G-QS-WWAN "the Mobile Network tile is not checked with WwanEnabled on"
# The tile flips the master switch; the stub's timestamped log and a
# read-back prove the write reached NetworkManager.
nm_mark=$(wc -l < "$TUNA_STUB_NM_LOG")
qs_press "Mobile Network" wwan-off || fail G-QS-WWAN "could not press the Mobile Network tile"
for _ in $(seq 1 20); do
    tail -n +"$((nm_mark + 1))" "$TUNA_STUB_NM_LOG" 2>/dev/null | grep -qE "^[0-9.]+ WwanEnabled false$" && break
    sleep 0.5
done
tail -n +"$((nm_mark + 1))" "$TUNA_STUB_NM_LOG" | grep -qE "^[0-9.]+ WwanEnabled false$" ||
    fail G-QS-WWAN "the tile did not switch WwanEnabled off"
sysprop org.freedesktop.NetworkManager /org/freedesktop/NetworkManager \
    org.freedesktop.NetworkManager WwanEnabled | grep -q false ||
    fail G-QS-WWAN "NetworkManager's WwanEnabled is still true"
wwan_off_ok=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wwan-off.json" 20 ||
        fail G-QS-WWAN "accessibility dump failed"
    if wwan_checked "$ARTIFACTS/a11y-qs-wwan-off.json" false; then wwan_off_ok=1; break; fi
    sleep 1
done
[ -n "$wwan_off_ok" ] || fail G-QS-WWAN "the Mobile Network tile stayed checked with WwanEnabled off"
qs_press "Mobile Network" wwan-on || fail G-QS-WWAN "could not press the Mobile Network tile back on"
for _ in $(seq 1 20); do
    tail -n +"$((nm_mark + 1))" "$TUNA_STUB_NM_LOG" 2>/dev/null | grep -qE "^[0-9.]+ WwanEnabled true$" && break
    sleep 0.5
done
sysprop org.freedesktop.NetworkManager /org/freedesktop/NetworkManager \
    org.freedesktop.NetworkManager WwanEnabled | grep -q true ||
    fail G-QS-WWAN "NetworkManager's WwanEnabled did not come back on"
pass G-QS-WWAN "the Mobile Network menu lists the modem with live operator and APN, and the tile flips WwanEnabled"
sleep 1
xdotool key Escape
sleep 1

# Without modems the tile hides (no stale rows); without ModemManager
# the rows honestly show the interface with no signal or operator.
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager --method org.tuna.Proof.Network.WwanPresent false >/dev/null ||
    fail G-QS-WWAN-ABSENT "could not remove the stub modem"
open_qs
wwan_gone=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wwan-gone.json" 20 ||
        fail G-QS-WWAN-ABSENT "accessibility dump failed (shell hung?)"
    if ! showing "$ARTIFACTS/a11y-qs-wwan-gone.json" "Mobile Network"; then wwan_gone=1; break; fi
    sleep 1
done
scrot "$ARTIFACTS/16d-wwan-absent.png" >/dev/null
[ -n "$wwan_gone" ] || fail G-QS-WWAN-ABSENT "the Mobile Network tile stayed with no modems"
if showing "$ARTIFACTS/a11y-qs-wwan-gone.json" "ExampleTel"; then
    fail G-QS-WWAN-ABSENT "stale operator still listed with no modems"
fi
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager --method org.tuna.Proof.Network.WwanPresent true >/dev/null ||
    fail G-QS-WWAN-ABSENT "could not restore the stub modem"
wwan_back=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wwan-back.json" 20 ||
        fail G-QS-WWAN-ABSENT "accessibility dump failed (shell hung?)"
    if showing "$ARTIFACTS/a11y-qs-wwan-back.json" "Mobile Network"; then wwan_back=1; break; fi
    sleep 1
done
[ -n "$wwan_back" ] || fail G-QS-WWAN-ABSENT "the Mobile Network tile did not come back with its modem"
# ModemManager gone: the interface row stays, honestly blank.
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.tuna.Proof.WwanLocation \
    --object-path /org/tuna/Proof/WwanLocation --method org.tuna.Proof.WwanLocation.ModemManagerPresent false >/dev/null ||
    fail G-QS-WWAN-ABSENT "could not release the stub ModemManager name"
qs_press "Mobile Network Menu" wwan-mm-gone || fail G-QS-WWAN-ABSENT "could not open the Mobile Network menu"
mm_blank=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-wwan-mm-gone.json" 20 ||
        fail G-QS-WWAN-ABSENT "accessibility dump failed (shell hung?)"
    if jq -e 'any(.[]; .showing and (.name | contains("wwan0")))' \
        "$ARTIFACTS/a11y-qs-wwan-mm-gone.json" >/dev/null &&
        ! jq -e 'any(.[]; .showing and (.name | contains("ExampleTel")))' \
        "$ARTIFACTS/a11y-qs-wwan-mm-gone.json" >/dev/null; then mm_blank=1; break; fi
    sleep 1
done
[ -n "$mm_blank" ] || fail G-QS-WWAN-ABSENT "the modem row still names its operator with ModemManager gone"
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.tuna.Proof.WwanLocation \
    --object-path /org/tuna/Proof/WwanLocation --method org.tuna.Proof.WwanLocation.ModemManagerPresent true >/dev/null ||
    fail G-QS-WWAN-ABSENT "could not restore the stub ModemManager name"
pass G-QS-WWAN-ABSENT "without modems the tile hides, and without ModemManager the row shows no signal or operator"
sleep 1
xdotool key Escape
sleep 1

# Location (#362): the shell's agent registers with GeoClue, InUse
# lights the panel, and AuthorizeApp answers from the permission store
# under the Settings-owned master switch and ceiling (GNOME keeps the
# switch in Settings, so the proof writes it like Settings does, as
# the DND gate writes show-banners).
tuna_gsettings_set org.gnome.system.location enabled true ||
    fail G-QS-LOCATION "could not switch location on"
tuna_gsettings_set org.gnome.system.location max-accuracy-level 'exact' ||
    fail G-QS-LOCATION "could not set the accuracy ceiling"
# Re-appearing GeoClue gets a fresh registration: only post-mark
# AddAgent lines prove the agent registers live.
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.tuna.Proof.WwanLocation \
    --object-path /org/tuna/Proof/WwanLocation --method org.tuna.Proof.WwanLocation.GeoCluePresent false >/dev/null ||
    fail G-QS-LOCATION "could not release the stub GeoClue name"
sleep 1
geo_mark=$(wc -l < "$TUNA_STUB_WWANLOC_LOG")
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.tuna.Proof.WwanLocation \
    --object-path /org/tuna/Proof/WwanLocation --method org.tuna.Proof.WwanLocation.GeoCluePresent true >/dev/null ||
    fail G-QS-LOCATION "could not restore the stub GeoClue name"
for _ in $(seq 1 20); do
    tail -n +"$((geo_mark + 1))" "$TUNA_STUB_WWANLOC_LOG" 2>/dev/null | grep -qE "^[0-9.]+ AddAgent tuna-shell from " && break
    sleep 0.5
done
tail -n +"$((geo_mark + 1))" "$TUNA_STUB_WWANLOC_LOG" | grep -qE "^[0-9.]+ AddAgent tuna-shell from " ||
    fail G-QS-LOCATION "the shell did not register its GeoClue agent on appearance"
shell_bus=$(tail -n +"$((geo_mark + 1))" "$TUNA_STUB_WWANLOC_LOG" | grep -oE "AddAgent tuna-shell from [^ ]+" | tail -1 | awk '{print $4}')
[ -n "$shell_bus" ] || fail G-QS-LOCATION "no agent bus name in the GeoClue log"
# dconf delivers the write to the shell asynchronously: wait until the
# agent's own MaxAccuracyLevel reports the new ceiling before asking it
# to authorize, so the answer reflects the setting rather than the race.
agent_ceiling() {
    ceiling_got=""
    for _ in $(seq 1 20); do
        ceiling_got=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
            --object-path /org/freedesktop/GeoClue2/Agent \
            --method org.freedesktop.DBus.Properties.Get org.freedesktop.GeoClue2.Agent MaxAccuracyLevel 2>&1)
        echo "$ceiling_got" | grep -qE "^\(<(uint32 )?$1>,\)$" && return 0
        sleep 0.25
    done
    echo "$ceiling_got"
    return 1
}
ceiling=$(agent_ceiling 8) ||
    fail G-QS-LOCATION "the agent never reported the exact ceiling: $ceiling"
# InUse lights the panel indicator; clearing it darkens it again.
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.GeoClue2 \
    --object-path /org/freedesktop/GeoClue2/Manager --method org.freedesktop.DBus.Properties.Set \
    org.freedesktop.GeoClue2.Manager InUse "<true>" >/dev/null ||
    fail G-QS-LOCATION "could not set GeoClue InUse"
in_use=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-location-inuse.json" 20 ||
        fail G-QS-LOCATION "accessibility dump failed"
    if showing "$ARTIFACTS/a11y-qs-location-inuse.json" "Location in use"; then in_use=1; break; fi
    sleep 1
done
[ -n "$in_use" ] || fail G-QS-LOCATION "no Location in use indicator while GeoClue is in use"
scrot "$ARTIFACTS/16e-location.png" >/dev/null
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.GeoClue2 \
    --object-path /org/freedesktop/GeoClue2/Manager --method org.freedesktop.DBus.Properties.Set \
    org.freedesktop.GeoClue2.Manager InUse "<false>" >/dev/null ||
    fail G-QS-LOCATION "could not clear GeoClue InUse"
in_use_dark=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-location-idle.json" 20 ||
        fail G-QS-LOCATION "accessibility dump failed"
    if ! showing "$ARTIFACTS/a11y-qs-location-idle.json" "Location in use"; then in_use_dark=1; break; fi
    sleep 1
done
[ -n "$in_use_dark" ] || fail G-QS-LOCATION "the Location indicator stayed after GeoClue went idle"
# Authorization end to end: a stored EXACT grant for an installed app
# authorizes at the request; the ceiling clamps it; first-use known
# apps prompt (deny/allow flows through); unknown apps are denied.
# Proof apps live in $XDG_DATA_HOME (the shell's user data dir), like
# every other tuna-probe desktop file above.
printf '[Desktop Entry]\nName=Proof Location App\nType=Application\nExec=/bin/true\n' \
    >"$XDG_DATA_HOME/applications/proof-location-app.desktop"
printf '[Desktop Entry]\nName=Proof Location Stranger\nType=Application\nExec=/bin/true\n' \
    >"$XDG_DATA_HOME/applications/proof-location-stranger.desktop"
printf '[Desktop Entry]\nName=Proof Location Newcomer\nType=Application\nExec=/bin/true\n' \
    >"$XDG_DATA_HOME/applications/proof-location-newcomer.desktop"
gdbus call --session --dest org.freedesktop.impl.portal.PermissionStore \
    --object-path /org/freedesktop/impl/portal/PermissionStore \
    --method org.freedesktop.impl.portal.PermissionStore.SetPermission \
    location true location proof-location-app '["EXACT", "1700000000"]' >/dev/null ||
    fail G-QS-LOCATION "could not seed the location permission store"
auth=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp proof-location-app 8 2>&1) ||
    fail G-QS-LOCATION "AuthorizeApp call failed: $auth"
echo "$auth" | grep -qE "\(true, (uint32 )?8\)" ||
    fail G-QS-LOCATION "stored EXACT grant answered $auth, not (true, 8)"
tuna_gsettings_set org.gnome.system.location max-accuracy-level 'city' ||
    fail G-QS-LOCATION "could not lower the accuracy ceiling"
ceiling=$(agent_ceiling 4) ||
    fail G-QS-LOCATION "the agent never reported the city ceiling: $ceiling"
auth=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp proof-location-app 8 2>&1) ||
    fail G-QS-LOCATION "AuthorizeApp call failed: $auth"
echo "$auth" | grep -qE "\(true, (uint32 )?4\)" ||
    fail G-QS-LOCATION "city ceiling answered $auth, not (true, 4)"
tuna_gsettings_set org.gnome.system.location max-accuracy-level 'exact' ||
    fail G-QS-LOCATION "could not restore the accuracy ceiling"
ceiling=$(agent_ceiling 8) ||
    fail G-QS-LOCATION "the agent never reported the exact ceiling: $ceiling"
# First use prompts: the stranger's request surfaces the consent
# dialog; denying answers denied and saves the denial.
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp proof-location-stranger 8 \
    --timeout 30 >"$ARTIFACTS/location-stranger-auth.txt" 2>&1 &
stranger_pid=$!
prompt_shown=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-location-prompt.json" 20 ||
        fail G-QS-LOCATION "accessibility dump failed"
    if jq -e 'any(.[]; .showing and (.name | contains("to access your location?")))' \
        "$ARTIFACTS/a11y-location-prompt.json" >/dev/null; then prompt_shown=1; break; fi
    sleep 1
done
[ -n "$prompt_shown" ] || { kill "$stranger_pid" 2>/dev/null; fail G-QS-LOCATION "first-use request did not surface a consent prompt"; }
scrot "$ARTIFACTS/16g-location-prompt.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-location-deny.json" 20 \
    --press "Deny" >/dev/null ||
    { kill "$stranger_pid" 2>/dev/null; fail G-QS-LOCATION "could not press Deny on the consent prompt"; }
wait "$stranger_pid"
auth=$(cat "$ARTIFACTS/location-stranger-auth.txt")
echo "$auth" | grep -qE "\(false, (uint32 )?0\)" ||
    fail G-QS-LOCATION "denied first-use answered $auth, not (false, 0)"
# Allowing a different newcomer grants at the request (and saves it:
# asking again answers from the store without a prompt).
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp proof-location-newcomer 8 \
    --timeout 30 >"$ARTIFACTS/location-newcomer-auth.txt" 2>&1 &
newcomer_pid=$!
prompt_shown=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-location-prompt-allow.json" 20 ||
        fail G-QS-LOCATION "accessibility dump failed"
    if jq -e 'any(.[]; .showing and (.name | contains("to access your location?")))' \
        "$ARTIFACTS/a11y-location-prompt-allow.json" >/dev/null; then prompt_shown=1; break; fi
    sleep 1
done
[ -n "$prompt_shown" ] || { kill "$newcomer_pid" 2>/dev/null; fail G-QS-LOCATION "newcomer request did not surface a consent prompt"; }
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-location-allow.json" 20 \
    --press "Allow" >/dev/null ||
    { kill "$newcomer_pid" 2>/dev/null; fail G-QS-LOCATION "could not press Allow on the consent prompt"; }
wait "$newcomer_pid"
auth=$(cat "$ARTIFACTS/location-newcomer-auth.txt")
echo "$auth" | grep -qE "\(true, (uint32 )?8\)" ||
    fail G-QS-LOCATION "allowed first-use answered $auth, not (true, 8)"
auth=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp proof-location-newcomer 8 2>&1) ||
    fail G-QS-LOCATION "AuthorizeApp call failed: $auth"
echo "$auth" | grep -qE "\(true, (uint32 )?8\)" ||
    fail G-QS-LOCATION "saved newcomer grant answered $auth, not (true, 8)"
auth=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp no-such-app-xyz 8 2>&1) ||
    fail G-QS-LOCATION "AuthorizeApp call failed: $auth"
echo "$auth" | grep -qE "\(false, (uint32 )?0\)" ||
    fail G-QS-LOCATION "unknown app answered $auth, not denied"
# Switching off denies live: the stored grant stops authorizing and the
# indicator stays dark even while GeoClue reports in use.
tuna_gsettings_set org.gnome.system.location enabled false ||
    fail G-QS-LOCATION "could not switch location off"
ceiling=$(agent_ceiling 0) ||
    fail G-QS-LOCATION "the agent never reported the switch off: $ceiling"
auth=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp proof-location-app 8 2>&1) ||
    fail G-QS-LOCATION "AuthorizeApp call failed: $auth"
echo "$auth" | grep -qE "\(false, (uint32 )?0\)" ||
    fail G-QS-LOCATION "stored grant answered $auth with the switch off, not denied"
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.GeoClue2 \
    --object-path /org/freedesktop/GeoClue2/Manager --method org.freedesktop.DBus.Properties.Set \
    org.freedesktop.GeoClue2.Manager InUse "<true>" >/dev/null ||
    fail G-QS-LOCATION "could not set GeoClue InUse"
off_dark=""
for _ in $(seq 1 10); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-location-off.json" 20 ||
        fail G-QS-LOCATION "accessibility dump failed"
    if ! showing "$ARTIFACTS/a11y-qs-location-off.json" "Location in use"; then
        # Absence must hold, not merely race the signal: one more dump.
        sleep 1
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-location-off.json" 20 ||
            fail G-QS-LOCATION "accessibility dump failed"
        if ! showing "$ARTIFACTS/a11y-qs-location-off.json" "Location in use"; then off_dark=1; break; fi
    fi
    sleep 1
done
[ -n "$off_dark" ] || fail G-QS-LOCATION "the Location indicator lit with the switch off"
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.GeoClue2 \
    --object-path /org/freedesktop/GeoClue2/Manager --method org.freedesktop.DBus.Properties.Set \
    org.freedesktop.GeoClue2.Manager InUse "<false>" >/dev/null ||
    fail G-QS-LOCATION "could not clear GeoClue InUse"
tuna_gsettings_set org.gnome.system.location enabled true ||
    fail G-QS-LOCATION "could not switch location back on"
pass G-QS-LOCATION "the agent registers, InUse lights the panel, AuthorizeApp answers from the store under the switch and ceiling, and first use prompts with deny/allow flowing through"

# Without GeoClue the indicator hides while the switch keeps gating
# grants and unknown apps stay denied.
tuna_gsettings_set org.gnome.system.location enabled true ||
    fail G-QS-LOCATION-ABSENT "could not switch location on"
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.tuna.Proof.WwanLocation \
    --object-path /org/tuna/Proof/WwanLocation --method org.tuna.Proof.WwanLocation.GeoCluePresent false >/dev/null ||
    fail G-QS-LOCATION-ABSENT "could not release the stub GeoClue name"
loc_dark=""
for _ in $(seq 1 15); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-location-absent.json" 20 ||
        fail G-QS-LOCATION-ABSENT "accessibility dump failed (shell hung?)"
    if ! showing "$ARTIFACTS/a11y-qs-location-absent.json" "Location in use"; then loc_dark=1; break; fi
    sleep 1
done
scrot "$ARTIFACTS/16f-location-absent.png" >/dev/null
[ -n "$loc_dark" ] || fail G-QS-LOCATION-ABSENT "the Location indicator stayed with GeoClue gone"
# The switch still gates the agent with the daemon gone: off denies the
# stored grant, on restores it, and unknown apps stay denied throughout.
tuna_gsettings_set org.gnome.system.location enabled false ||
    fail G-QS-LOCATION-ABSENT "could not switch location off"
ceiling=$(agent_ceiling 0) ||
    fail G-QS-LOCATION-ABSENT "the agent never reported the switch off: $ceiling"
auth=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp proof-location-app 8 2>&1) ||
    fail G-QS-LOCATION-ABSENT "AuthorizeApp call failed: $auth"
echo "$auth" | grep -qE "\(false, (uint32 )?0\)" ||
    fail G-QS-LOCATION-ABSENT "stored grant answered $auth with the switch off, not denied"
tuna_gsettings_set org.gnome.system.location enabled true ||
    fail G-QS-LOCATION-ABSENT "could not switch location back on"
ceiling=$(agent_ceiling 8) ||
    fail G-QS-LOCATION-ABSENT "the agent never reported the switch back on: $ceiling"
auth=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp proof-location-app 8 2>&1) ||
    fail G-QS-LOCATION-ABSENT "AuthorizeApp call failed: $auth"
echo "$auth" | grep -qE "\(true, (uint32 )?8\)" ||
    fail G-QS-LOCATION-ABSENT "stored grant answered $auth with the switch back on, not (true, 8)"
auth=$(gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest "$shell_bus" \
    --object-path /org/freedesktop/GeoClue2/Agent \
    --method org.freedesktop.GeoClue2.Agent.AuthorizeApp no-such-app-xyz 8 2>&1) ||
    fail G-QS-LOCATION-ABSENT "AuthorizeApp call failed: $auth"
echo "$auth" | grep -qE "\(false, (uint32 )?0\)" ||
    fail G-QS-LOCATION-ABSENT "unknown app answered $auth, not denied"
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.tuna.Proof.WwanLocation \
    --object-path /org/tuna/Proof/WwanLocation --method org.tuna.Proof.WwanLocation.GeoCluePresent true >/dev/null ||
    fail G-QS-LOCATION-ABSENT "could not restore the stub GeoClue name"
pass G-QS-LOCATION-ABSENT "without GeoClue the indicator hides while the switch gates grants and unknown apps stay denied"

kill "$STUBS_PID" 2>/dev/null || true
STUBS_PID=""
sleep 2
scrot "$ARTIFACTS/17-before-absent.png" >/dev/null
open_qs
scrot "$ARTIFACTS/18-quick-settings-absent.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-absent.json" 20 ||
    fail G-QS-ABSENT "accessibility dump failed (shell hung?)"
for label in "Wi-Fi" "Bluetooth" "Mobile Network" "Power Mode"; do
    if showing "$ARTIFACTS/a11y-qs-absent.json" "$label"; then
        fail G-QS-ABSENT "'$label' still showing with its daemon gone"
    fi
done
showing "$ARTIFACTS/a11y-qs-absent.json" "Dark Style" ||
    fail G-QS-ABSENT "the settings tiles went away with the daemons"
pass G-QS-ABSENT "tiles hide when their daemons leave the bus"
xdotool key Escape

# GPU clients (#89): with linux-dmabuf advertised, a GTK window on the
# GL renderer maps and paints instead of hanging.
WAYLAND_DISPLAY="$SOCKET_NAME" GSK_RENDERER=gl "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
    Delta "#c01c28" >"$ARTIFACTS/window-Delta.log" 2>&1 &
cstate '.windows | any(.app_id == "tuna-test-delta")' "gl window" ||
    fail G-GL-WINDOW "a GL-rendered GTK window never mapped"
# The compositor draws the pointer (#342): park it off the probed body.
xdotool mousemove --window "$WID" $((WIDTH - 2)) $((HEIGHT - 2))
sleep 2
scrot "$ARTIFACTS/19-gl-window.png" >/dev/null
centre="$(jq -r '.windows[] | select(.app_id == "tuna-test-delta") | .rect | "\(.[0] + .[2] / 2) \(.[1] + .[3] / 3)"' "$CSTATE")"
# shellcheck disable=SC2086
set -- $centre
rgb="$(px "$ARTIFACTS/19-gl-window.png" "${1%.*}" "${2%.*}")"
# shellcheck disable=SC2086
set -- $rgb
if [ "$1" -lt 150 ] || [ "$2" -gt 80 ] || [ "$3" -gt 80 ]; then
    fail G-GL-WINDOW "GL window did not paint its red body (pixel $rgb)"
fi
pass G-GL-WINDOW "a GL-rendered GTK window maps and paints"

wayland_info_gate

# A hung Wayland app's "not responding" dialog (P-WM-11, #1035).
close_dialog_gate
# Its clicks left the pointer over the desktop: park it again.
xdotool mousemove --window "$WID" $((WIDTH - 2)) $((HEIGHT - 2))

# X11 by default (#59/#219): the shell advertises reserved sockets; the
# first real X11 connection starts the server and maps that queued client.
if command -v Xwayland >/dev/null 2>&1 && command -v xeyes >/dev/null 2>&1; then
    cstate '.x11_display != null' "xwayland" 30 || fail G-X11-APP "XWayland never came up"
    x11_display="$(jq -r '.x11_display' "$CSTATE")"
    before="$(jq '.windows | length' "$CSTATE")"
    xdotool key Super_L
    cstate '.overview_open' "overview" || fail G-X11-APP "overview did not open"
    sleep 1
    xdotool type --delay 40 "tuna x probe"
    sleep 1
    xdotool key Return
    end=$(($(date +%s) + 15))
    until [ -s "$X11_MARKER" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
    [ "$(cat "$X11_MARKER" 2>/dev/null)" = "$x11_display" ] ||
        fail G-X11-APP "launched app saw DISPLAY='$(cat "$X11_MARKER" 2>/dev/null)', not $x11_display"
    cstate "(.windows | length) > $before" "x11 window" 20 ||
        fail G-X11-APP "the X11 app never mapped a window"
    # Like a native app: focused, and placed below the top bar.
    cstate '.focused_app_id == "XEyes"' "x11 focus" ||
        fail G-X11-APP "the X11 window was not focused after launch"
    cstate '.windows[] | select(.app_id == "XEyes") | .rect[1] >= 32' "x11 placement" ||
        fail G-X11-APP "the X11 window was placed under the top bar"
    sleep 1
    scrot "$ARTIFACTS/20-x11-app.png" >/dev/null
    cstate '.x11_ready' "X11 manager ready" || fail G-X11-APP "manager not ready"
    x11_pid="$(pgrep -P "$COMPOSITOR_PID" -x Xwayland)"
    [ "$(printf '%s\n' "$x11_pid" | wc -l)" -eq 1 ] || fail G-X11-DEMAND "expected one owned compatibility process"
    native_ids="$(jq -c '[.windows[] | select(.app_id != "XEyes") | .id] | sort' "$CSTATE")"
    old_xim_pid=""
    if command -v ibus-daemon >/dev/null 2>&1; then
        for _ in $(seq 1 30); do
            old_xim_pid="$(pgrep -P "$COMPOSITOR_PID" -x ibus-x11 || true)"
            [ -n "$old_xim_pid" ] && break
            sleep 0.2
        done
        [ -n "$old_xim_pid" ] || fail G-X11-RESTART "XIM did not start after actual X11 readiness"
    fi
    # The frames client (P-WM-10) is this server's client: it goes with
    # the server and a fresh one serves the next.
    old_frames_pid=""
    for _ in $(seq 1 30); do
        old_frames_pid="$(pgrep -P "$COMPOSITOR_PID" -x tuna-x11-frames || true)"
        [ -n "$old_frames_pid" ] && break
        sleep 0.2
    done
    [ -n "$old_frames_pid" ] || fail G-X11-RESTART "the X11 frames client did not start after actual X11 readiness"
    kill "$x11_pid"
    cstate 'all(.windows[]; .app_id != "XEyes")' "old X11 windows removed" 10 || fail G-X11-RESTART "stale X11 model survived server loss"
    cstate '.x11_ready' "bounded compatibility restart" 15 || fail G-X11-RESTART "server did not restart"
    [ "$(jq -c '[.windows[] | .id] | sort' "$CSTATE")" = "$native_ids" ] || fail G-X11-RESTART "native windows changed across restart"
    restarted_pid="$(pgrep -P "$COMPOSITOR_PID" -x Xwayland)"
    [ "$restarted_pid" != "$x11_pid" ] || fail G-X11-RESTART "old compatibility process remained"
    for _ in $(seq 1 30); do
        new_frames_pid="$(pgrep -P "$COMPOSITOR_PID" -x tuna-x11-frames || true)"
        [ -n "$new_frames_pid" ] && [ "$new_frames_pid" != "$old_frames_pid" ] && break
        sleep 0.2
    done
    if [ -z "$new_frames_pid" ] || [ "$new_frames_pid" = "$old_frames_pid" ]; then
        fail G-X11-RESTART "the X11 frames client did not restart for the fresh X11 server"
    fi
    ! kill -0 "$old_frames_pid" 2>/dev/null || fail G-X11-RESTART "old X11 frames client survived server loss"
    if [ -n "$old_xim_pid" ]; then
        for _ in $(seq 1 30); do
            new_xim_pid="$(pgrep -P "$COMPOSITOR_PID" -x ibus-x11 || true)"
            [ -n "$new_xim_pid" ] && [ "$new_xim_pid" != "$old_xim_pid" ] && break
            sleep 0.2
        done
        if [ -z "$new_xim_pid" ] || [ "$new_xim_pid" = "$old_xim_pid" ]; then
            fail G-X11-RESTART "XIM helper did not restart for the fresh X11 server"
        fi
        ! kill -0 "$old_xim_pid" 2>/dev/null || fail G-X11-RESTART "old XIM helper survived server loss"
    fi
    env DISPLAY="$x11_display" xeyes >/dev/null 2>&1 &
    cstate '.focused_app_id == "XEyes" and .x11_ready' "reconnected X11 client" 15 || fail G-X11-RESTART "client did not reconnect on the same reserved display"
    cstate '.windows[] | select(.app_id == "XEyes") | .x11_framed' "reconnected X11 client framed" 15 || fail G-X11-RESTART "the fresh X11 frames client did not frame the reconnected client"
    pass G-X11-RESTART "server loss removes compatibility windows, preserves native IDs, restarts the frames client and accepts a new client on the same display"
    pass G-X11-APP "the first X11 app launched from search gets DISPLAY $x11_display and maps"
    # An app without a matching desktop file supplies its window icon.
    x11_window="$(DISPLAY="$x11_display" xdotool search --class XEyes | head -1)"
    DISPLAY="$x11_display" xprop -id "$x11_window" -f _NET_WM_ICON 32c -set _NET_WM_ICON '2,2,4293935280,4280340624,4280340624,4293935280'
    cstate '.windows[] | select(.app_id == "XEyes") | .icon != null' "X11 icon" || fail G-WINDOW-ICONS "X11 icon never reached model"
    x11_icon="$(jq -r '.windows[] | select(.app_id == "XEyes") | .icon' "$CSTATE")"
    [ -s "$x11_icon" ] || fail G-WINDOW-ICONS "X11 icon cache missing"
    cp "$x11_icon" "$ARTIFACTS/x11-window-icon.png"
    # Change the actual mapped X11 client's EWMH role, rather than testing
    # only synthetic snapshot flags. The same live policy feeds GetWindows.
    x11_model_id="$(jq -r '.windows[] | select(.app_id == "XEyes") | .id' "$CSTATE")"
    while read -r x11_kind x11_pickable; do
        DISPLAY="$x11_display" xprop -id "$x11_window" -f _NET_WM_WINDOW_TYPE 32a \
            -set _NET_WM_WINDOW_TYPE "_NET_WM_WINDOW_TYPE_$x11_kind"
        cstate ".windows[] | select(.id == $x11_model_id) | .introspect_eligible == $x11_pickable" \
            "X11 $x11_kind picker eligibility" ||
            fail G-INTROSPECT-TYPES "actual X11 $x11_kind role did not yield $x11_pickable"
        snapshot_state "$CSTATE" "$ARTIFACTS/introspect-type-$x11_kind.json"
    done <<EOF
NORMAL true
DIALOG true
UTILITY true
DESKTOP false
DOCK false
COMBO false
DND false
DROPDOWN_MENU false
MENU false
NOTIFICATION false
POPUP_MENU false
SPLASH false
TOOLBAR false
TOOLTIP false
EOF
    DISPLAY="$x11_display" xprop -id "$x11_window" -remove _NET_WM_WINDOW_TYPE
    cstate ".windows[] | select(.id == $x11_model_id) | .introspect_eligible" \
        "X11 absent type is normal" || fail G-INTROSPECT-TYPES "absent type did not restore eligibility"
    snapshot_state "$CSTATE" "$ARTIFACTS/introspect-type-absent.json"
    pass G-INTROSPECT-TYPES "actual mapped X11 role changes follow all fourteen EWMH types and restore the absent-type default"
    DISPLAY="$x11_display" "$COMPANIONS/icon-probe" --x11-hints >"$ARTIFACTS/hints-probe.log" 2>&1 &
    HINTS_PID=$!
    cstate '.windows[] | select(.app_id == "TunaHintsProbe") | .icon != null' "WM_HINTS icon" || fail G-WINDOW-ICONS "legacy pixmap icon never reached model"
    hints_icon="$(jq -r '.windows[] | select(.app_id == "TunaHintsProbe") | .icon' "$CSTATE")"
    [ -s "$hints_icon" ] || fail G-WINDOW-ICONS "WM_HINTS icon cache missing"
    cp "$hints_icon" "$ARTIFACTS/wm-hints-window-icon.png"
    # The X server's own input focus follows the focused X11 window (Mutter's
    # meta_x11_display_set_input_focus). Left PointerRoot, keys reach
    # whichever X11 window lies under the X pointer instead. xeyes asks for
    # no input (WM_HINTS input False, no WM_TAKE_FOCUS), so like Mutter Tuna
    # never gives it X focus; xev sets no WM_HINTS, ICCCM's Passive default.
    x11_before="$(jq -c '[.windows[] | .id]' "$CSTATE")"
    DISPLAY="$x11_display" xev >/dev/null 2>&1 &
    XEV_PID=$!
    cstate ".focused != null and (.focused as \$f | $x11_before | index(\$f) == null)" "xev focused" ||
        fail G-X11-INPUT-FOCUS "xev never took model focus"
    # Its frame (P-WM-10) carries the same title: the client is the window
    # of that name which is no frames-client frame.
    xev_window=""
    for xev_candidate in $(DISPLAY="$x11_display" xdotool search --name '^Event Tester$'); do
        if DISPLAY="$x11_display" xprop -id "$xev_candidate" _MUTTER_FRAME_FOR 2>/dev/null | grep -q 'window id'; then
            continue
        fi
        xev_window="$xev_candidate"
        break
    done
    x_focus=""
    for _ in $(seq 1 25); do
        x_focus="$(DISPLAY="$x11_display" xdotool getwindowfocus 2>/dev/null || true)"
        [ -n "$xev_window" ] && [ "$x_focus" = "$xev_window" ] && break
        sleep 0.2
    done
    if [ -z "$xev_window" ] || [ "$x_focus" != "$xev_window" ]; then
        fail G-X11-INPUT-FOCUS "X input focus is '$x_focus', not the focused X11 window '$xev_window'"
    fi
    kill "$XEV_PID" 2>/dev/null || true
    pass G-X11-INPUT-FOCUS "X input focus is the focused X11 window $xev_window"
    x11_iconic_gate
    x11_ping_gate
    # Server-side frames for X11 windows (P-WM-10, #1034). They close their
    # own probes and restore button-layout, so the tray gate after them
    # starts from the same session.
    x11_frames_proof
    # Menus and tooltips: override-redirect X11 windows (P-SY-04, #1076).
    x11_unmanaged_proof
    tray_x11_gate
else
    echo "tuna-gtk-shell-proof: G-X11-APP skipped (no Xwayland or xeyes)"
fi

# Raw Wayland SHM icon: GTK versions on the runner need not implement the new protocol.
WAYLAND_DISPLAY="$SOCKET_NAME" "$COMPANIONS/icon-probe" >"$ARTIFACTS/icon-probe.log" 2>&1 &
ICON_PID=$!
cstate '.windows[] | select(.app_id == "tuna-window-icon-probe") | .icon != null' "Wayland icon" || fail G-WINDOW-ICONS "Wayland icon never reached model"
native_icon="$(jq -r '.windows[] | select(.app_id == "tuna-window-icon-probe") | .icon' "$CSTATE")"
[ -s "$native_icon" ] || fail G-WINDOW-ICONS "Wayland icon cache missing"
cp "$native_icon" "$ARTIFACTS/wayland-window-icon.png"
xdotool key Super_L
cstate '.overview_open' "icon overview" || fail G-WINDOW-ICONS "overview did not open"
sleep 1
scrot "$ARTIFACTS/20a-window-icons-overview.png" >/dev/null
snapshot_state "$CSTATE" "$ARTIFACTS/window-icons-state.json"
xdotool key Escape
cstate '.overview_open == false' "icon overview closed" || fail G-WINDOW-ICONS "overview did not close"
xdotool keydown Alt_L key Tab
cstate 'any(.layers[]; .namespace == "tuna-shell-switcher")' "icon switcher" || fail G-WINDOW-ICONS "switcher did not open"
sleep 1
scrot "$ARTIFACTS/20b-window-icons-switcher.png" >/dev/null
"$PY" - "$ARTIFACTS/20a-window-icons-overview.png" "$ARTIFACTS/20b-window-icons-switcher.png" <<'PYICON'
from PIL import Image
import sys
for path in sys.argv[1:]:
    pixels = Image.open(path).convert("RGB").getdata()
    # The native probe has a distinctive magenta quadrant absent from its client.
    magenta = sum(r > 200 and 35 < g < 110 and 120 < b < 220 for r, g, b in pixels)
    if magenta < 16:
        raise SystemExit(path + ": native window icon pixels missing")
PYICON
xdotool keyup Alt_L
kill "$ICON_PID" 2>/dev/null || true
ICON_PID=""
if [ -n "$HINTS_PID" ]; then kill "$HINTS_PID" 2>/dev/null || true; fi
HINTS_PID=""
pass G-WINDOW-ICONS "native SHM and X11 window icons reach PNG cache, overview chrome/dash and switcher"

# GNOME's clock keys reach the panel clock within its 1 s tick.
tuna_gsettings_set org.gnome.desktop.interface clock-show-seconds true
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-clock.json" 20 ||
    fail G-SETTINGS-CLOCK "accessibility dump failed"
jq -e 'any(.[]; .role == "label" and (.name | test("[0-9]+:[0-9]{2}:[0-9]{2}")))' \
    "$ARTIFACTS/a11y-clock.json" >/dev/null ||
    fail G-SETTINGS-CLOCK "clock-show-seconds did not add seconds to the panel clock"
tuna_gsettings_set org.gnome.desktop.interface clock-show-seconds false
pass G-SETTINGS-CLOCK "GNOME's clock-show-seconds changes the panel clock"

# CSS inherits GNOME's user font; text scale reaches GTK's Wayland settings.
original_font="$(gsettings get org.gnome.desktop.interface font-name)"
original_scale="$(gsettings get org.gnome.desktop.interface text-scaling-factor)"
tuna_gsettings_set org.gnome.desktop.interface font-name 'Sans 11'
tuna_gsettings_set org.gnome.desktop.interface text-scaling-factor 1.0
sleep 1
scrot "$ARTIFACTS/settings-font-before.png" >/dev/null
tuna_gsettings_set org.gnome.desktop.interface font-name 'Monospace 20'
sleep 1
scrot "$ARTIFACTS/settings-font-after.png" >/dev/null
tuna_gsettings_set org.gnome.desktop.interface font-name 'Monospace Bold Italic Condensed 20'
sleep 1
scrot "$ARTIFACTS/settings-font-styled.png" >/dev/null
tuna_gsettings_set org.gnome.desktop.interface font-name 'Sans 11'
tuna_gsettings_set org.gnome.desktop.interface text-scaling-factor 1.75
sleep 1
scrot "$ARTIFACTS/settings-scale-after.png" >/dev/null
"$PY" - "$ARTIFACTS" <<'PYFONT' || fail G-SETTINGS-FONT "font or text scale did not change the live panel"
from PIL import Image, ImageChops
import sys
from pathlib import Path
root = Path(sys.argv[1])
before = Image.open(root / "settings-font-before.png").convert("RGB").crop((500, 0, 780, 32))
for name in ["settings-font-after.png", "settings-scale-after.png"]:
    after = Image.open(root / name).convert("RGB").crop((500, 0, 780, 32))
    hist = ImageChops.difference(before, after).convert("L").histogram()
    changed = sum(hist[25:]) / (280 * 32)
    assert changed > 0.03, (name, changed)
# Same family and size: this change must come from the selected font's style.
plain = Image.open(root / "settings-font-after.png").convert("RGB").crop((500, 0, 780, 32))
styled = Image.open(root / "settings-font-styled.png").convert("RGB").crop((500, 0, 780, 32))
hist = ImageChops.difference(plain, styled).convert("L").histogram()
changed = sum(hist[25:]) / (280 * 32)
assert changed > 0.01, ("styled font", changed)
print(f"styled font changed {changed:.3%} of panel pixels")
PYFONT
tuna_gsettings_set org.gnome.desktop.interface font-name "$original_font"
tuna_gsettings_set org.gnome.desktop.interface text-scaling-factor "$original_scale"
sleep 1
pass G-SETTINGS-FONT "font-name family/size/style and text-scaling-factor change the running panel"

# P-ST-01 (#594): GNOME Settings' wallpaper write reaches the running
# desktop live. The shell publishes the drop file, the compositor
# records the file's identity and decoded pixels, and the desktop
# visibly repaints. Re-setting the same URI is idempotent (no
# restart); replacing the file refreshes without a URI change; an
# invalid URI is ignored without a crash. Restart persistence is
# covered by cargo:wallpaper_survives_session_restart.
set_wallpaper_before_uri=$(gsettings get org.gnome.desktop.background picture-uri)
set_wallpaper_before_dark=$(gsettings get org.gnome.desktop.background picture-uri-dark)
set_wallpaper_before_options=$(gsettings get org.gnome.desktop.background picture-options)
set_wallpaper_green="$ARTIFACTS/set-wallpaper-green.png"
ffmpeg -loglevel error -y -f lavfi -i color=c=0x00ff00:s=64x64 -frames:v 1 -threads 1 "$set_wallpaper_green"
set_wallpaper_uri=$("$PY" -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve().as_uri())' "$set_wallpaper_green")
printf '%s\n' "$set_wallpaper_uri" >"$ARTIFACTS/set-wallpaper-uri.txt"
tuna_gsettings_set org.gnome.desktop.background picture-options zoom
tuna_gsettings_set org.gnome.desktop.background picture-uri "$set_wallpaper_uri"
tuna_gsettings_set org.gnome.desktop.background picture-uri-dark "$set_wallpaper_uri"
set_wallpaper_end=$(($(date +%s) + 15))
while :; do
    set_wallpaper_drop_first=$(sed -n '1p' "$XDG_RUNTIME_DIR/tuna-wallpaper" 2>/dev/null || true)
    [ "$set_wallpaper_drop_first" = "$set_wallpaper_uri" ] && break
    [ "$(date +%s)" -ge "$set_wallpaper_end" ] && fail G-SET-WALLPAPER "shell did not publish $set_wallpaper_uri to the wallpaper drop file (got '$set_wallpaper_drop_first')"
    sleep 0.3
done
set_wallpaper_end=$(($(date +%s) + 20))
while :; do
    "$PY" "$ROOT/scripts/lib/tuna-set-gates.py" wallpaper-check "$CSTATE" \
        --uri "$set_wallpaper_uri" --identity file --decoded \
        >"$ARTIFACTS/set-wallpaper-check.txt" 2>&1 && break
    [ "$(date +%s)" -ge "$set_wallpaper_end" ] && fail G-SET-WALLPAPER "compositor never tracked the wallpaper: $(cat "$ARTIFACTS/set-wallpaper-check.txt")"
    sleep 0.3
done
set_wallpaper_sample=$("$PY" "$ROOT/scripts/lib/tuna-set-gates.py" desktop-pixel "$CSTATE" --width "$WIDTH" --height "$HEIGHT") ||
    fail G-SET-WALLPAPER "no desktop pixel outside every window to sample"
# shellcheck disable=SC2086
set -- $set_wallpaper_sample
set_wallpaper_x=$1
set_wallpaper_y=$2
set_wallpaper_end=$(($(date +%s) + 15))
while :; do
    scrot -o "$ARTIFACTS/set-wallpaper-shot-green.png" >/dev/null
    set_wallpaper_rgb=$(px "$ARTIFACTS/set-wallpaper-shot-green.png" "$set_wallpaper_x" "$set_wallpaper_y")
    # shellcheck disable=SC2086
    set -- $set_wallpaper_rgb
    if [ "${1:-255}" -lt 20 ] && [ "${2:-0}" -gt 220 ] && [ "${3:-255}" -lt 20 ]; then break; fi
    [ "$(date +%s)" -ge "$set_wallpaper_end" ] && fail G-SET-WALLPAPER "wallpaper write did not paint green at $set_wallpaper_x,$set_wallpaper_y: $set_wallpaper_rgb"
    sleep 0.3
done
# Idempotent: writing the same URI again changes nothing observable.
tuna_gsettings_set org.gnome.desktop.background picture-uri "$set_wallpaper_uri"
sleep 1
[ "$(sed -n '1p' "$XDG_RUNTIME_DIR/tuna-wallpaper")" = "$set_wallpaper_uri" ] ||
    fail G-SET-WALLPAPER "re-setting the same wallpaper URI moved the drop file"
scrot -o "$ARTIFACTS/set-wallpaper-shot-green-again.png" >/dev/null
set_wallpaper_rgb=$(px "$ARTIFACTS/set-wallpaper-shot-green-again.png" "$set_wallpaper_x" "$set_wallpaper_y")
# shellcheck disable=SC2086
set -- $set_wallpaper_rgb
if [ "${1:-255}" -ge 20 ] || [ "${2:-0}" -le 220 ] || [ "${3:-255}" -ge 20 ]; then
    fail G-SET-WALLPAPER "re-setting the same wallpaper URI lost the green desktop: $set_wallpaper_rgb"
fi
# Refresh: replacing the file repaints without a URI change.
ffmpeg -loglevel error -y -f lavfi -i color=c=0xff00ff:s=64x64 -frames:v 1 -threads 1 "$set_wallpaper_green"
set_wallpaper_end=$(($(date +%s) + 20))
while :; do
    scrot -o "$ARTIFACTS/set-wallpaper-shot-magenta.png" >/dev/null
    set_wallpaper_rgb=$(px "$ARTIFACTS/set-wallpaper-shot-magenta.png" "$set_wallpaper_x" "$set_wallpaper_y")
    # shellcheck disable=SC2086
    set -- $set_wallpaper_rgb
    if [ "${1:-0}" -gt 220 ] && [ "${2:-255}" -lt 20 ] && [ "${3:-0}" -gt 220 ]; then break; fi
    [ "$(date +%s)" -ge "$set_wallpaper_end" ] && fail G-SET-WALLPAPER "replacing the wallpaper file did not repaint magenta: $set_wallpaper_rgb"
    sleep 0.3
done
"$PY" "$ROOT/scripts/lib/tuna-set-gates.py" wallpaper-check "$CSTATE" \
    --uri "$set_wallpaper_uri" --identity file --decoded ||
    fail G-SET-WALLPAPER "compositor lost the replaced wallpaper"
# Negative control: a non-file URI is ignored as an image (identity
# None, solid fallback) without crashing the shell or compositor.
tuna_gsettings_set org.gnome.desktop.background picture-uri 'http://example.invalid/set-wallpaper.png'
tuna_gsettings_set org.gnome.desktop.background picture-uri-dark 'http://example.invalid/set-wallpaper.png'
sleep 2
kill -0 "$COMPOSITOR_PID" 2>/dev/null || fail G-SET-WALLPAPER "invalid wallpaper URI killed the compositor"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-set-wallpaper-invalid.json" 20 ||
    fail G-SET-WALLPAPER "shell stopped answering after an invalid wallpaper URI"
set_wallpaper_end=$(($(date +%s) + 15))
while :; do
    "$PY" "$ROOT/scripts/lib/tuna-set-gates.py" wallpaper-check "$CSTATE" \
        --uri 'http://example.invalid/set-wallpaper.png' --identity none \
        >"$ARTIFACTS/set-wallpaper-invalid-check.txt" 2>&1 && break
    [ "$(date +%s)" -ge "$set_wallpaper_end" ] && fail G-SET-WALLPAPER "invalid URI was not ignored: $(cat "$ARTIFACTS/set-wallpaper-invalid-check.txt")"
    sleep 0.3
done
scrot -o "$ARTIFACTS/set-wallpaper-shot-invalid.png" >/dev/null
set_wallpaper_rgb=$(px "$ARTIFACTS/set-wallpaper-shot-invalid.png" "$set_wallpaper_x" "$set_wallpaper_y")
# shellcheck disable=SC2086
set -- $set_wallpaper_rgb
if [ "${1:-0}" -gt 220 ] && [ "${2:-255}" -lt 20 ] && [ "${3:-0}" -gt 220 ]; then
    fail G-SET-WALLPAPER "invalid wallpaper URI kept the magenta image: $set_wallpaper_rgb"
fi
tuna_gsettings_set org.gnome.desktop.background picture-uri "$set_wallpaper_before_uri"
tuna_gsettings_set org.gnome.desktop.background picture-uri-dark "$set_wallpaper_before_dark"
tuna_gsettings_set org.gnome.desktop.background picture-options "$set_wallpaper_before_options"
# The shell publishes the dark URI under the dark style, nothing when
# picture-options is "none": expect exactly what it must publish. The
# pre-proof file may not exist on the runner, so the revert asserts the
# shell's publication (already proved end to end above), not a decode.
set_wallpaper_scheme=$(gsettings get org.gnome.desktop.interface color-scheme 2>/dev/null || echo "'default'")
set_wallpaper_before_bare=$(printf '%s' "$set_wallpaper_before_uri" | sed "s/^'//; s/'$//")
set_wallpaper_before_dark_bare=$(printf '%s' "$set_wallpaper_before_dark" | sed "s/^'//; s/'$//")
set_wallpaper_expect_revert="$set_wallpaper_before_bare"
if [ "$set_wallpaper_scheme" = "'prefer-dark'" ] && [ -n "$set_wallpaper_before_dark_bare" ]; then
    set_wallpaper_expect_revert="$set_wallpaper_before_dark_bare"
fi
if [ "$set_wallpaper_before_options" = "'none'" ]; then
    set_wallpaper_expect_revert=""
fi
set_wallpaper_end=$(($(date +%s) + 15))
while :; do
    set_wallpaper_drop_first=$(sed -n '1p' "$XDG_RUNTIME_DIR/tuna-wallpaper" 2>/dev/null || true)
    [ "$set_wallpaper_drop_first" = "$set_wallpaper_expect_revert" ] && break
    [ "$(date +%s)" -ge "$set_wallpaper_end" ] && fail G-SET-WALLPAPER "revert did not restore the drop file (got '$set_wallpaper_drop_first')"
    sleep 0.3
done
sleep 1
scrot -o "$ARTIFACTS/set-wallpaper-shot-reverted.png" >/dev/null
snapshot_state "$CSTATE" "$ARTIFACTS/set-wallpaper-reverted-state.json"
pass G-SET-WALLPAPER "picture-uri writes publish, identify, decode and visibly repaint; replacement refreshes, an invalid URI is ignored, and revert restores"

# P-ST-01 (#594): clock-format and clock-show-date reach the panel clock
# live. The shell re-reads them every second, so no restart is needed
# and re-setting the same values is idempotent. Seconds are covered by
# G-SETTINGS-CLOCK; the weekday key shares this date code path.
set_clock_before_format=$(gsettings get org.gnome.desktop.interface clock-format)
set_clock_before_date=$(gsettings get org.gnome.desktop.interface clock-show-date)
set_clock_before_weekday=$(gsettings get org.gnome.desktop.interface clock-show-weekday)
set_clock_before_seconds=$(gsettings get org.gnome.desktop.interface clock-show-seconds)
tuna_gsettings_set org.gnome.desktop.interface clock-show-weekday false
tuna_gsettings_set org.gnome.desktop.interface clock-show-date false
tuna_gsettings_set org.gnome.desktop.interface clock-show-seconds false
tuna_gsettings_set org.gnome.desktop.interface clock-format '12h'
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-set-clock-12h.json" 20 ||
    fail G-SET-CLOCK "accessibility dump failed"
scrot "$ARTIFACTS/set-clock-12h.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-set-gates.py" clock-check "$ARTIFACTS/a11y-set-clock-12h.json" --format 12h --date off ||
    fail G-SET-CLOCK "clock-format 12h without date did not reach the panel clock"
tuna_gsettings_set org.gnome.desktop.interface clock-show-date true
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-set-clock-date.json" 20 ||
    fail G-SET-CLOCK "accessibility dump failed"
scrot "$ARTIFACTS/set-clock-date.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-set-gates.py" clock-check "$ARTIFACTS/a11y-set-clock-date.json" --format 12h --date on ||
    fail G-SET-CLOCK "clock-show-date did not add the date to the panel clock"
# Negative control: an invalid format is rejected by the schema (or
# falls back to 24h where the schema allows it) without breaking the clock.
if gsettings set org.gnome.desktop.interface clock-format 'bogus' 2>"$ARTIFACTS/set-clock-invalid.err"; then
    sleep 2
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-set-clock-invalid.json" 20 ||
        fail G-SET-CLOCK "accessibility dump failed"
    scrot "$ARTIFACTS/set-clock-invalid.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-set-gates.py" clock-check "$ARTIFACTS/a11y-set-clock-invalid.json" --format 24h --date on ||
        fail G-SET-CLOCK "invalid clock-format did not fall back to a 24h clock"
else
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-set-clock-invalid.json" 20 ||
        fail G-SET-CLOCK "accessibility dump failed"
    scrot "$ARTIFACTS/set-clock-invalid.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-set-gates.py" clock-check "$ARTIFACTS/a11y-set-clock-invalid.json" --format 12h --date on ||
        fail G-SET-CLOCK "rejected clock-format changed the panel clock"
fi
tuna_gsettings_set org.gnome.desktop.interface clock-format "$set_clock_before_format"
tuna_gsettings_set org.gnome.desktop.interface clock-show-date "$set_clock_before_date"
tuna_gsettings_set org.gnome.desktop.interface clock-show-weekday "$set_clock_before_weekday"
tuna_gsettings_set org.gnome.desktop.interface clock-show-seconds "$set_clock_before_seconds"
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-set-clock-reverted.json" 20 ||
    fail G-SET-CLOCK "accessibility dump failed"
scrot "$ARTIFACTS/set-clock-reverted.png" >/dev/null
set_clock_expect_format=24h
case "$set_clock_before_format" in *12h*) set_clock_expect_format=12h ;; esac
set_clock_expect_date=off
case "$set_clock_before_date" in *true*) set_clock_expect_date=on ;; esac
"$PY" "$ROOT/scripts/lib/tuna-set-gates.py" clock-check "$ARTIFACTS/a11y-set-clock-reverted.json" --format "$set_clock_expect_format" --date "$set_clock_expect_date" ||
    fail G-SET-CLOCK "revert did not restore clock-format $set_clock_before_format / clock-show-date $set_clock_before_date"
pass G-SET-CLOCK "clock-format and clock-show-date render live; an invalid format is rejected or falls back, and revert restores"

# P-ST-01 (#594): document and monospace fonts reach GTK apps live
# through the apps' own Gio.Settings reads, as gnome-terminal and
# gedit read them (GTK offers no Gtk.Settings properties for these
# keys; Tuna Desktop chrome keeps using font-name). No restart is
# needed and re-setting the same values is idempotent.
set_fonts_before_doc=$(gsettings get org.gnome.desktop.interface document-font-name)
set_fonts_before_mono=$(gsettings get org.gnome.desktop.interface monospace-font-name)
set_fonts_before_doc_bare=$(printf '%s' "$set_fonts_before_doc" | sed "s/^'//; s/'$//")
set_fonts_before_mono_bare=$(printf '%s' "$set_fonts_before_mono" | sed "s/^'//; s/'$//")
set_fonts_count="$(jq '.windows | length' "$CSTATE")"
SET_FONTS_JSON="$ARTIFACTS/set-fonts-fixture.json"
rm -f "$SET_FONTS_JSON"
WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-set-font-fixture.py" "$SET_FONTS_JSON" >"$ARTIFACTS/set-fonts-fixture.log" 2>&1 &
SET_FONTS_PID=$!
cstate '.windows | any(.app_id == "tuna-set-fonts-fixture")' "fonts fixture mapped" ||
    { kill "$SET_FONTS_PID" 2>/dev/null || true; SET_FONTS_PID=""; fail G-SET-FONTS "GTK font fixture never mapped"; }
sleep 1
scrot "$ARTIFACTS/set-fonts-before.png" >/dev/null
tuna_gsettings_set org.gnome.desktop.interface document-font-name 'Serif 24'
tuna_gsettings_set org.gnome.desktop.interface monospace-font-name 'Monospace 24'
set_fonts_end=$(($(date +%s) + 20))
while :; do
    if [ -s "$SET_FONTS_JSON" ]; then
        "$PY" "$ROOT/scripts/lib/tuna-set-gates.py" fonts-check "$SET_FONTS_JSON" \
            --document 'Serif 24' --monospace 'Monospace 24' \
            >"$ARTIFACTS/set-fonts-check.txt" 2>&1 && break
    fi
    [ "$(date +%s)" -ge "$set_fonts_end" ] && { kill "$SET_FONTS_PID" 2>/dev/null || true; SET_FONTS_PID=""; fail G-SET-FONTS "GTK app never observed the font keys: $(cat "$ARTIFACTS/set-fonts-check.txt" 2>/dev/null || echo 'no fixture report')"; }
    sleep 0.3
done
cp "$SET_FONTS_JSON" "$ARTIFACTS/set-fonts-after.json"
sleep 1
scrot "$ARTIFACTS/set-fonts-after.png" >/dev/null
set_fonts_rect="$(jq -r '.windows[] | select(.app_id == "tuna-set-fonts-fixture") | .rect | join(" ")' "$CSTATE")"
[ -n "$set_fonts_rect" ] ||
    { kill "$SET_FONTS_PID" 2>/dev/null || true; SET_FONTS_PID=""; fail G-SET-FONTS "font fixture window has no rectangle to sample"; }
# shellcheck disable=SC2086
set -- $set_fonts_rect
"$PY" "$ROOT/scripts/lib/tuna-set-gates.py" pixel-diff "$ARTIFACTS/set-fonts-before.png" "$ARTIFACTS/set-fonts-after.png" \
    "$1" "$2" "$3" "$4" --min-fraction 0.02 ||
    { kill "$SET_FONTS_PID" 2>/dev/null || true; SET_FONTS_PID=""; fail G-SET-FONTS "document/monospace change did not visibly repaint the GTK fixture"; }
# Idempotent: writing the same fonts again keeps the same app read.
tuna_gsettings_set org.gnome.desktop.interface document-font-name 'Serif 24'
tuna_gsettings_set org.gnome.desktop.interface monospace-font-name 'Monospace 24'
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-set-gates.py" fonts-check "$SET_FONTS_JSON" \
    --document 'Serif 24' --monospace 'Monospace 24' ||
    { kill "$SET_FONTS_PID" 2>/dev/null || true; SET_FONTS_PID=""; fail G-SET-FONTS "re-setting the same fonts lost the app's font read"; }
# Negative control: a bogus family falls back in Pango without killing
# the app or its font read.
tuna_gsettings_set org.gnome.desktop.interface document-font-name 'NoSuchFontXYZ 24'
sleep 1
kill -0 "$SET_FONTS_PID" 2>/dev/null || fail G-SET-FONTS "bogus document font killed the GTK fixture"
cstate '.windows | any(.app_id == "tuna-set-fonts-fixture")' "fixture survives bogus font" ||
    fail G-SET-FONTS "bogus document font unmapped the GTK fixture"
scrot "$ARTIFACTS/set-fonts-invalid.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-set-gates.py" fonts-check "$SET_FONTS_JSON" \
    --document 'NoSuchFontXYZ 24' --monospace 'Monospace 24' ||
    fail G-SET-FONTS "bogus document font broke the app's font read"
tuna_gsettings_set org.gnome.desktop.interface document-font-name "$set_fonts_before_doc"
tuna_gsettings_set org.gnome.desktop.interface monospace-font-name "$set_fonts_before_mono"
set_fonts_end=$(($(date +%s) + 20))
while :; do
    if [ -s "$SET_FONTS_JSON" ]; then
        "$PY" "$ROOT/scripts/lib/tuna-set-gates.py" fonts-check "$SET_FONTS_JSON" \
            --document "$set_fonts_before_doc_bare" --monospace "$set_fonts_before_mono_bare" \
            >"$ARTIFACTS/set-fonts-revert-check.txt" 2>&1 && break
    fi
    [ "$(date +%s)" -ge "$set_fonts_end" ] && { kill "$SET_FONTS_PID" 2>/dev/null || true; SET_FONTS_PID=""; fail G-SET-FONTS "revert never reached the GTK app: $(cat "$ARTIFACTS/set-fonts-revert-check.txt" 2>/dev/null || echo 'no fixture report')"; }
    sleep 0.3
done
sleep 1
scrot "$ARTIFACTS/set-fonts-reverted.png" >/dev/null
kill "$SET_FONTS_PID" 2>/dev/null || true
SET_FONTS_PID=""
cstate ".windows | length == $set_fonts_count" "fonts fixture removed" ||
    fail G-SET-FONTS "font fixture window did not unmap"
pass G-SET-FONTS "document/monospace fonts reach GTK apps live with a visible repaint; a bogus family falls back, and revert restores"

# GNOME's input settings (#60).
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('xkb', 'de')]"
cstate '.keyboard.layouts == ["English (US)", "German"]' "two sources" ||
    fail G-SETTINGS-INPUT "input sources did not become the keymap"
xdotool key super+space
cstate '.keyboard.layout == "German"' "next source" ||
    fail G-SETTINGS-INPUT "Super+Space did not switch to the next input source"

# GNOME's input-source policy (#346, keyboard.js InputSourceManager). The
# quick tap above picked the second most recent source and saved the order.
mru_wait() {
    end=$(($(date +%s) + 10))
    until [ "$(gsettings get org.gnome.desktop.input-sources mru-sources)" = "$1" ] ||
        [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
    [ "$(gsettings get org.gnome.desktop.input-sources mru-sources)" = "$1" ]
}
mru_wait "[('xkb', 'de'), ('xkb', 'us')]" ||
    fail G-INPUT-SOURCE-MRU "the switch did not save mru-sources: $(gsettings get org.gnome.desktop.input-sources mru-sources)"
# A third source joins after the remembered order; the front stays active.
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('xkb', 'de'), ('xkb', 'fr')]"
cstate '.keyboard.layouts == ["English (US)", "German", "French"] and .keyboard.layout == "German"' "three sources" ||
    fail G-INPUT-SOURCE-MRU "a new source list did not keep the most recent source active"
# Taps flip between the two most recent sources; position order would
# have reached French.
xdotool key super+space
cstate '.keyboard.layout == "English (US)"' "tap to the previous source" ||
    fail G-INPUT-SOURCE-MRU "Super+Space did not pick the second most recent source"
xdotool key super+space
cstate '.keyboard.layout == "German"' "tap back" ||
    fail G-INPUT-SOURCE-MRU "a second tap did not flip back"
# A tap whose popup takes the keyboard only after Super is up, as on a
# loaded runner (runs 40842699440 and 40846223707 left it open): the
# shell stays stopped until the compositor has seen the release. GNOME
# checks the modifiers when its grab lands, on every show, and picks.
mru_shell="$(pgrep -P "$COMPOSITOR_PID" -x tuna-shell-gtk)" ||
    fail G-INPUT-SOURCE-MRU "expected exactly one owned shell"
case "$mru_shell" in ''|*[!0-9]*) fail G-INPUT-SOURCE-MRU "expected exactly one owned shell" ;; esac
for mru_expected in "English (US)" "German"; do
    mru_releases="$(grep -c 'modifier super keycode=[0-9]* pressed=false' "$LOG" || true)"
    kill -STOP "$mru_shell"
    xdotool key super+space
    end=$(($(date +%s) + 10))
    until [ "$(grep -c 'modifier super keycode=[0-9]* pressed=false' "$LOG")" -gt "$mru_releases" ] ||
        [ "$(date +%s)" -gt "$end" ]; do sleep 0.1; done
    kill -CONT "$mru_shell"
    [ "$(grep -c 'modifier super keycode=[0-9]* pressed=false' "$LOG")" -gt "$mru_releases" ] ||
        fail G-INPUT-SOURCE-MRU "the compositor never saw Super released"
    cstate ".keyboard.layout == \"$mru_expected\"" "late-grab tap to $mru_expected" ||
        fail G-INPUT-SOURCE-MRU "a tap released before the switcher held the keyboard did not pick $mru_expected"
    # One release, one trace line: the compositor sees each key event in
    # note_modifiers and again in on_input, and once logged both (himachal).
    [ "$(grep -c 'modifier super keycode=[0-9]* pressed=false' "$LOG")" -eq "$((mru_releases + 1))" ] ||
        fail G-INPUT-SOURCE-MRU "one Super release was traced $(($(grep -c 'modifier super keycode=[0-9]* pressed=false' "$LOG") - mru_releases)) times"
done
# Held: the popup lists the sources most recent first; a second press
# steps to the third, releasing Super picks it.
xdotool keydown Super_L
xdotool key space
sleep 0.4
xdotool key space
sleep 0.4
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-input-source-popup.json" 20 ||
    { xdotool keyup Super_L; fail G-INPUT-SOURCE-MRU "accessibility dump failed"; }
scrot "$ARTIFACTS/input-source-popup.png" >/dev/null
xdotool keyup Super_L
for name in "German" "English (US)" "French"; do
    showing "$ARTIFACTS/a11y-input-source-popup.json" "$name" ||
        fail G-INPUT-SOURCE-MRU "the held switcher did not list $name"
done
cstate '.keyboard.layout == "French"' "held switch" ||
    fail G-INPUT-SOURCE-MRU "releasing Super did not pick the stepped-to source"
mru_wait "[('xkb', 'fr'), ('xkb', 'de'), ('xkb', 'us')]" ||
    fail G-INPUT-SOURCE-MRU "the held switch did not save mru-sources"
sleep 0.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-input-source-popup-closed.json" 20 ||
    fail G-INPUT-SOURCE-MRU "accessibility dump failed"
hidden "$ARTIFACTS/a11y-input-source-popup-closed.json" "French" ||
    fail G-INPUT-SOURCE-MRU "the switcher stayed open after Super was released"
pass G-INPUT-SOURCE-MRU "Super+Space flips between the two most recent sources, the held popup steps through the MRU list, and mru-sources keeps the order across source changes"

# per-window: each window keeps its own source; a window seen for the
# first time starts on the first one.
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('xkb', 'de')]"
cstate '.keyboard.layouts == ["English (US)", "German"]' "two sources again" ||
    fail G-INPUT-PER-WINDOW "the source list did not return to two"
[ "$(jq '.windows | length' "$CSTATE")" -ge 2 ] ||
    fail G-INPUT-PER-WINDOW "the per-window check needs two windows"
tuna_gsettings_set org.gnome.desktop.input-sources per-window true
sleep 1
window_a="$(jq '.focused' "$CSTATE")"
[ "$window_a" != null ] || fail G-INPUT-PER-WINDOW "no window has the focus"
# A window remembers what is activated in it while per-window is on.
cstate '.keyboard.layout == "German"' "German before per-window" ||
    fail G-INPUT-PER-WINDOW "the two-source list did not keep German active"
xdotool key super+space
cstate '.keyboard.layout == "English (US)" and (.layers | all(.namespace != "tuna-input-source-switcher"))' "window A tap and modal retired" ||
    fail G-INPUT-PER-WINDOW "Super+Space did not switch in window A and retire its modal"
xdotool key super+space
# Source activation and the popup's Wayland unmap arrive over different
# connections. A new source alone does not prove normal shortcuts own keys.
cstate '.keyboard.layout == "German" and (.layers | all(.namespace != "tuna-input-source-switcher"))' "window A on German and modal retired" ||
    fail G-INPUT-PER-WINDOW "window A did not switch back to German and retire its modal"
xdotool key alt+Tab
cstate ".focused != $window_a and .focused != null" "window B focused" ||
    fail G-INPUT-PER-WINDOW "Alt+Tab did not focus another window"
window_b="$(jq '.focused' "$CSTATE")"
cstate '.keyboard.layout == "English (US)"' "window B starts on the first source" ||
    fail G-INPUT-PER-WINDOW "a newly focused window did not start on the first source"
xdotool key alt+Tab
cstate ".focused == $window_a and .keyboard.layout == \"German\"" "window A restored" ||
    fail G-INPUT-PER-WINDOW "refocusing window A did not restore German"
xdotool key alt+Tab
cstate ".focused == $window_b and .keyboard.layout == \"English (US)\"" "window B restored" ||
    fail G-INPUT-PER-WINDOW "refocusing window B did not restore English (US)"
tuna_gsettings_set org.gnome.desktop.input-sources per-window false
# The proof's keyfile GSettings backend tells the shell through a file
# monitor, tens of milliseconds after the write; the Alt+Tab's focus
# change takes a few. Seen first, the focus change rightly restores
# window A's German while per-window is still on, so wait as the
# per-window true step above does.
sleep 1
xdotool key alt+Tab
cstate ".focused == $window_a" "window A again" ||
    fail G-INPUT-PER-WINDOW "Alt+Tab did not return to window A"
sleep 1
jq -e '.keyboard.layout == "English (US)"' "$CSTATE" >/dev/null ||
    fail G-INPUT-PER-WINDOW "with per-window off the focus change still switched sources"
pass G-INPUT-PER-WINDOW "with per-window each window restores its own source on focus, new windows start on the first, and turning it off stops following the focus"

# An XKB group toggle changes the layout without the shell (#346): the
# compositor reports it and the shell takes that source as current.
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('xkb', 'de'), ('xkb', 'fr')]"
cstate '.keyboard.layouts == ["English (US)", "German", "French"] and .keyboard.layout == "English (US)" and (.layers | all(.namespace != "tuna-input-source-switcher"))' "three sources, English active" ||
    fail G-INPUT-SOURCE-SYNC "the three-source list did not keep English (US) active"
keymap_generation="$(jq '.keyboard.keymap_generation' "$CSTATE")"
tuna_gsettings_set org.gnome.desktop.input-sources xkb-options "['grp:caps_toggle']"
cstate ".keyboard.keymap_generation > $keymap_generation and .keyboard.layout == \"English (US)\"" "caps toggle keymap" ||
    fail G-INPUT-SOURCE-SYNC "grp:caps_toggle did not reload the keymap with English (US) kept"
# Twice: a shell that missed the toggle still holds English as current, so
# its tap picks German, or lands on French when it steps from there. The
# second Caps_Lock also leaves the host X server's Caps Lock off.
for sync_round in 1 2; do
    xdotool key Caps_Lock
    cstate '.keyboard.layout == "German"' "caps toggle $sync_round" ||
        fail G-INPUT-SOURCE-SYNC "Caps_Lock did not toggle to German (round $sync_round)"
    mru_wait "[('xkb', 'de'), ('xkb', 'us'), ('xkb', 'fr')]" ||
        fail G-INPUT-SOURCE-SYNC "the shell did not take the toggled source: $(gsettings get org.gnome.desktop.input-sources mru-sources)"
    xdotool key super+space
    cstate '.keyboard.layout == "English (US)" and (.layers | all(.namespace != "tuna-input-source-switcher"))' "tap after the toggle $sync_round" ||
        fail G-INPUT-SOURCE-SYNC "Super+Space after the toggle did not return to English (US) (round $sync_round)"
    mru_wait "[('xkb', 'us'), ('xkb', 'de'), ('xkb', 'fr')]" ||
        fail G-INPUT-SOURCE-SYNC "the tap after the toggle did not save mru-sources"
done
keymap_generation="$(jq '.keyboard.keymap_generation' "$CSTATE")"
tuna_gsettings_reset org.gnome.desktop.input-sources xkb-options
cstate ".keyboard.keymap_generation > $keymap_generation and .keyboard.layout == \"English (US)\"" "xkb-options reset" ||
    fail G-INPUT-SOURCE-SYNC "resetting xkb-options did not reload the keymap with English (US) kept"
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('xkb', 'de')]"
cstate '.keyboard.layouts == ["English (US)", "German"] and .keyboard.layout == "English (US)"' "two sources after the toggle" ||
    fail G-INPUT-SOURCE-SYNC "the source list did not return to two"
pass G-INPUT-SOURCE-SYNC "a grp:caps_toggle switch becomes the shell's current source and saves mru-sources, and the next Super+Space returns to the source before it"

# The panel's keyboard indicator (keyboard.js InputSourceIndicator):
# GNOME's "Keyboard" panel button shows the current source's short name
# and lists the sources, most-recent order aside. Choosing one switches.
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us')]"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-input-source.json" 20 ||
    fail G-INPUT-PANEL "accessibility dump failed"
hidden "$ARTIFACTS/a11y-panel-input-source.json" "Keyboard" ||
    fail G-INPUT-PANEL "the panel keyboard indicator showed with one source"
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('xkb', 'de')]"
cstate '.keyboard.layouts == ["English (US)", "German"]' "two sources for the panel" ||
    fail G-INPUT-PANEL "the two-source list did not become the keymap"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-input-source.json" 20 ||
    fail G-INPUT-PANEL "accessibility dump failed"
showing "$ARTIFACTS/a11y-panel-input-source.json" "Keyboard" ||
    fail G-INPUT-PANEL "the panel keyboard indicator did not show for two sources"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-input-source.json" 20 --press "Keyboard" ||
    fail G-INPUT-PANEL "could not open the panel keyboard menu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-input-menu.json" 20 ||
    fail G-INPUT-PANEL "accessibility dump failed"
for name in "English (US)" "German" "Show Keyboard Layout" "Keyboard Settings"; do
    showing "$ARTIFACTS/a11y-panel-input-menu.json" "$name" ||
        fail G-INPUT-PANEL "the keyboard menu did not list $name"
done
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-input-menu.json" 20 --press "German" ||
    fail G-INPUT-PANEL "could not choose German in the panel keyboard menu"
cstate '.keyboard.layout == "German"' "panel choice" ||
    fail G-INPUT-PANEL "choosing German in the panel keyboard menu did not switch the source"
mru_wait "[('xkb', 'de'), ('xkb', 'us')]" ||
    fail G-INPUT-PANEL "the panel choice did not save mru-sources"
# Back to English (US): G-NUMLOCK below asserts the layout a reload keeps.
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-input-source.json" 20 --press "Keyboard" ||
    fail G-INPUT-PANEL "could not reopen the panel keyboard menu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-input-menu.json" 20 --press "English (US)" ||
    fail G-INPUT-PANEL "could not choose English (US) in the panel keyboard menu"
cstate '.keyboard.layout == "English (US)"' "panel choice back" ||
    fail G-INPUT-PANEL "choosing English (US) in the panel keyboard menu did not switch the source"
mru_wait "[('xkb', 'us'), ('xkb', 'de')]" ||
    fail G-INPUT-PANEL "the second panel choice did not save mru-sources"
pass G-INPUT-PANEL "the panel keyboard indicator hides for one source, lists the sources and actions, and picks a source"

# Remembered Num Lock (mutter's maybe_save_numlock_state): every change is
# saved while remember-numlock-state is set, nothing is saved without it,
# and a keymap reload keeps the lock.
numlock_wait() {
    end=$(($(date +%s) + 10))
    until [ "$(gsettings get org.gnome.desktop.peripherals.keyboard numlock-state)" = "$1" ] ||
        [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
    [ "$(gsettings get org.gnome.desktop.peripherals.keyboard numlock-state)" = "$1" ]
}
tuna_gsettings_set org.gnome.desktop.peripherals.keyboard remember-numlock-state true
numlock_before="$(jq '.keyboard.num_lock' "$CSTATE")"
if [ "$numlock_before" = true ]; then
    xdotool key Num_Lock
    cstate '.keyboard.num_lock == false' "Num Lock off" || fail G-NUMLOCK "Num Lock did not turn off"
fi
xdotool key Num_Lock
cstate '.keyboard.num_lock == true' "Num Lock on" || fail G-NUMLOCK "Num_Lock did not lock Num Lock"
numlock_wait true || fail G-NUMLOCK "the compositor did not save numlock-state true"
# Wait for each reload to land: a keymap applied between a lock key's
# press and its release keeps the lock (Num Lock unlocks on release), so
# a Num_Lock typed while the reset is still in flight can be lost.
keymap_generation="$(jq '.keyboard.keymap_generation' "$CSTATE")"
tuna_gsettings_set org.gnome.desktop.input-sources xkb-options "['compose:ralt']"
cstate ".keyboard.keymap_generation > $keymap_generation and .keyboard.num_lock == true and .keyboard.layout == \"English (US)\"" "reload keeps Num Lock" ||
    fail G-NUMLOCK "a keymap reload dropped Num Lock or the active source"
keymap_generation="$(jq '.keyboard.keymap_generation' "$CSTATE")"
tuna_gsettings_reset org.gnome.desktop.input-sources xkb-options
cstate ".keyboard.keymap_generation > $keymap_generation and .keyboard.num_lock == true" "reset reload keeps Num Lock" ||
    fail G-NUMLOCK "resetting xkb-options did not reload the keymap with Num Lock kept"
xdotool key Num_Lock
cstate '.keyboard.num_lock == false' "Num Lock off again" || fail G-NUMLOCK "Num_Lock did not unlock Num Lock"
numlock_wait false || fail G-NUMLOCK "the compositor did not save numlock-state false"
tuna_gsettings_set org.gnome.desktop.peripherals.keyboard remember-numlock-state false
xdotool key Num_Lock
cstate '.keyboard.num_lock == true' "Num Lock on unremembered" || fail G-NUMLOCK "Num_Lock did not lock Num Lock"
sleep 2
[ "$(gsettings get org.gnome.desktop.peripherals.keyboard numlock-state)" = false ] ||
    fail G-NUMLOCK "numlock-state was saved with remember-numlock-state off"
xdotool key Num_Lock
cstate '.keyboard.num_lock == false' "Num Lock off unremembered" || fail G-NUMLOCK "Num_Lock did not unlock Num Lock"
tuna_gsettings_reset org.gnome.desktop.peripherals.keyboard remember-numlock-state
tuna_gsettings_reset org.gnome.desktop.peripherals.keyboard numlock-state
pass G-NUMLOCK "Num Lock changes save numlock-state only while remember-numlock-state is set, and a keymap reload keeps the lock and the active source"

# Back to the state G-SETTINGS-INPUT continues from: German active.
xdotool key super+space
cstate '.keyboard.layout == "German"' "German again" ||
    fail G-SETTINGS-INPUT "Super+Space did not return to German"
tuna_gsettings_set org.gnome.desktop.peripherals.keyboard repeat-interval 50
cstate '.keyboard.repeat_rate == 20' "repeat" ||
    fail G-SETTINGS-INPUT "repeat-interval 50 ms did not set 20 keys/s"
# org.gnome.mutter overlay-key (#1191; mutter 51 prefs.c:1474-1526): the
# lone-key overview tap follows it live. 'Super_R' leaves Super_L
# nothing to toggle and Super_R the overview; '' disables both. A key
# that must not toggle is watched for 1.5 s. Super_R is tapped by its X
# keycode (134, <RWIN>): xdotool's keysym lookup holds Super_L with it,
# which is no lone tap.
overlay_super_r=134
overlay_stays_closed() {
    for _ in 1 2 3 4 5; do
        jq -e '.overview_open | not' "$CSTATE" >/dev/null || return 1
        sleep 0.3
    done
}
cstate '.overview_open | not' "overview closed before overlay-key" ||
    fail G-OVERLAY-KEY "the overview was open before the overlay-key change"
tuna_gsettings_set org.gnome.mutter overlay-key 'Super_R'
cstate '.multitasking.overlay_key == "Super_R" and .multitasking.overlay_keycodes == [126]' "overlay-key Super_R" ||
    fail G-OVERLAY-KEY "overlay-key='Super_R' never reached the compositor as one key"
xdotool key Super_L
overlay_stays_closed || fail G-OVERLAY-KEY "Super_L still toggled the overview with overlay-key 'Super_R'"
xdotool key "$overlay_super_r"
cstate '.overview_open' "Super_R opens the overview" 5 ||
    fail G-OVERLAY-KEY "Super_R did not toggle the overview with overlay-key 'Super_R'"
xdotool key "$overlay_super_r"
cstate '.overview_open | not' "Super_R closes the overview" 5 ||
    fail G-OVERLAY-KEY "a second Super_R tap did not close the overview"
tuna_gsettings_set org.gnome.mutter overlay-key ''
cstate '.multitasking.overlay_key == "" and .multitasking.overlay_keycodes == []' "overlay-key disabled" ||
    fail G-OVERLAY-KEY "overlay-key='' never reached the compositor as no key"
for overlay_tap in Super_L "$overlay_super_r"; do
    xdotool key "$overlay_tap"
    overlay_stays_closed || fail G-OVERLAY-KEY "key $overlay_tap toggled the overview with overlay-key ''"
done
tuna_gsettings_reset org.gnome.mutter overlay-key
overlay_default="$(gsettings get org.gnome.mutter overlay-key | tr -d "'")"
cstate ".multitasking.overlay_key == \"$overlay_default\" and (.multitasking.overlay_keycodes | length) >= 1" "overlay-key restored" ||
    fail G-OVERLAY-KEY "resetting overlay-key did not reach the compositor"
xdotool key Super_L
cstate '.overview_open' "Super_L opens the overview again" 5 ||
    fail G-OVERLAY-KEY "Super_L did not toggle the overview after overlay-key was reset"
xdotool key Escape
cstate '.overview_open | not' "overview closed after overlay-key" ||
    fail G-OVERLAY-KEY "the overview did not close"
pass G-OVERLAY-KEY "overlay-key 'Super_R' moves the overview tap from Super_L to Super_R, '' disables it, and the reset brings Super_L back"
tuna_gsettings_set org.gnome.desktop.interface enable-hot-corners false
sleep 1
xdotool mousemove --window "$WID" 1 1
sleep 1
xdotool mousemove --window "$WID" 0 0
sleep 1
if jq -e '.overview_open' "$CSTATE" >/dev/null; then
    fail G-SETTINGS-INPUT "the hot corner opened the overview with enable-hot-corners off"
fi
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
tuna_gsettings_set org.gnome.desktop.interface enable-hot-corners true
sleep 1
ripples_started=$(tval hot_corner_ripples started)
ripples_frames=$(tval hot_corner_ripples animated_frames)
anim_clock 0
cstate '.animation_clock_manual' "frozen corner clock" ||
    fail G-HOT-CORNER-RIPPLES "the clock file did not freeze animation time"
xdotool mousemove --window "$WID" 1 1
cstate '.overview_open' "hot corner enabled" ||
    fail G-HOT-CORNER "enabling GNOME hot corners did not open the actual overview"
snapshot_state "$CSTATE" "$ARTIFACTS/hot-corner-enabled.json"
# The first ring starts at full opacity and is a quarter gone half way.
tvalue hot_corner_ripples 1 || fail G-HOT-CORNER-RIPPLES "the corner did not start GNOME's ripples"
anim_clock 415
tvalue hot_corner_ripples 0.75 || fail G-HOT-CORNER-RIPPLES "the first ring was not at ease-in-quad 75% half way"
scrot "$ARTIFACTS/hot-corner-ripples-415ms.png" >/dev/null
anim_clock 1350
tsettled hot_corner_ripples "$ripples_started" "$ripples_frames" ||
    fail G-HOT-CORNER-RIPPLES "the corner did not play GNOME's ripples to the end"
scrot "$ARTIFACTS/hot-corner-enabled.png" >/dev/null
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
xdotool key Escape
anim_clock 1700
cstate '.overview_open | not' "hot corner dismissed" ||
    fail G-HOT-CORNER "the corner-opened overview did not close"
real_clock || fail G-HOT-CORNER-RIPPLES "removing the clock file did not resume real time"
pass G-HOT-CORNER "live GNOME disable rejects the corner; enable opens the actual overview"
# Ripples are motion: Reduced Motion drops them, as does animations off.
for policy in reduce off; do
    if [ "$policy" = reduce ]; then
        tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
        cstate '.motion_policy == "fade-only"' "reduced corner" ||
            fail G-HOT-CORNER-RIPPLES "Reduced Motion did not reach the compositor"
    else
        tuna_gsettings_set org.gnome.desktop.interface enable-animations false
        cstate '.motion_policy == "off"' "still corner" ||
            fail G-HOT-CORNER-RIPPLES "enable-animations false did not reach the compositor"
    fi
    ripples_started=$(tval hot_corner_ripples started)
    xdotool mousemove --window "$WID" 1 1
    cstate ".overview_open and .transitions.hot_corner_ripples.started == $ripples_started" "corner without ripples ($policy)" ||
        fail G-HOT-CORNER-RIPPLES "the corner rippled under motion policy $policy"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    xdotool key Escape
    cstate '(.overview_open | not) and .overview_progress == 0' "corner dismissed ($policy)" ||
        fail G-HOT-CORNER-RIPPLES "the corner-opened overview did not close"
    tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
    tuna_gsettings_set org.gnome.desktop.interface enable-animations true
    cstate '.motion_policy == "full"' "corner motion restored" ||
        fail G-HOT-CORNER-RIPPLES "the full motion policy did not return"
done
pass G-HOT-CORNER-RIPPLES "the hot corner plays GNOME's three ripples on the exact curve and settles; none under Reduced Motion or with animations off"

# GNOME's cursor theme, size and shapes are the compositor's to draw
# (#342). A proof theme inherits its cursors from a base theme, with
# 24px and 48px images, so the drawn buffer shows which size applied.

cursor_proof_setup
cursor_theme_before="$(gsettings get org.gnome.desktop.interface cursor-theme)"
cursor_size_before="$(gsettings get org.gnome.desktop.interface cursor-size)"
cursor_windows="$(jq '.windows | length' "$CSTATE")"
cursor_probe shape default G-CURSOR-SIZE
tuna_gsettings_set org.gnome.desktop.interface cursor-theme 'TunaProof'
tuna_gsettings_set org.gnome.desktop.interface cursor-size 24
cstate '.cursor.theme == "TunaProof" and .cursor.size == 24 and .cursor.kind == "named" and .cursor.name == "default" and .cursor.source == "client" and .cursor.image_theme == "TunaProofBase" and .cursor.image == [24, 24] and .cursor.logical == [24, 24]' "theme cursor at 24px" ||
    fail G-CURSOR-SIZE "cursor-theme TunaProof at size 24 did not draw the inherited 24px image"
snapshot_state "$CSTATE" "$ARTIFACTS/cursor-size-24.json"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-size-24.png" 24 1 1 181,29,91 ||
    fail G-CURSOR-SIZE "the actual 24px legacy cursor pixels or hotspot differ"
tuna_gsettings_set org.gnome.desktop.interface cursor-size 48
cstate '.cursor.size == 48 and .cursor.image_theme == "TunaProofBase" and .cursor.image == [48, 48] and .cursor.logical == [48, 48]' "theme cursor at 48px" ||
    fail G-CURSOR-SIZE "cursor-size 48 did not redraw the cursor from the 48px image live"
snapshot_state "$CSTATE" "$ARTIFACTS/cursor-size-48.json"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-size-48.png" 48 1 1 25,173,125 ||
    fail G-CURSOR-SIZE "the actual 48px legacy cursor pixels or hotspot differ"
# A live theme change must replace the buffer with GNOME51 SVG data,
# preserving its hotspot while rasterizing the requested physical size.
tuna_gsettings_set org.gnome.desktop.interface cursor-theme TunaProofSvg
cstate '.cursor.image_theme == "TunaProofSvg" and .cursor.image == [48,48]' "48px scalable cursor" ||
    fail G-CURSOR-SIZE "the scalable theme did not replace the legacy image"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-svg-48.png" 48 8 12 49,95,199 ||
    fail G-CURSOR-SIZE "the actual 48px SVG pixels or scaled hotspot differ"
tuna_gsettings_set org.gnome.desktop.interface cursor-size 24
cstate '.cursor.image_theme == "TunaProofSvg" and .cursor.image == [24,24]' "24px scalable cursor" ||
    fail G-CURSOR-SIZE "the scalable theme did not resize live"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-svg-24.png" 24 4 6 49,95,199 ||
    fail G-CURSOR-SIZE "the actual 24px SVG pixels or hotspot differ"
tuna_gsettings_set org.gnome.desktop.interface cursor-theme TunaProof
pass G-CURSOR-SIZE "live cursor-theme (inherited) and cursor-size: 24px then 48px images drawn at 24 and 48 logical px"

tuna_gsettings_set org.gnome.desktop.interface cursor-size 24
cursor_probe shape crosshair G-CURSOR-SHAPE
cstate '.cursor.kind == "named" and .cursor.name == "crosshair" and .cursor.source == "client" and .cursor.file == "crosshair" and .cursor.image_theme == "TunaProofBase" and .cursor.image == [24, 24]' "crosshair shape" ||
    fail G-CURSOR-SHAPE "a wp_cursor_shape_v1 crosshair request did not draw the theme's crosshair"
snapshot_state "$CSTATE" "$ARTIFACTS/cursor-shape-crosshair.json"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-shape-crosshair.png" 24 1 1 181,29,91 ||
    fail G-CURSOR-SHAPE "the requested shape has incorrect actual legacy pixels"
# A shape the theme chain lacks still shows: from libXcursor's default
# and GNOME's Adwaita fallbacks when installed, else the theme's arrow.
cursor_probe shape pointer G-CURSOR-SHAPE
cstate '.cursor.kind == "named" and .cursor.name == "pointer" and (.cursor.file == "default" or (.cursor.image_theme | IN("default", "Adwaita", "hicolor")))' "missing shape" ||
    fail G-CURSOR-SHAPE "a shape missing from the theme did not fall back"
# After the initial pointer enter, both frames must actually paint with no
# additional pointer/key events. Distinct colors expose a stuck first frame.
cursor_probe shape wait G-CURSOR-SHAPE
cstate '.cursor.image_theme == "TunaProofBase" and .cursor.animation_frames == 2 and .cursor.image == [24,24]' "animated legacy cursor" ||
    fail G-CURSOR-SHAPE "the legacy wait cursor did not retain both frames"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-legacy-frame-0.png" 24 1 1 181,29,91 ||
    fail G-CURSOR-SHAPE "the first legacy animation frame never painted"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-legacy-frame-1.png" 24 1 1 25,173,125 ||
    fail G-CURSOR-SHAPE "the second legacy animation frame never painted without new input"
tuna_gsettings_set org.gnome.desktop.interface cursor-theme TunaProofSvg
cstate '.cursor.image_theme == "TunaProofSvg" and .cursor.animation_frames == 2 and .cursor.image == [24,24]' "animated scalable cursor" ||
    fail G-CURSOR-SHAPE "the SVG wait cursor did not replace both legacy frames"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-svg-frame-0.png" 24 4 6 49,95,199 ||
    fail G-CURSOR-SHAPE "the first SVG animation frame never painted"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-svg-frame-1.png" 24 4 6 213,161,33 ||
    fail G-CURSOR-SHAPE "the second SVG animation frame never painted without new input"
cursor_probe surface 32 G-CURSOR-SHAPE
cstate '.cursor.kind == "surface" and .cursor.image == [32, 32] and .cursor.logical == [32, 32]' "client cursor surface" ||
    fail G-CURSOR-SHAPE "a client's 32px cursor surface was not drawn at its size"
snapshot_state "$CSTATE" "$ARTIFACTS/cursor-surface.json"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-surface.png" 32 0 0 224,27,36 ||
    fail G-CURSOR-SHAPE "the client surface has incorrect actual pixels"
kill "$CURSOR_PID" 2>/dev/null || true
wait "$CURSOR_PID" 2>/dev/null || true
CURSOR_PID=""
cstate ".windows | length == $cursor_windows" "cursor probe closed" ||
    fail G-CURSOR-SHAPE "the cursor probe did not close"
tuna_gsettings_set org.gnome.desktop.interface cursor-theme "$cursor_theme_before"
tuna_gsettings_set org.gnome.desktop.interface cursor-size "$cursor_size_before"
pass G-CURSOR-SHAPE "cursor-shape crosshair drawn from the theme, a missing shape falls back, a 32px client surface draws at 32px"

# Callback-only commits must progress without reattaching or damaging the
# unchanged cursor buffer. An unselected cursor must receive no callbacks.
xdotool mousemove --window "$WID" $((WIDTH / 2)) 16
WAYLAND_DISPLAY="$SOCKET_NAME" "$ARTIFACTS/cursor-client/tuna-cursor-client" callbacks 32 \
    >"$ARTIFACTS/cursor-callbacks.log" 2>&1 &
CURSOR_PID=$!
cstate 'any(.windows[]; .app_id == "tuna-cursor-probe")' "callback cursor mapped" ||
    fail G-CURSOR-FRAME "the callback fixture did not map"
sleep 0.3
if grep -q cursor_callback "$ARTIFACTS/cursor-callbacks.log"; then
    fail G-CURSOR-FRAME "an unselected cursor received frame callbacks"
fi
probe_rect="$(jq -r '.windows[] | select(.app_id == "tuna-cursor-probe") | .rect | "\((.[0] + .[2] / 2) | floor) \((.[1] + .[3] / 2) | floor)"' "$CSTATE")"
# shellcheck disable=SC2086 # exactly two numeric coordinates
xdotool mousemove --window "$WID" $probe_rect
for _ in $(seq 1 30); do
    grep -q '"cursor_callback":16,' "$ARTIFACTS/cursor-callbacks.log" && break
    sleep 0.2
done
grep -q '"cursor_callback":16,' "$ARTIFACTS/cursor-callbacks.log" ||
    fail G-CURSOR-FRAME "unchanged-buffer frame-only commits stalled without new input"
kill "$CURSOR_PID" 2>/dev/null || true
wait "$CURSOR_PID" 2>/dev/null || true
CURSOR_PID=""
cstate ".windows | length == $cursor_windows" "callback cursor gone" ||
    fail G-CURSOR-FRAME "the callback fixture did not close"
pass G-CURSOR-FRAME "unselected cursor receives no callback; 16 callback-only commits progress on the visible unchanged cursor without fresh input"

if [ "$GRID_CANCEL_ONLY" != 1 ]; then
    night_light_pixels_gates
fi

# GNOME's locate-pointer: a lone Ctrl tap ripples at the pointer, only
# while the key is on (Mutter's locate-pointer-key, Control_L).
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
tuna_gsettings_set org.gnome.desktop.interface locate-pointer false
cstate '.cursor.locate_pointer.enabled | not' "locate-pointer off" ||
    fail G-LOCATE-POINTER "locate-pointer false did not reach the compositor"
locate_before="$(jq '.cursor.locate_pointer.count' "$CSTATE")"
locate_frames="$(jq '.cursor.locate_pointer.frames' "$CSTATE")"
xdotool key Control_L
sleep 1.5
jq -e ".cursor.locate_pointer.count == $locate_before and .cursor.locate_pointer.frames == $locate_frames" "$CSTATE" >/dev/null ||
    fail G-LOCATE-POINTER "a Ctrl tap rippled with locate-pointer off"
tuna_gsettings_set org.gnome.desktop.interface locate-pointer true
cstate '.cursor.locate_pointer.enabled' "locate-pointer on" ||
    fail G-LOCATE-POINTER "locate-pointer true did not reach the compositor"
xdotool key Control_L
cstate ".cursor.locate_pointer.count == $((locate_before + 1)) and .cursor.locate_pointer.active and .cursor.locate_pointer.frames > $locate_frames" "ripples" 3 ||
    fail G-LOCATE-POINTER "a Ctrl tap with locate-pointer on drew no ripples"
snapshot_state "$CSTATE" "$ARTIFACTS/locate-pointer.json"
jq -e ".cursor.locate_pointer.at == [$((WIDTH / 2)), $((HEIGHT / 2))]" "$CSTATE" >/dev/null ||
    fail G-LOCATE-POINTER "the ripples did not center on the pointer: $(jq -c '.cursor.locate_pointer' "$CSTATE")"
cstate '.cursor.locate_pointer.active | not' "ripples finished" 5 ||
    fail G-LOCATE-POINTER "the ripples did not finish"

ripple_pixels 1
tuna_gsettings_set org.gnome.desktop.interface locate-pointer false
pass G-LOCATE-POINTER "a Ctrl tap ripples at the pointer with locate-pointer on, nothing with it off"

# A genuine GTK fullscreen request blocks accidental corner opening, while
# deliberate Super access remains available and unfullscreen restores it.
corner_requests="$ARTIFACTS/hot-corner-requests.json"
rm -f "$corner_requests" "$corner_requests.ack"
corner_count="$(jq '.windows | length' "$CSTATE")"
WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_REQUESTS="$corner_requests" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Fullscreen Corner Proof" '#804000' >"$ARTIFACTS/hot-corner-fullscreen.log" 2>&1 &
HOT_CORNER_PID=$!
cstate ".windows | length == $((corner_count + 1))" "corner proof mapped" ||
    fail G-HOT-CORNER-FULLSCREEN "genuine GTK proof window did not map"
cstate '([.windows[] | select(.app_id == "tuna-test-fullscreen corner proof")] | length) == 1' "unique actual corner client identity" ||
    fail G-HOT-CORNER-FULLSCREEN "actual corner client identity was not unique"
corner_window_id="$(jq '.windows[] | select(.app_id == "tuna-test-fullscreen corner proof") | .id' "$CSTATE")"
# The toplevel enters the model before its first buffer, in a provisional
# cascade slot; that commit places it. Read the restore rect only once it
# holds still (and no size change is in flight), not the pre-commit slot.
corner_rect_query=".windows[] | select(.id == $corner_window_id) | .rect"
corner_restored_rect=""
corner_end=$(($(date +%s) + 20))
while [ "$(date +%s)" -le "$corner_end" ]; do
    corner_rect_now="$(jq -c "if ((.size_changes.in_flight // []) | any(.window == $corner_window_id)) then null else ($corner_rect_query) end" "$CSTATE" 2>/dev/null || true)"
    if [ -n "$corner_rect_now" ] && [ "$corner_rect_now" != null ] && [ "$corner_rect_now" = "$corner_restored_rect" ]; then
        break
    fi
    corner_restored_rect="$corner_rect_now"
    sleep 0.5
done
if [ -z "$corner_restored_rect" ] || [ "$corner_restored_rect" = null ]; then
    fail G-HOT-CORNER-FULLSCREEN "genuine GTK proof window never settled in place"
fi
snapshot_state "$CSTATE" "$ARTIFACTS/hot-corner-client-before-fullscreen.json"
printf '{"generation":1,"request":"fullscreen"}\n' >"$corner_requests"
cstate ".focused_rect == [0, 0, $WIDTH, $HEIGHT]" "corner proof fullscreen" ||
    fail G-HOT-CORNER-FULLSCREEN "actual GTK fullscreen request did not cover the output"
# GNOME hides the top bar on a monitor in fullscreen (layout.js
# trackFullscreen, #1894): it leaves the drawn layer stack.
cstate '.layers | any(.namespace == "tuna-panel") | not' "top bar hidden over fullscreen" ||
    fail G-PANEL-FULLSCREEN "the top bar stayed over the fullscreen window"
# The client's own fullscreen request runs GNOME's size-change
# transition too (#496).
cstate "(.size_changes.in_flight | length) == 0 and any(.size_changes.history[]; .window == $corner_window_id and .last == [0, 0, $WIDTH, $HEIGHT] and .outcome == \"completed\" and (.samples | length) >= 2)" "fullscreen transition" 10 ||
    fail G-SIZE-CHANGE-ANIM "the GTK fullscreen request did not ease to the output"
xdotool mousemove --window "$WID" 1 1
sleep 1
cstate '.pointer_position == [1, 1] and .pointer_fullscreen_blocked' "fullscreen corner motion delivered" ||
    fail G-HOT-CORNER-FULLSCREEN "actual corner coordinates or fullscreen guard were not observed"
cstate '.overview_open | not' "fullscreen corner blocked" ||
    fail G-HOT-CORNER-FULLSCREEN "the corner opened over the fullscreen window"
snapshot_state "$CSTATE" "$ARTIFACTS/hot-corner-fullscreen-blocked.json"
scrot "$ARTIFACTS/hot-corner-fullscreen-blocked.png" >/dev/null
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
xdotool key super
cstate '.overview_open' "fullscreen deliberate overview" ||
    fail G-HOT-CORNER-FULLSCREEN "fullscreen blocked deliberate Super access"
cstate '.layers | any(.namespace == "tuna-panel")' "top bar over the fullscreen overview" ||
    fail G-PANEL-FULLSCREEN "the overview opened over a fullscreen window without its top bar"
xdotool key Escape
cstate '.overview_open | not' "fullscreen deliberate overview dismissed" ||
    fail G-HOT-CORNER-FULLSCREEN "fullscreen overview did not close"
# Observe a real corner exit after overview teardown before the one fresh
# entry after unfullscreen.
# Retain actual delivered coordinates, not just xdotool's successful exit.
# Leave the corner after overview teardown before making the one fresh entry.
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
cstate ".pointer_position == [$((WIDTH / 2)), $((HEIGHT / 2))]" "fullscreen corner exit delivered" ||
    fail G-HOT-CORNER-FULLSCREEN "backend did not deliver the requested corner exit"
snapshot_state "$CSTATE" "$ARTIFACTS/hot-corner-fullscreen-before-unfullscreen.json"
printf '{"generation":2,"request":"unfullscreen"}\n' >"$corner_requests"
# A null focus during overview teardown is not an unfullscreen completion.
# Observe the original mapped client and its exact saved rectangle with the
# real pointer still at the center, before the one genuine corner entry.
cstate ".focused == $corner_window_id and .focused_rect == $corner_restored_rect and (.windows | any(.id == $corner_window_id and .rect == $corner_restored_rect)) and .pointer_position == [$((WIDTH / 2)), $((HEIGHT / 2))] and (.pointer_fullscreen_blocked | not)" "original corner proof restored at center" ||
    fail G-HOT-CORNER-FULLSCREEN "actual GTK unfullscreen request did not restore geometry"
cstate '.layers | any(.namespace == "tuna-panel")' "top bar back after unfullscreen" ||
    fail G-PANEL-FULLSCREEN "unfullscreen did not restore the top bar"
snapshot_state "$CSTATE" "$ARTIFACTS/hot-corner-unfullscreen-before-entry.json"
xdotool mousemove --window "$WID" 1 1
xdotool getmouselocation --shell >"$ARTIFACTS/hot-corner-unfullscreen-host-pointer.txt"
cstate '.pointer_position == [1, 1]' "unfullscreen corner entry delivered" ||
    fail G-HOT-CORNER-FULLSCREEN "backend did not deliver the requested corner entry"
snapshot_state "$CSTATE" "$ARTIFACTS/hot-corner-unfullscreen-entry.json"
cstate '.pointer_fullscreen_blocked | not' "unfullscreen corner guard removed" ||
    fail G-HOT-CORNER-FULLSCREEN "actual fullscreen guard remained after restoring geometry"
cstate '.overview_open' "corner restored after fullscreen" ||
    fail G-HOT-CORNER-FULLSCREEN "unfullscreen did not restore corner opening"
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
xdotool key Escape
cstate '.overview_open | not' "restored corner overview dismissed" ||
    fail G-HOT-CORNER-FULLSCREEN "restored corner overview did not close"
kill "$HOT_CORNER_PID" 2>/dev/null || true
HOT_CORNER_PID=""
cstate ".windows | length == $corner_count" "corner proof removed" ||
    fail G-HOT-CORNER-FULLSCREEN "corner proof window did not unmap"
pass G-HOT-CORNER-FULLSCREEN "genuine fullscreen blocks corner opening, Super remains available, and unfullscreen restores it"
pass G-PANEL-FULLSCREEN "the top bar hides over a genuine fullscreen window, shows in its overview, and returns on unfullscreen"

# Occlusion culling (#503): an opaque fullscreen window hides the windows
# beneath it, so the compositor skips drawing them (frame_cost, published
# per output for the last drawn frame). Unfullscreened, the top window's
# client shadow and rounded corners are translucent, so the window under
# it is drawn again.
occlusion_requests="$ARTIFACTS/occlusion-requests.json"
rm -f "$occlusion_requests" "$occlusion_requests.ack"
occlusion_count="$(jq '.windows | length' "$CSTATE")"
WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Occlusion Below" '#204080' >"$ARTIFACTS/occlusion-below.log" 2>&1 &
OCCLUSION_PIDS="$!"
cstate '.windows | any(.app_id == "tuna-test-occlusion below")' "occlusion lower window mapped" ||
    fail G-OCCLUSION-CULL "lower proof window did not map"
below_id="$(jq '.windows[] | select(.app_id == "tuna-test-occlusion below") | .id' "$CSTATE")"
cstate "[.frame_cost[] | .drawn_windows[]] | index($below_id) != null" "lower window drawn" ||
    fail G-OCCLUSION-CULL "frame_cost did not report the visible lower window as drawn"
WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_REQUESTS="$occlusion_requests" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Occlusion Above" '#408020' >"$ARTIFACTS/occlusion-above.log" 2>&1 &
OCCLUSION_PIDS="$OCCLUSION_PIDS $!"
cstate '.windows | any(.app_id == "tuna-test-occlusion above")' "occlusion upper window mapped" ||
    fail G-OCCLUSION-CULL "upper proof window did not map"
above_id="$(jq '.windows[] | select(.app_id == "tuna-test-occlusion above") | .id' "$CSTATE")"
printf '{"generation":1,"request":"fullscreen"}\n' >"$occlusion_requests"
cstate ".focused == $above_id and .focused_rect == [0, 0, $WIDTH, $HEIGHT]" "occlusion upper fullscreen" ||
    fail G-OCCLUSION-CULL "upper proof window did not fullscreen"
# The lower proof window sits wholly under the opaque fullscreen window.
cstate "([.frame_cost[] | .culled_windows[]] | index($below_id) != null) and ([.frame_cost[] | .drawn_windows[]] | index($above_id) != null)" "lower window culled" ||
    fail G-OCCLUSION-CULL "the window under an opaque fullscreen window was still drawn"
cstate ".throttled_windows | index($below_id) != null and index($above_id) == null" "lower window frame callbacks throttled" ||
    fail G-OCCLUSION-CULL "the hidden window kept full-rate frame callbacks"
snapshot_state "$CSTATE" "$ARTIFACTS/occlusion-fullscreen.json"
scrot "$ARTIFACTS/occlusion-fullscreen.png" >/dev/null
printf '{"generation":2,"request":"unfullscreen"}\n' >"$occlusion_requests"
cstate ".focused == $above_id and .focused_rect != [0, 0, $WIDTH, $HEIGHT]" "occlusion upper restored" ||
    fail G-OCCLUSION-CULL "upper proof window did not unfullscreen"
cstate "([.frame_cost[] | .drawn_windows[]] | index($below_id) != null) and ([.frame_cost[] | .culled_windows[]] | index($below_id) == null)" "lower window drawn again" ||
    fail G-OCCLUSION-CULL "the lower window stayed culled under a translucent-edged window"
cstate ".throttled_windows | index($below_id) == null" "lower window frame callbacks restored" ||
    fail G-OCCLUSION-CULL "the shown window stayed throttled"
snapshot_state "$CSTATE" "$ARTIFACTS/occlusion-restored.json"
# shellcheck disable=SC2086
kill $OCCLUSION_PIDS 2>/dev/null || true
OCCLUSION_PIDS=""
cstate ".windows | length == $occlusion_count" "occlusion proof windows removed" ||
    fail G-OCCLUSION-CULL "occlusion proof windows did not unmap"
pass G-OCCLUSION-CULL "an opaque fullscreen window culls and throttles the windows beneath it; translucent edges do not"
tuna_gsettings_set org.gnome.desktop.peripherals.keyboard repeat-interval 30
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us')]"
cstate '.keyboard.layouts == ["English (US)"]' "one source" ||
    fail G-SETTINGS-INPUT "the keymap did not return to us"
pass G-SETTINGS-INPUT "input sources, Super+Space, key repeat and the hot corner follow GNOME"

# GNOME's per-class pointer device keys (#343) reach the compositor's
# settings live. The nested session has no libinput devices; V-POINTER-LIVE
# proves applied device state on the native VM's mouse.
set_pointer_keys() {
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad send-events disabled-on-external-mouse
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad click-method areas
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad edge-scrolling-enabled true
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad two-finger-scrolling-enabled false
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad tap-and-drag false
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad tap-and-drag-lock true
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad tap-button-map lmr
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad middle-click-emulation true
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad accel-profile flat
    tuna_gsettings_set org.gnome.desktop.peripherals.mouse middle-click-emulation true
    tuna_gsettings_set org.gnome.desktop.peripherals.trackball accel-profile adaptive
    tuna_gsettings_set org.gnome.desktop.peripherals.trackball middle-click-emulation true
    tuna_gsettings_set org.gnome.desktop.peripherals.trackball scroll-wheel-emulation-button 8
    tuna_gsettings_set org.gnome.desktop.peripherals.trackball scroll-wheel-emulation-button-lock true
    tuna_gsettings_set org.gnome.desktop.peripherals.pointingstick speed -0.5
    tuna_gsettings_set org.gnome.desktop.peripherals.pointingstick accel-profile flat
    tuna_gsettings_set org.gnome.desktop.peripherals.pointingstick scroll-method none
}
reset_pointer_keys() {
    for key in send-events click-method edge-scrolling-enabled two-finger-scrolling-enabled \
        tap-and-drag tap-and-drag-lock tap-button-map middle-click-emulation accel-profile; do
        tuna_gsettings_reset org.gnome.desktop.peripherals.touchpad "$key"
    done
    # shellcheck disable=SC2086 # the optional key list splits on purpose
    for key in middle-click-emulation $pointer_mouse_wheel_keys; do
        tuna_gsettings_reset org.gnome.desktop.peripherals.mouse "$key"
    done
    for key in accel-profile middle-click-emulation scroll-wheel-emulation-button \
        scroll-wheel-emulation-button-lock; do
        tuna_gsettings_reset org.gnome.desktop.peripherals.trackball "$key"
    done
    for key in speed accel-profile scroll-method; do
        tuna_gsettings_reset org.gnome.desktop.peripherals.pointingstick "$key"
    done
}
# The mouse schema gained scroll-wheel emulation in gsettings-desktop-schemas
# 51; older hosts lack the keys, and the shell then keeps GNOME's default.
pointer_mouse_wheel_keys=""
pointer_mouse_wheel='{"button":0,"lock":false}'
pointer_wheel_note="host mouse schema predates scroll-wheel emulation"
if gsettings list-keys org.gnome.desktop.peripherals.mouse | grep -qx scroll-wheel-emulation-button; then
    pointer_mouse_wheel_keys="scroll-wheel-emulation-button scroll-wheel-emulation-button-lock"
    pointer_mouse_wheel='{"button":2,"lock":true}'
    pointer_wheel_note="mouse scroll-wheel emulation included"
fi
# custom-accel-config (all four schemas) and the touchpad
# disable-while-typing-timeout (gsettings-desktop-schemas 51) likewise.
# The pointing stick's curve is written with integers: Mutter 51 finds no
# `d`/`ad` entries there, so the shell sends an empty curve that the
# compositor replaces with Mutter's fallback.
pointer_default_curves='{"mouse": {"step": 1, "speeds": [0, 1]}, "touchpad": {"step": 1, "speeds": [0, 1]},
    "trackball": {"step": 1, "speeds": [0, 1]}, "pointing_stick": {"step": 1, "speeds": [0, 1]}}'
pointer_curves=$pointer_default_curves
pointer_custom_schemas=""
for schema in mouse touchpad trackball pointingstick; do
    if gsettings list-keys "org.gnome.desktop.peripherals.$schema" | grep -qx custom-accel-config; then
        pointer_custom_schemas="$pointer_custom_schemas $schema"
    fi
done
if [ "$pointer_custom_schemas" = " mouse touchpad trackball pointingstick" ]; then
    tuna_gsettings_set org.gnome.desktop.peripherals.mouse custom-accel-config \
        "{'pointer-step': <0.5>, 'pointer-speeds': <@ad [0.0, 1.0, 2.5]>}"
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad custom-accel-config \
        "{'pointer-step': <2.0>, 'pointer-speeds': <@ad [0.0, 4.0]>}"
    tuna_gsettings_set org.gnome.desktop.peripherals.trackball custom-accel-config \
        "{'pointer-step': <0.25>, 'pointer-speeds': <@ad [0.0, 0.5, 1.0]>}"
    tuna_gsettings_set org.gnome.desktop.peripherals.pointingstick custom-accel-config \
        "{'pointer-step': <1>, 'pointer-speeds': <[0, 1]>}"
    pointer_curves='{"mouse": {"step": 0.5, "speeds": [0, 1, 2.5]}, "touchpad": {"step": 2, "speeds": [0, 4]},
        "trackball": {"step": 0.25, "speeds": [0, 0.5, 1]}, "pointing_stick": {"step": 0, "speeds": []}}'
    pointer_wheel_note="$pointer_wheel_note; custom acceleration curves included"
else
    pointer_custom_schemas=""
    pointer_wheel_note="$pointer_wheel_note; host schemas predate custom-accel-config"
fi
pointer_dwt_timeout=500
if gsettings list-keys org.gnome.desktop.peripherals.touchpad | grep -qx disable-while-typing-timeout; then
    tuna_gsettings_set org.gnome.desktop.peripherals.touchpad disable-while-typing-timeout 1500
    pointer_dwt_timeout=1500
    pointer_wheel_note="$pointer_wheel_note; disable-while-typing timeout included"
else
    pointer_wheel_note="$pointer_wheel_note; host touchpad schema predates disable-while-typing-timeout"
fi
set_pointer_keys
if [ -n "$pointer_mouse_wheel_keys" ]; then
    tuna_gsettings_set org.gnome.desktop.peripherals.mouse scroll-wheel-emulation-button 2
    tuna_gsettings_set org.gnome.desktop.peripherals.mouse scroll-wheel-emulation-button-lock true
fi
cstate ".pointer_device_settings == {
    \"mouse_accel_profile\": \"Default\",
    \"touchpad\": {\"send_events\": \"DisabledOnExternalMouse\", \"click_method\": \"Areas\",
        \"edge_scrolling\": true, \"two_finger_scrolling\": false, \"tap_and_drag\": false,
        \"tap_and_drag_lock\": true, \"tap_button_map\": \"Lmr\",
        \"middle_click_emulation\": true, \"accel_profile\": \"Flat\"},
    \"mouse\": {\"middle_click_emulation\": true, \"scroll_wheel_emulation\": $pointer_mouse_wheel},
    \"trackball\": {\"accel_profile\": \"Adaptive\", \"middle_click_emulation\": true,
        \"scroll_wheel_emulation\": {\"button\": 8, \"lock\": true}},
    \"pointing_stick\": {\"speed_milli\": -500, \"accel_profile\": \"Flat\", \"scroll_method\": \"None\"},
    \"custom_accel\": $pointer_curves,
    \"disable_while_typing_timeout_ms\": $pointer_dwt_timeout}" \
    "pointer device keys applied" ||
    fail G-SETTINGS-POINTER "GNOME's touchpad, mouse, trackball and pointing-stick keys did not reach the compositor"
snapshot_state "$CSTATE" "$ARTIFACTS/pointer-device-settings.json"
reset_pointer_keys
for schema in $pointer_custom_schemas; do
    tuna_gsettings_reset "org.gnome.desktop.peripherals.$schema" custom-accel-config
done
if [ "$pointer_dwt_timeout" != 500 ]; then
    tuna_gsettings_reset org.gnome.desktop.peripherals.touchpad disable-while-typing-timeout
fi
cstate ".pointer_device_settings == {
    \"mouse_accel_profile\": \"Default\",
    \"touchpad\": {\"send_events\": \"Enabled\", \"click_method\": \"Fingers\",
        \"edge_scrolling\": false, \"two_finger_scrolling\": true, \"tap_and_drag\": true,
        \"tap_and_drag_lock\": false, \"tap_button_map\": \"Default\",
        \"middle_click_emulation\": false, \"accel_profile\": \"Default\"},
    \"mouse\": {\"middle_click_emulation\": false, \"scroll_wheel_emulation\": {\"button\": 0, \"lock\": false}},
    \"trackball\": {\"accel_profile\": \"Default\", \"middle_click_emulation\": false,
        \"scroll_wheel_emulation\": {\"button\": 0, \"lock\": false}},
    \"pointing_stick\": {\"speed_milli\": 0, \"accel_profile\": \"Default\", \"scroll_method\": \"Default\"},
    \"custom_accel\": $pointer_default_curves,
    \"disable_while_typing_timeout_ms\": 500}" \
    "pointer device keys reset" ||
    fail G-SETTINGS-POINTER "resetting the pointer device keys did not restore GNOME 51 defaults"
pass G-SETTINGS-POINTER "touchpad, mouse, trackball and pointing-stick keys reach the compositor live and reset to GNOME 51 defaults; $pointer_wheel_note"

# GNOME's keyboard accessibility aids (#350). Real key events from the
# host X server pass through the compositor's input pipeline into a
# recording GTK client; each aid is first shown absent (negative control),
# then switched on through GNOME's own settings and exercised.
"$PY" "$ROOT/scripts/lib/tuna-a11y-input-keyvals-tests.py" >"$ARTIFACTS/a11y-keyvals-classifier.log" 2>&1 ||
    fail G-A11Y-KEYMAP "the GTK recorder character classifier failed its negative controls"
A11Y_KBD=org.gnome.desktop.a11y.keyboard
A11Y_KEYS="$ARTIFACTS/a11y-input.json"
rm -f "$A11Y_KEYS"
gsettings reset-recursively "$A11Y_KBD"
WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-a11y-input-window.py" "$A11Y_KEYS" >"$ARTIFACTS/a11y-input.log" 2>&1 &
A11Y_INPUT_PID=$!
cstate '.focused_app_id == "org.tuna.A11yInputProof"' "a11y recorder focused" ||
    fail G-A11Y-STICKY "the recording GTK window did not map focused"
[ -s "$A11Y_KEYS" ] || sleep 1
# Wait for the recorder to satisfy a jq expression.
a11y_wait() {
    end=$(($(date +%s) + ${3:-10}))
    while [ "$(date +%s)" -le "$end" ]; do
        [ -s "$A11Y_KEYS" ] && jq -e "$1" "$A11Y_KEYS" >/dev/null 2>&1 && return 0
        sleep 0.2
    done
    echo "tuna-gtk-shell-proof: a11y recorder ($2) was:" >&2
    cat "$A11Y_KEYS" >&2 2>/dev/null || true
    return 1
}
# Printable presses as classified by the real GTK recorder through GDK
# Unicode conversion (ISO_Level3_Shift is below 0xff00), since mark $1, as
# "keyval:shift" strings.
a11y_typed() {
    echo "[.presses[$1:][] | select(.printable) | \"\\(.keyval):\\(.shift)\"]"
}
a11y_mark() { jq '.presses | length' "$A11Y_KEYS"; }

# Sticky Keys. Without the aid a tapped Shift is spent at once.
mark="$(a11y_mark)"
xdotool key Shift_L
xdotool key a
a11y_wait "$(a11y_typed "$mark") == [\"97:false\"]" "plain shift tap" ||
    fail G-A11Y-STICKY "without Sticky Keys a Shift tap should not change the next key"
tuna_gsettings_set "$A11Y_KBD" stickykeys-enable true
cstate '.input_aids.sticky' "sticky on" || fail G-A11Y-STICKY "stickykeys-enable did not reach the compositor"
mark="$(a11y_mark)"
xdotool key Shift_L
cstate '.input_aids.latched == ["shift"]' "shift latched" || fail G-A11Y-STICKY "a Shift tap did not latch"
xdotool key a
xdotool key b
a11y_wait "$(a11y_typed "$mark") == [\"65:true\",\"98:false\"]" "latched shift" ||
    fail G-A11Y-STICKY "the latched Shift did not apply to exactly one key"
cstate '.input_aids.latched == [] and .seat_pressed_key_count == 0' "latch spent" ||
    fail G-A11Y-STICKY "the latched Shift was not released after one key"
# A live semantic keymap replacement must release the old modifier under
# the old map; unrelated repeat updates must preserve a pending latch.
a11y_xkb_options="$(gsettings get org.gnome.desktop.input-sources xkb-options)"
xdotool key Control_L
cstate '.input_aids.latched == ["control"]' "control before repeat update" ||
    fail G-A11Y-KEYMAP "the old map did not latch Control"
tuna_gsettings_set org.gnome.desktop.peripherals.keyboard repeat-interval 60
cstate '.keyboard.repeat_rate == 16 and .input_aids.latched == ["control"]' "repeat without map reset" ||
    fail G-A11Y-KEYMAP "an unrelated repeat change discarded the Control latch"
tuna_gsettings_set org.gnome.desktop.input-sources xkb-options "['ctrl:swapcaps']"
cstate '.input_aids.latched == [] and .seat_pressed_key_count == 0' "old-map holds released" ||
    fail G-A11Y-KEYMAP "a keymap replacement retained old modifier state"
mark="$(a11y_mark)"
xdotool key a
a11y_wait "[.presses[$mark:][] | select(.printable) | {keyval,ctrl}] == [{\"keyval\":97,\"ctrl\":false}]" "no old-map control" ||
    fail G-A11Y-KEYMAP "the old Control latch affected the first new-map key"
xdotool key Caps_Lock
cstate '.input_aids.latched == ["control"]' "remapped Caps is Control" ||
    fail G-A11Y-KEYMAP "the configured Caps-to-Control role did not latch"
mark="$(a11y_mark)"
xdotool key a
a11y_wait "[.presses[$mark:][] | select(.printable) | {keyval,ctrl}] == [{\"keyval\":97,\"ctrl\":true}]" "real remapped control chord" ||
    fail G-A11Y-KEYMAP "the remapped physical Caps key did not control the real GTK key"
cstate '.input_aids.latched == [] and .seat_pressed_key_count == 0' "remapped latch spent" ||
    fail G-A11Y-KEYMAP "the remapped Control latch did not release"
# Balance the host Caps Lock toggle while the guest still maps it to Control.
xdotool key Caps_Lock
cstate '.input_aids.latched == ["control"]' "remapped control before restore" ||
    fail G-A11Y-KEYMAP "the remapped role did not remain live before restoration"
tuna_gsettings_set org.gnome.desktop.input-sources xkb-options "$a11y_xkb_options"
cstate '.input_aids.latched == [] and .seat_pressed_key_count == 0' "map restoration clears holds" ||
    fail G-A11Y-KEYMAP "restoring the original map retained a remapped Control hold"
tuna_gsettings_set org.gnome.desktop.peripherals.keyboard repeat-interval 50
cstate '.keyboard.repeat_rate == 20' "repeat restored" ||
    fail G-A11Y-KEYMAP "repeat preferences did not restore"
cp "$A11Y_KEYS" "$ARTIFACTS/a11y-keymap.json"
pass G-A11Y-KEYMAP "repeat changes preserve a latch; semantic keymap replacement clears it; remapped physical Caps produces a real Control chord"
# The private Xvfb/evdev input fixture uses X keycode108 for physical
# RightAlt (evdev100). xdotool's Alt_R keysym lookup sends an additional
# Alt_L64 on this host map, so tap the physical key through XTEST. Keep
# exact guest latch assertions: US RightAlt is Alt, German RightAlt is
# Level3. No host modifier clearing/filtering is performed.
"$PY" "$ROOT/scripts/lib/xkeycode-tap-tests.py" >"$ARTIFACTS/a11y-physical-tap-tests.log" 2>&1 ||
    fail G-A11Y-KEYMAP "physical key driver negative controls failed"
a11y_right_alt_tap() {
    "$PY" "$ROOT/scripts/lib/xkeycode-tap.py" "$DISPLAY" --keycode 108 ||
        fail G-A11Y-KEYMAP "physical RightAlt XTEST tap failed"
}
"$PY" "$ROOT/scripts/lib/xkeysym-levels.py" "$DISPLAY" ffea fe03 >"$ARTIFACTS/a11y-host-rightalt-levels.log" 2>&1 ||
    fail G-A11Y-KEYMAP "could not record the host RightAlt/Level3 keymap"
snapshot_state "$CSTATE" "$ARTIFACTS/a11y-keymap-before-rightalt.json"
mark="$(a11y_mark)"
a11y_right_alt_tap
cstate '.input_aids.latched == ["alt"]' "US physical RightAlt is Alt" ||
    fail G-A11Y-KEYMAP "US physical RightAlt did not latch only Alt"
xdotool key a
a11y_wait "[.presses[$mark:][] | select(.printable) | {keyval,alt}] == [{\"keyval\":97,\"alt\":true}]" "US RightAlt actual chord" ||
    fail G-A11Y-KEYMAP "US RightAlt was not delivered as a real Alt chord"
cstate '.input_aids.latched == [] and .seat_pressed_key_count == 0' "US RightAlt spent" ||
    fail G-A11Y-KEYMAP "US RightAlt remained held after its chord"
# Actual German Level3 selector: an AltGr tap must affect exactly one
# subsequent real client key, and be inert with Sticky Keys disabled.
a11y_sources="$(gsettings get org.gnome.desktop.input-sources sources)"
tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'de')]"
cstate '.keyboard.layouts == ["German"] and .input_aids.latched == [] and .seat_pressed_key_count == 0' "German map resets holds" ||
    fail G-A11Y-KEYMAP "German layout replacement did not clear held modifiers"
tuna_gsettings_set "$A11Y_KBD" stickykeys-enable false
cstate '(.input_aids.sticky | not)' "German sticky off" || fail G-A11Y-KEYMAP "Sticky Keys off did not apply"
snapshot_state "$CSTATE" "$ARTIFACTS/a11y-keymap-german-sticky-off.json"
mark="$(a11y_mark)"
a11y_right_alt_tap
xdotool key q
a11y_wait "[.presses[$mark:][] | select(.printable) | {keyval,alt}] == [{\"keyval\":113,\"alt\":false}]" "plain German AltGr tap" ||
    fail G-A11Y-KEYMAP "without Sticky Keys an AltGr tap changed the next q"
tuna_gsettings_set "$A11Y_KBD" stickykeys-enable true
cstate '.input_aids.sticky and (.input_aids.shortcuts | not)' "German sticky without shortcuts" ||
    fail G-A11Y-KEYMAP "Sticky Keys must operate independently of shortcut enable"
mark="$(a11y_mark)"
a11y_right_alt_tap
cstate '.input_aids.latched == ["level3"]' "German Level3 latched" ||
    fail G-A11Y-KEYMAP "the configured German AltGr selector did not latch Level3"
snapshot_state "$CSTATE" "$ARTIFACTS/a11y-keymap-german-level3-latched.json"
xdotool key q q
a11y_wait "[.presses[$mark:][] | select(.printable) | {keyval,alt}] == [{\"keyval\":64,\"alt\":false},{\"keyval\":113,\"alt\":false}]" "German Level3 spent once" ||
    fail G-A11Y-KEYMAP "the real German client did not receive @ then plain q"
cstate '.input_aids.latched == [] and .seat_pressed_key_count == 0' "German latch released" ||
    fail G-A11Y-KEYMAP "German Level3 retained a synthetic hold"
a11y_right_alt_tap
cstate '.input_aids.latched == ["level3"]' "German pending latch before restore" ||
    fail G-A11Y-KEYMAP "German Level3 second latch was missing"
tuna_gsettings_set org.gnome.desktop.input-sources sources "$a11y_sources"
cstate '.keyboard.layouts != ["German"] and .input_aids.latched == [] and .seat_pressed_key_count == 0' "restore map clears German hold" ||
    fail G-A11Y-KEYMAP "restoring original source retained the Level3 hold"
cp "$A11Y_KEYS" "$ARTIFACTS/a11y-keymap-level3.json"
# Two taps lock, a third releases.
mark="$(a11y_mark)"
xdotool key Shift_L
xdotool key Shift_L
cstate '.input_aids.locked == ["shift"]' "shift locked" || fail G-A11Y-STICKY "a second Shift tap did not lock"
xdotool key a
xdotool key b
xdotool key Shift_L
cstate '.input_aids.locked == []' "shift unlocked" || fail G-A11Y-STICKY "a third Shift tap did not unlock"
xdotool key c
a11y_wait "$(a11y_typed "$mark") == [\"65:true\",\"66:true\",\"99:false\"]" "locked shift" ||
    fail G-A11Y-STICKY "the locked Shift did not hold across keys and release on the third tap"
cp "$A11Y_KEYS" "$ARTIFACTS/a11y-sticky.json"
# stickykeys-two-key-off: two modifiers at once switch the aid off, the
# shell saves it and shows GNOME's confirmation; Enter keeps it off.
tuna_gsettings_set "$A11Y_KBD" stickykeys-two-key-off true
sleep 0.5
xdotool keydown Control_L keydown Alt_L
xdotool keyup Alt_L keyup Control_L
cstate '(.input_aids.sticky | not) and any(.layers[]; .namespace == "tuna-kbd-a11y")' "two keys off" ||
    fail G-A11Y-STICKY "two modifiers at once did not switch Sticky Keys off and confirm"
[ "$(gsettings get "$A11Y_KBD" stickykeys-enable)" = false ] ||
    fail G-A11Y-STICKY "the shell did not save stickykeys-enable false"
scrot "$ARTIFACTS/a11y-sticky-off-dialog.png" >/dev/null
xdotool key Return
cstate 'all(.layers[]; .namespace != "tuna-kbd-a11y")' "dialog closed" ||
    fail G-A11Y-STICKY "Leave Off did not close the confirmation"
[ "$(gsettings get "$A11Y_KBD" stickykeys-enable)" = false ] ||
    fail G-A11Y-STICKY "Leave Off did not keep Sticky Keys off"
pass G-A11Y-STICKY "a tapped Shift latches for one key, two taps lock, and two modifiers at once switch the aid off with GNOME's confirmation"

# Keyboard shortcuts (enable): Shift five times switches Sticky Keys on.
tuna_gsettings_set "$A11Y_KBD" enable true
tuna_gsettings_set "$A11Y_KBD" togglekeys-enable true
cstate '.input_aids.shortcuts' "shortcuts on" || fail G-A11Y-SHORTCUTS "enable did not reach the compositor"
for _ in 1 2 3 4 5; do xdotool key Shift_L; sleep 0.1; done
cstate '.input_aids.sticky and any(.layers[]; .namespace == "tuna-kbd-a11y")' "shift five times" ||
    fail G-A11Y-SHORTCUTS "Shift pressed five times did not switch Sticky Keys on"
scrot "$ARTIFACTS/a11y-sticky-on-dialog.png" >/dev/null
[ "$(gsettings get "$A11Y_KBD" stickykeys-enable)" = true ] ||
    fail G-A11Y-SHORTCUTS "the shell did not save stickykeys-enable true"
xdotool key Return
cstate 'all(.layers[]; .namespace != "tuna-kbd-a11y")' "leave on" ||
    fail G-A11Y-SHORTCUTS "Leave On did not close the confirmation"
tuna_gsettings_set "$A11Y_KBD" stickykeys-enable false
cstate '(.input_aids.sticky | not)' "sticky off" || fail G-A11Y-SHORTCUTS "stickykeys-enable false did not apply"
# Toggle Keys follows actual XKB LED transitions (twice restores Caps).
cstate '.input_aids.toggle_beep' "toggle preference live" || fail G-A11Y-SHORTCUTS "Toggle Keys preference did not apply"
bells="$(jq '.input_aids.bells' "$CSTATE")"
xdotool key Caps_Lock Caps_Lock Num_Lock Num_Lock
cstate ".input_aids.bells == $((bells + 4))" "toggle beeps" ||
    fail G-A11Y-SHORTCUTS "Toggle Keys did not ring once per actual Caps/Num LED change"
# The compositor saves each Num Lock change (remember-numlock-state)
# through the gsettings CLI, which rewrites the whole keyfile it loaded:
# a setting written before that save settles is undone.
cstate '.keyboard.num_lock == false and .keyboard.numlock_saving == false' "Num Lock save settled" ||
    fail G-A11Y-SHORTCUTS "the compositor's numlock-state save did not settle"
# The setting must be live before measuring. No bell for Caps remapped
# to Control: its keysym/physical location does not change actual LEDs.
cstate '.input_aids.toggle_beep' "toggle preference live" || fail G-A11Y-SHORTCUTS "Toggle Keys preference did not apply"
keymap_generation="$(jq '.keyboard.keymap_generation' "$CSTATE")"
tuna_gsettings_set org.gnome.desktop.input-sources xkb-options "['ctrl:swapcaps']"
tuna_gsettings_set "$A11Y_KBD" stickykeys-enable true
cstate ".keyboard.keymap_generation > $keymap_generation" "toggle Caps-to-Control map" ||
    fail G-A11Y-SHORTCUTS "the Caps-to-Control keymap did not load"
cstate '.input_aids.sticky' "toggle map barrier sticky on" || fail G-A11Y-SHORTCUTS "Sticky Keys on did not apply"
xdotool key Caps_Lock Caps_Lock
cstate '.input_aids.locked == ["control"]' "toggle actual remapped role" || fail G-A11Y-SHORTCUTS "the actual Caps-to-Control keymap was not applied"
tuna_gsettings_set "$A11Y_KBD" stickykeys-enable false
cstate '(.input_aids.sticky | not)' "toggle remap sticky off" || fail G-A11Y-SHORTCUTS "Sticky Keys off did not apply"
bells="$(jq '.input_aids.bells' "$CSTATE")"
mark="$(a11y_mark)"
xdotool key Caps_Lock Caps_Lock a
a11y_wait "[.presses[$mark:][] | select(.printable) | .keyval] == [97]" "remapped no-LED client barrier" || fail G-A11Y-SHORTCUTS "remapped key sequence did not reach client"
cstate ".input_aids.bells == $bells" "no LED change no bell" || fail G-A11Y-SHORTCUTS "a Caps-to-Control press rang without a LED transition"
tuna_gsettings_set "$A11Y_KBD" stickykeys-enable true
cstate '.input_aids.sticky' "toggle restore barrier sticky on" || fail G-A11Y-SHORTCUTS "Sticky Keys on did not apply"
xdotool key Caps_Lock Caps_Lock
cstate '.input_aids.locked == ["control"]' "toggle pending remapped latch" || fail G-A11Y-SHORTCUTS "the remapped Control barrier was missing"
tuna_gsettings_set org.gnome.desktop.input-sources xkb-options "$a11y_xkb_options"
cstate '.input_aids.latched == [] and .input_aids.locked == [] and .seat_pressed_key_count == 0' "toggle original map restored" || fail G-A11Y-SHORTCUTS "toggle map restoration retained holds"
tuna_gsettings_set "$A11Y_KBD" stickykeys-enable false
cstate '(.input_aids.sticky | not)' "toggle restore sticky off" || fail G-A11Y-SHORTCUTS "Sticky Keys off did not apply"
tuna_gsettings_set "$A11Y_KBD" togglekeys-enable false
cstate '(.input_aids.toggle_beep | not)' "toggle preference off" || fail G-A11Y-SHORTCUTS "Toggle Keys off did not apply"
bells="$(jq '.input_aids.bells' "$CSTATE")"
mark="$(a11y_mark)"
xdotool key Caps_Lock Caps_Lock a
a11y_wait "[.presses[$mark:][] | select(.printable) | .keyval] == [97]" "toggle off client barrier" || fail G-A11Y-SHORTCUTS "Toggle Keys off sequence did not reach client"
cstate ".input_aids.bells == $bells" "toggle disabled no bell" || fail G-A11Y-SHORTCUTS "disabled Toggle Keys rang for an actual LED transition"
# Shift held eight seconds switches Slow Keys on.
xdotool keydown Shift_L
sleep 9
cstate '.input_aids.slow and any(.layers[]; .namespace == "tuna-kbd-a11y")' "shift held" ||
    { xdotool keyup Shift_L; fail G-A11Y-SHORTCUTS "Shift held eight seconds did not switch Slow Keys on"; }
xdotool keyup Shift_L
[ "$(gsettings get "$A11Y_KBD" slowkeys-enable)" = true ] ||
    fail G-A11Y-SHORTCUTS "the shell did not save slowkeys-enable true"
# Slow Keys now apply: Turn Off needs Escape held past the delay.
xdotool keydown Escape
sleep 0.8
xdotool keyup Escape
cstate '(.input_aids.slow | not) and all(.layers[]; .namespace != "tuna-kbd-a11y")' "turn off" ||
    fail G-A11Y-SHORTCUTS "Turn Off did not switch Slow Keys back off"
tuna_gsettings_set "$A11Y_KBD" enable false
tuna_gsettings_set "$A11Y_KBD" togglekeys-enable false
pass G-A11Y-SHORTCUTS "Shift five times and Shift held eight seconds switch Sticky and Slow Keys with GNOME's confirmation; Toggle Keys beep"

# Slow Keys: a quick tap is dropped, a held key arrives once.
tuna_gsettings_set "$A11Y_KBD" slowkeys-delay 600
tuna_gsettings_set "$A11Y_KBD" slowkeys-enable true
cstate '.input_aids.slow' "slow on" || fail G-A11Y-SLOW "slowkeys-enable did not reach the compositor"
mark="$(a11y_mark)"
rejected="$(jq '.input_aids.slow_rejected' "$CSTATE")"
xdotool key a
cstate ".input_aids.slow_rejected == $((rejected + 1))" "tap rejected" ||
    fail G-A11Y-SLOW "a tap shorter than the delay was not rejected"
xdotool keydown b
sleep 1
xdotool keyup b
a11y_wait "$(a11y_typed "$mark") == [\"98:false\"]" "held key" ||
    fail G-A11Y-SLOW "Slow Keys did not deliver only the key held past the delay"
tuna_gsettings_set "$A11Y_KBD" slowkeys-enable false
cstate '(.input_aids.slow | not)' "slow off" || fail G-A11Y-SLOW "slowkeys-enable false did not apply"
mark="$(a11y_mark)"
xdotool key a
a11y_wait "$(a11y_typed "$mark") == [\"97:false\"]" "slow off" ||
    fail G-A11Y-SLOW "a tap was not delivered with Slow Keys off"
pass G-A11Y-SLOW "Slow Keys drop a tap shorter than slowkeys-delay and deliver a held key once"

# Bounce Keys: a key pressed again within the delay is ignored.
mark="$(a11y_mark)"
xdotool key a
sleep 0.1
xdotool key a
a11y_wait "$(a11y_typed "$mark") == [\"97:false\",\"97:false\"]" "no bounce" ||
    fail G-A11Y-BOUNCE "without Bounce Keys both presses should arrive"
tuna_gsettings_set "$A11Y_KBD" bouncekeys-delay 700
tuna_gsettings_set "$A11Y_KBD" bouncekeys-enable true
cstate '.input_aids.bounce' "bounce on" || fail G-A11Y-BOUNCE "bouncekeys-enable did not reach the compositor"
mark="$(a11y_mark)"
xdotool key a
sleep 0.1
xdotool key a
sleep 1
xdotool key a
a11y_wait "$(a11y_typed "$mark") == [\"97:false\",\"97:false\"]" "bounce" ||
    fail G-A11Y-BOUNCE "the quick repeat was not dropped, or the later press was"
cstate '.input_aids.bounce_rejected >= 1' "bounce counted" || fail G-A11Y-BOUNCE "no bounce was rejected"
tuna_gsettings_set "$A11Y_KBD" bouncekeys-enable false
pass G-A11Y-BOUNCE "a repeat within bouncekeys-delay is dropped; a later press arrives"

# Mouse Keys: the keypad moves the pointer and clicks.
a11y_rect="$(jq -c '.focused_rect' "$CSTATE")"
a11y_cx="$(echo "$a11y_rect" | jq '.[0] + (.[2] / 2 | floor)')"
a11y_cy="$(echo "$a11y_rect" | jq '.[1] + (.[3] / 2 | floor)')"
xdotool mousemove --window "$WID" "$a11y_cx" "$a11y_cy"
cstate ".pointer_position == [$a11y_cx, $a11y_cy]" "pointer on recorder" ||
    fail G-A11Y-MOUSEKEYS "the pointer did not reach the recording window"
xdotool keydown KP_Right
sleep 0.6
xdotool keyup KP_Right
sleep 0.3
cstate ".pointer_position == [$a11y_cx, $a11y_cy]" "keypad without mouse keys" ||
    fail G-A11Y-MOUSEKEYS "the keypad moved the pointer without Mouse Keys"
tuna_gsettings_set "$A11Y_KBD" mousekeys-max-speed 1000
tuna_gsettings_set "$A11Y_KBD" mousekeys-accel-time 300
tuna_gsettings_set "$A11Y_KBD" mousekeys-init-delay 100
tuna_gsettings_set "$A11Y_KBD" mousekeys-enable true
cstate '.input_aids.mouse' "mouse keys on" || fail G-A11Y-MOUSEKEYS "mousekeys-enable did not reach the compositor"
xdotool keydown KP_Right
sleep 0.8
xdotool keyup KP_Right
# xdotool has sent the release, not waited for the compositor to process it.
# Match the disabled-keypad settling interval before taking the stop baseline.
sleep 0.3
cstate ".pointer_position[0] >= $((a11y_cx + 60)) and .pointer_position[1] == $a11y_cy" "pointer moved right" ||
    fail G-A11Y-MOUSEKEYS "holding keypad 6 did not accelerate the pointer right"
moved="$(jq -c '.pointer_position' "$CSTATE")"
sleep 0.5
cstate ".pointer_position == $moved" "pointer stopped" ||
    fail G-A11Y-MOUSEKEYS "the pointer kept moving after the key was released"
# The host pointer never left the center, so return one pixel aside:
# a move to where it already is sends no motion.
xdotool mousemove --window "$WID" $((a11y_cx + 1)) "$a11y_cy"
cstate ".pointer_position == [$((a11y_cx + 1)), $a11y_cy]" "pointer back on recorder" ||
    fail G-A11Y-MOUSEKEYS "the pointer did not return to the recording window"
buttons="$(jq '.buttons | length' "$A11Y_KEYS")"
xdotool key KP_Begin
a11y_wait "(.buttons | length) == $((buttons + 1)) and .buttons[-1].button == 1" "keypad click" ||
    fail G-A11Y-MOUSEKEYS "keypad 5 did not click the primary button"
xdotool key KP_Subtract KP_Begin
a11y_wait "(.buttons | length) == $((buttons + 2)) and .buttons[-1].button == 3" "keypad secondary" ||
    fail G-A11Y-MOUSEKEYS "keypad - then 5 did not click the secondary button"
cp "$A11Y_KEYS" "$ARTIFACTS/a11y-mousekeys.json"
tuna_gsettings_set "$A11Y_KBD" mousekeys-enable false
cstate '(.input_aids.mouse | not) and .input_aids.mouse_buttons_down == 0' "mouse keys off" ||
    fail G-A11Y-MOUSEKEYS "mousekeys-enable false did not apply"
pass G-A11Y-MOUSEKEYS "keypad 6 accelerates the pointer and stops on release; 5 clicks, - picks the secondary button"

# Pointer aids (org.gnome.desktop.a11y.mouse) on the same recorder: real
# host pointer motion and buttons through the compositor.
A11Y_MOUSE=org.gnome.desktop.a11y.mouse
gsettings reset-recursively "$A11Y_MOUSE"
a11y_buttons() { jq '.buttons | length' "$A11Y_KEYS"; }
# Hover click: without it a resting pointer clicks nothing.
xdotool mousemove --window "$WID" "$a11y_cx" "$a11y_cy"
buttons="$(a11y_buttons)"
sleep 2
[ "$(a11y_buttons)" = "$buttons" ] || fail G-A11Y-DWELL "a resting pointer clicked without hover click"
tuna_gsettings_set "$A11Y_MOUSE" dwell-time 0.8
tuna_gsettings_set "$A11Y_MOUSE" dwell-click-enabled true
cstate '.input_aids.pointer.dwell_click' "dwell on" || fail G-A11Y-DWELL "dwell-click-enabled did not reach the compositor"
xdotool mousemove --window "$WID" $((a11y_cx - 30)) "$a11y_cy"
cstate 'any(.layers[]; .namespace == "tuna-pointer-a11y")' "pie timer" 5 ||
    fail G-A11Y-DWELL "the pie timer did not show while the pointer dwelled"
scrot "$ARTIFACTS/a11y-dwell-pie.png" >/dev/null
a11y_wait "(.buttons | length) == $((buttons + 1)) and .buttons[-1].button == 1" "dwell click" ||
    fail G-A11Y-DWELL "resting the pointer did not make one primary click"
sleep 2
[ "$(a11y_buttons)" = "$((buttons + 1))" ] || fail G-A11Y-DWELL "a still pointer clicked more than once"
cstate 'all(.layers[]; .namespace != "tuna-pointer-a11y")' "pie gone" ||
    fail G-A11Y-DWELL "the pie timer stayed after the click"
# Gesture mode: after the dwell, moving right picks GNOME's default
# secondary click, made back where the pointer dwelled.
tuna_gsettings_set "$A11Y_MOUSE" dwell-mode gesture
cstate '.input_aids.pointer.dwell_gesture' "gesture mode" || fail G-A11Y-DWELL "dwell-mode gesture did not apply"
# Long enough to see the crosshair and still move within the gesture.
tuna_gsettings_set "$A11Y_MOUSE" dwell-time 2.0
cstate '.input_aids.pointer.dwell_ms == 2000' "gesture dwell time" ||
    fail G-A11Y-DWELL "dwell-time did not reach the compositor"
cstate '.cursor.source != "gesture"' "no crosshair yet" ||
    fail G-A11Y-DWELL "the crosshair showed before a gesture began"
gesture_x=$((a11y_cx - 80))
xdotool mousemove --window "$WID" "$gesture_x" "$a11y_cy"
cstate '.input_aids.pointer.gesture and .cursor.name == "crosshair" and .cursor.source == "gesture"' "gesture open" 8 ||
    fail G-A11Y-DWELL "the dwell did not open the direction gesture under GNOME's crosshair"
xdotool mousemove --window "$WID" $((gesture_x + 40)) "$a11y_cy"
a11y_wait "(.buttons | length) == $((buttons + 2)) and .buttons[-1].button == 3" "gesture secondary" ||
    fail G-A11Y-DWELL "moving right after the dwell did not make a secondary click"
cstate ".pointer_position == [$gesture_x, $a11y_cy]" "click where it dwelled" ||
    fail G-A11Y-DWELL "the gesture click was not made where the pointer dwelled"
cstate '(.input_aids.pointer.gesture | not) and .cursor.source != "gesture"' "crosshair gone" ||
    fail G-A11Y-DWELL "the crosshair stayed after the gesture"
cp "$A11Y_KEYS" "$ARTIFACTS/a11y-dwell.json"
tuna_gsettings_set "$A11Y_MOUSE" dwell-click-enabled false
cstate '(.input_aids.pointer.dwell_click | not)' "dwell off" || fail G-A11Y-DWELL "dwell-click-enabled false did not apply"
pass G-A11Y-DWELL "a resting pointer clicks once after dwell-time with GNOME's pie timer; a gesture picks the click by direction under GNOME's crosshair"

# The click-type chooser: real clicks open it in the top bar and pick
# Secondary Click, the next dwell makes that click, and the one after is a
# single click again (the choice is one-shot, as in GNOME).
# The pointer rests on the button, then on the row, while the tree is
# read: a dwell there would click them again. A minute's dwell-time keeps
# hover click on (the chooser needs it) without one running out.
tuna_gsettings_set "$A11Y_MOUSE" dwell-time 60.0
tuna_gsettings_set "$A11Y_MOUSE" dwell-mode window
tuna_gsettings_set "$A11Y_MOUSE" dwell-click-enabled true
cstate '.input_aids.pointer.dwell_click and (.input_aids.pointer.dwell_gesture | not) and .input_aids.pointer.dwell_ms == 60000 and .input_aids.pointer.click_type == "primary"' "window mode" ||
    fail G-A11Y-DWELL-CHOOSER "hover click's window mode did not apply"
dwell_button='[.[] | select(.showing and .name == "Dwell Click" and ((.bounds[2] // 0) > 0) and ((.bounds[3] // 0) > 0))][0].bounds | select(. != null)'
a11y_settled "$ARTIFACTS/a11y-dwell-chooser-button.json" "$dwell_button" ||
    fail G-A11Y-DWELL-CHOOSER "window mode showed no Dwell Click button in the top bar"
# GNOME 51's measured chooser. Sizes and pitch only: the output's size and
# GTK's popover frame place it differently.
dwell_gnome="$ROOT/tests/gnome-reference/pointer-a11y-reference.json"
jq -e --slurpfile gnome "$dwell_gnome" "$dwell_button"' | (.[2] - $gnome[0].chooser.button.rect[2] | fabs) <= 1' "$ARTIFACTS/a11y-dwell-chooser-button.json" >/dev/null ||
    fail G-A11Y-DWELL-CHOOSER "the Dwell Click button is not as wide as GNOME's: $(jq -c "$dwell_button" "$ARTIFACTS/a11y-dwell-chooser-button.json")"
dwell_point="$(jq -r "$dwell_button | \"\\(.[0] + .[2] / 2 | floor) \\(.[1] + .[3] / 2 | floor)\"" "$ARTIFACTS/a11y-dwell-chooser-button.json")"
xdotool mousemove --window "$WID" "${dwell_point% *}" "${dwell_point#* }" click 1
dwell_popups='[.layers[] | select(.namespace == "tuna-panel") | .popups[]]'
cstate "$dwell_popups | length == 1" "chooser open" ||
    fail G-A11Y-DWELL-CHOOSER "clicking the Dwell Click button did not open the chooser"
# GTK reports a popover's bounds in its own frame, so place the rows by
# the popup the compositor mapped: their block is centred in it.
dwell_rows='[.[] | select(.showing and (.role == "push button" or .role == "button") and (.name | IN("Single Click", "Double Click", "Drag", "Secondary Click")) and ((.bounds[3] // 0) > 0))] | select(length == 4)'
a11y_settled "$ARTIFACTS/a11y-dwell-chooser.json" "$dwell_rows | map(.bounds)" ||
    fail G-A11Y-DWELL-CHOOSER "the chooser does not show GNOME's four click types"
scrot -o "$ARTIFACTS/a11y-dwell-chooser.png" >/dev/null
# Each row's width, height and distance below the first, by name.
dwell_layout='def layout: (map(.rect[1]) | min) as $top | map({key: .name, value: [.rect[2], .rect[3], .rect[1] - $top]}) | from_entries;'
jq -e --slurpfile gnome "$dwell_gnome" "$dwell_layout $dwell_rows"' | (map({name, rect: .bounds}) | layout) as $rows | ($gnome[0].chooser.rows | map({name: .label, rect}) | layout) as $want | ($want | length) == 4 and all($want | to_entries[]; .key as $name | .value as $row | all(range(3); ($rows[$name][.] - $row[.] | fabs) <= 1))' "$ARTIFACTS/a11y-dwell-chooser.json" >/dev/null ||
    fail G-A11Y-DWELL-CHOOSER "the chooser's rows are not GNOME's size and pitch: $(jq -c "$dwell_rows | map([.name, .bounds])" "$ARTIFACTS/a11y-dwell-chooser.json")"
dwell_popup="$(jq -c "${dwell_popups}[0].rect" "$CSTATE")"
dwell_point="$(jq -er --argjson popup "$dwell_popup" "$dwell_rows"' | (map(.bounds[1]) | min) as $top | (map(.bounds[1] + .bounds[3]) | max) as $bottom | (.[] | select(.name == "Secondary Click") | .bounds) as $row | "\($popup[0] + $popup[2] / 2 | floor) \($popup[1] + $popup[3] / 2 + $row[1] + $row[3] / 2 - ($top + $bottom) / 2 | floor)"' "$ARTIFACTS/a11y-dwell-chooser.json")" ||
    fail G-A11Y-DWELL-CHOOSER "the Secondary Click row has no place on screen"
xdotool mousemove --window "$WID" "${dwell_point% *}" "${dwell_point#* }" click 1
cstate ".input_aids.pointer.click_type == \"secondary\" and ($dwell_popups | length == 0)" "secondary picked" ||
    fail G-A11Y-DWELL-CHOOSER "clicking Secondary Click did not pick it and close the chooser"
# Short again for the dwells on the recorder. One already running on the
# row keeps its minute, and moving away cancels it.
tuna_gsettings_set "$A11Y_MOUSE" dwell-time 0.8
cstate '.input_aids.pointer.dwell_ms == 800 and .input_aids.pointer.click_type == "secondary"' "short dwell" ||
    fail G-A11Y-DWELL-CHOOSER "the shorter dwell-time did not reach the compositor, or the choice was lost"
buttons="$(a11y_buttons)"
xdotool mousemove --window "$WID" "$a11y_cx" "$a11y_cy"
a11y_wait "(.buttons | length) == $((buttons + 1)) and .buttons[-1].button == 3" "chosen secondary" ||
    fail G-A11Y-DWELL-CHOOSER "the dwell after picking Secondary Click did not make one"
cstate '.input_aids.pointer.click_type == "primary"' "choice spent" ||
    fail G-A11Y-DWELL-CHOOSER "the chosen click did not return to a single click once used"
xdotool mousemove --window "$WID" $((a11y_cx - 30)) "$a11y_cy"
a11y_wait "(.buttons | length) == $((buttons + 2)) and .buttons[-1].button == 1" "single again" ||
    fail G-A11Y-DWELL-CHOOSER "the next dwell did not make a single click"
cp "$A11Y_KEYS" "$ARTIFACTS/a11y-dwell-chooser-input.json"
tuna_gsettings_set "$A11Y_MOUSE" dwell-click-enabled false
cstate '(.input_aids.pointer.dwell_click | not)' "chooser dwell off" ||
    fail G-A11Y-DWELL-CHOOSER "dwell-click-enabled false did not apply"
pass G-A11Y-DWELL-CHOOSER "real clicks open the top bar's chooser and pick Secondary Click; the next dwell makes it once, the one after is a single click"

# Simulated secondary click: a held primary button becomes a secondary
# click on release; a quick click stays a plain click.
xdotool mousemove --window "$WID" "$a11y_cx" "$a11y_cy"
buttons="$(a11y_buttons)"
xdotool mousedown 1
sleep 1.2
xdotool mouseup 1
a11y_wait "(.buttons | length) == $((buttons + 1)) and .buttons[-1].button == 1" "held without the aid" ||
    fail G-A11Y-SECONDARY "without the aid a held press should stay a primary click"
tuna_gsettings_set "$A11Y_MOUSE" secondary-click-time 0.6
tuna_gsettings_set "$A11Y_MOUSE" secondary-click-enabled true
cstate '.input_aids.pointer.secondary_click' "secondary on" ||
    fail G-A11Y-SECONDARY "secondary-click-enabled did not reach the compositor"
xdotool mousedown 1
sleep 0.1
xdotool mouseup 1
a11y_wait "(.buttons | length) == $((buttons + 2)) and .buttons[-1].button == 1" "quick click" ||
    fail G-A11Y-SECONDARY "a quick click did not stay a primary click"
xdotool mousedown 1
sleep 1.2
xdotool mouseup 1
a11y_wait "(.buttons | length) == $((buttons + 4)) and .buttons[-2].button == 1 and .buttons[-1].button == 3" "held click" ||
    fail G-A11Y-SECONDARY "holding the primary button did not make a secondary click"
sleep 0.5
[ "$(a11y_buttons)" = "$((buttons + 4))" ] || fail G-A11Y-SECONDARY "the held click made extra clicks"
tuna_gsettings_set "$A11Y_MOUSE" secondary-click-enabled false
pass G-A11Y-SECONDARY "holding the primary button for secondary-click-time makes a secondary click"
gsettings reset-recursively "$A11Y_MOUSE"

gsettings reset-recursively "$A11Y_KBD"
kill "$A11Y_INPUT_PID" 2>/dev/null || true
A11Y_INPUT_PID=""
cstate 'all(.windows[]; .app_id != "org.tuna.A11yInputProof")' "a11y recorder closed" ||
    fail G-A11Y-MOUSEKEYS "the recording window did not unmap"
xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))

# Disabling animations is live and snaps compositor and GTK transitions.
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
cstate '(.animations_enabled | not)' "animations disabled" ||
    fail G-ANIMATIONS-OFF "enable-animations false did not reach the compositor"
xdotool key Super_L
cstate '.overview_open and .overview_progress == 1' "instant overview" ||
    fail G-ANIMATIONS-OFF "the disabled overview did not jump to its open state"
snapshot_state "$CSTATE" "$ARTIFACTS/animations-disabled-open.json"
xdotool key Escape
cstate '(.overview_open | not) and .overview_progress == 0' "instant desktop" ||
    fail G-ANIMATIONS-OFF "the disabled overview did not jump to its closed state"
xdotool key super+shift+t
cstate '.session_mode == "scroll" and .strip_view == .strip_offset' "instant strip" ||
    fail G-ANIMATIONS-OFF "the disabled strip view did not match its target"
xdotool key super+Left
cstate '.strip_view == .strip_offset' "instant focus" ||
    fail G-ANIMATIONS-OFF "the disabled strip view lagged after a focus move"
xdotool key super+shift+t
cstate '.session_mode == "gnome"' "floating" || fail G-ANIMATIONS-OFF "could not restore floating mode"
# The Alt+Tab popup closes without its fade (#501).
fade_mark="$(wc -c <"$LOG")"
xdotool keydown Alt_L key Tab
cstate 'any(.layers[]; .namespace == "tuna-shell-switcher")' "switcher without motion" 5 ||
    { xdotool keyup Alt_L; fail G-ANIMATIONS-OFF "the switcher did not open"; }
sleep 0.3
# Escape cancels, leaving the focus where the later gates expect it.
xdotool key Escape keyup Alt_L
cstate 'all(.layers[]; .namespace != "tuna-shell-switcher")' "switcher closed without motion" 5 ||
    fail G-ANIMATIONS-OFF "the switcher did not close"
tail -c +"$((fade_mark + 1))" "$LOG" | "$ROOT/scripts/lib/tuna-fade-match" popup-out start false ||
    fail G-ANIMATIONS-OFF "the switcher popup still faded with animations off"
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.animations_enabled' "animations enabled" ||
    fail G-ANIMATIONS-OFF "enable-animations true did not restore live animation"
# Settings' Reduced Motion switch must work even with enable-animations true.
# GNOME 51 keeps fades and drops motion: enable-animations (and Introspect's
# AnimationsEnabled) stays true while the policy turns fade-only.
tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
cstate '.animations_enabled and .motion_policy == "fade-only"' "reduced motion" ||
    fail G-ANIMATIONS-OFF "Reduced Motion did not reach the compositor as fade-only"
xdotool key Super_L
cstate '.overview_open and .overview_progress == 1' "reduced overview" ||
    fail G-ANIMATIONS-OFF "Reduced Motion overview did not jump to its open state"
snapshot_state "$CSTATE" "$ARTIFACTS/reduced-motion-open.json"
xdotool key Escape
cstate '(.overview_open | not) and .overview_progress == 0' "reduced desktop" ||
    fail G-ANIMATIONS-OFF "Reduced Motion overview did not jump to its closed state"
# The Alt+Tab popup's fade-out is a fade: Reduced Motion keeps it.
fade_mark="$(wc -c <"$LOG")"
xdotool keydown Alt_L key Tab
cstate 'any(.layers[]; .namespace == "tuna-shell-switcher")' "reduced switcher" 5 ||
    { xdotool keyup Alt_L; fail G-ANIMATIONS-OFF "the Reduced Motion switcher did not open"; }
sleep 0.3
xdotool key Escape keyup Alt_L
cstate 'all(.layers[]; .namespace != "tuna-shell-switcher")' "reduced switcher closed" 5 ||
    fail G-ANIMATIONS-OFF "the Reduced Motion switcher did not close"
tail -c +"$((fade_mark + 1))" "$LOG" | "$ROOT/scripts/lib/tuna-fade-match" popup-out start true ||
    fail G-ANIMATIONS-OFF "Reduced Motion dropped the switcher popup's fade"
# The idle shield is a fade: Reduced Motion keeps it (GNOME's screenShield
# uses adjustAnimationTime), while animations off removes it.
tuna_gsettings_set org.gnome.desktop.screensaver lock-enabled true
tuna_gsettings_set org.gnome.desktop.screensaver lock-delay 0
tuna_gsettings_set org.gnome.desktop.session idle-delay 600
cstate '.idle_timeout_ms == 610000' "reduced idle" ||
    fail G-ANIMATIONS-OFF "Reduced Motion dropped the ten-second idle fade from the lock timeout"
[ "$(sed -n '2p' "$XDG_RUNTIME_DIR/tuna-idle-blank")" = 10000 ] ||
    fail G-ANIMATIONS-OFF "Reduced Motion dropped the screen-blank fade"
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
cstate '(.animations_enabled | not) and .motion_policy == "off" and .idle_timeout_ms == 600000' "animations off idle" ||
    fail G-ANIMATIONS-OFF "enable-animations false left the idle fade in the lock timeout"
[ "$(sed -n '2p' "$XDG_RUNTIME_DIR/tuna-idle-blank")" = 0 ] ||
    fail G-ANIMATIONS-OFF "enable-animations false left the screen-blank fade enabled"
tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
cstate '(.animations_enabled | not) and .motion_policy == "off"' "explicit animation disable" ||
    fail G-ANIMATIONS-OFF "resetting Reduced Motion overrode enable-animations false"
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.animations_enabled and .motion_policy == "full" and .idle_timeout_ms == 610000' "motion restored" ||
    fail G-ANIMATIONS-OFF "resetting both preferences did not restore motion and idle fade"
pass G-ANIMATIONS-OFF "enable-animations and GNOME 51 Reduced Motion are live; off snaps everything, fade-only snaps overview/strip motion and keeps the idle fade"
python3 "$ROOT/scripts/lib/tuna-introspect-motion-client.py" "$CSTATE" \
    "$ARTIFACTS/introspect-motion.json" >"$ARTIFACTS/introspect-motion.log" 2>&1 || \
    fail G-INTROSPECT-MOTION "live D-Bus motion properties/signals disagree with actual compositor policy"
pass G-INTROSPECT-MOTION "GNOME clients receive four enable-animations changes; Reduced Motion leaves AnimationsEnabled true as in GNOME 51; property and compositor agree"

# The proof-driven animation clock samples the overview transition at
# exact delays: 250 ms each way, so 125 ms is exactly half.
anim_clock 0
cstate '.animation_clock_manual and .motion_policy == "full" and (.overview_open | not) and .overview_progress == 0' "frozen clock" ||
    fail G-ANIMATION-CLOCK "the clock file did not freeze compositor animation time"
xdotool key Super_L
cstate '.overview_open and .overview_progress == 0' "frozen overview" ||
    fail G-ANIMATION-CLOCK "the overview moved while animation time was frozen"
anim_clock 125
# Opening eases out-sine (#499): sin(pi/4) of the way at half time.
cstate '(.overview_progress - 0.7071067811865476 | if . < 0 then -. else . end) < 1e-9' "overview at 125 ms" ||
    fail G-ANIMATION-CLOCK "the overview was not sin(pi/4) open 125 ms in (EASE_OUT_SINE)"
snapshot_state "$CSTATE" "$ARTIFACTS/animation-clock-125ms.json"
anim_clock 250
cstate '.overview_progress == 1' "overview at 250 ms" ||
    fail G-ANIMATION-CLOCK "the overview had not settled 250 ms in"
xdotool key Escape
cstate '(.overview_open | not) and .overview_progress == 1' "frozen close" ||
    fail G-ANIMATION-CLOCK "the closing overview moved while animation time was frozen"
anim_clock 375
# Closing eases out-quad: three quarters of the way gone at half time.
cstate '(.overview_progress - 0.25 | if . < 0 then -. else . end) < 1e-9' "close at 125 ms" ||
    fail G-ANIMATION-CLOCK "the closing overview was not a quarter open 125 ms in (EASE_OUT_QUAD)"
anim_clock 500
cstate '.overview_progress == 0' "close at 250 ms" ||
    fail G-ANIMATION-CLOCK "the closing overview had not settled 250 ms in"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '.animation_clock_manual | not' "real clock" ||
    fail G-ANIMATION-CLOCK "removing the clock file did not resume real time"
pass G-ANIMATION-CLOCK "a proof-driven clock freezes compositor animation time and samples the overview's out-sine opening and out-quad closing at exact 125/250 ms delays"

# BoxPointer.close (#501): GTK closes a panel menu logically at once and
# the compositor draws its close from the last frame, sampled here on the
# proof clock: 150 ms ease-out quad, fading while it rises 6px and shrinks
# to 96%. The accessible tree loses the menu while the close stands still.
menu_ghost() {
    printf '(.menu_close.closing | length) == 1 and (.menu_close.closing[0] | %s)' "$1"
}
# The compositor draws a close from the last frame of the menu it
# retained, and the shell plays BoxPointer.open on its own read of the
# proof clock: a menu reopened on the frozen clock stands at opacity 0
# (GTK draws no buffer at all) until the shell's next tick after
# anim_clock, which waits only for the compositor's clock. An Escape or
# click sent before that frame lands closes a menu the compositor never
# saw, so there is nothing to draw the close from. Wait for the
# compositor to hold the drawn menu before the input that closes it.
menu_drawn() {
    cstate '.menu_close.retained == 1 and (.menu_close.closing | length) == 0' "menu drawn" 10
}
# The same close in rendered pixels, below the 32 px top bar (its button
# highlight and clock are no part of the close). A grab waits for the screen
# to repaint and hold still, without moving the proof clock.
menu_close_grab() {
    "$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" grab \
        "$ARTIFACTS/menu-close-$1.png" --top 32 ${2:+--after "$ARTIFACTS/menu-close-$2.png"} ||
        fail G-TRANSIENT-CLOSE-CLOCK "no settled screenshot of the menu close ($1)"
}
# Both pixel checks predict the 75 ms frame by moving the background with the
# menu, which holds only over a flat one, and earlier gates leave windows
# with text behind the date menu (#3112): cover them with a plain window.
menu_backdrop_up() {
    printf '{"generation": 1, "request": "maximize"}' >"$ARTIFACTS/menu-backdrop.json"
    WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_SOLID_BACKGROUND=1 TUNA_TEST_NO_HEADER=1 \
        TUNA_TEST_APP_ID=tuna-test-backdrop TUNA_TEST_REQUESTS="$ARTIFACTS/menu-backdrop.json" \
        "$PY" "$ROOT/scripts/lib/tuna-test-window.py" " " "#3584e4" \
        >"$ARTIFACTS/window-menu-backdrop.log" 2>&1 &
    menu_backdrop_pid=$!
    cstate ".focused_app_id == \"tuna-test-backdrop\" and any(.windows[]; .app_id == \"tuna-test-backdrop\" and .rect == [0, 32, $WIDTH, $((HEIGHT - 32))])" "maximized menu backdrop" ||
        fail G-TRANSIENT-CLOSE-CLOCK "no maximized plain window to check the menu's pixels over"
}
menu_backdrop_down() {
    kill "$menu_backdrop_pid"
    cstate 'all(.windows[]; .app_id != "tuna-test-backdrop")' "menu backdrop closed" ||
        fail G-TRANSIENT-OSD-LEVEL-CLOCK "the menu backdrop window did not close"
}
menu_backdrop_up
# The pointer goes where open_calendar clicks, so no hover differs later.
xdotool mousemove --window "$WID" $((WIDTH / 2)) 16
menu_close_grab before
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-close-open.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
showing "$ARTIFACTS/a11y-menu-close-open.json" "Previous month" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the date menu did not open"
anim_clock 0
cstate '.animation_clock_manual and (.menu_close.closing | length) == 0' "frozen clock, no close" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the clock did not freeze or a close was already running"
menu_drawn ||
    fail G-TRANSIENT-CLOSE-CLOCK "the open date menu never drew a frame the compositor could close from"
xdotool key Escape
cstate "$(menu_ghost '.elapsed_ms == 0 and .duration_ms == 150 and .frame.alpha == 1 and .frame.dy == 0 and .frame.scale == 1 and .motion and (.fade_only | not)')" "frozen menu close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "Escape did not start a frozen 150 ms BoxPointer close"
menu_close_grab 0ms before
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-close-frozen.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
hidden "$ARTIFACTS/a11y-menu-close-frozen.json" "Previous month" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the menu stayed in the accessible tree during its close"
anim_clock 75
# Ease-out quad: three quarters of the way at half time.
cstate "$(menu_ghost '.elapsed_ms == 75 and ((.frame.alpha - 0.25) | fabs) < 1e-9 and ((.frame.dy + 4.5) | fabs) < 1e-9 and ((.frame.scale - 0.97) | fabs) < 1e-9')" "menu close at 75 ms" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the menu was not a quarter opaque, 4.5px up and 97% 75 ms in"
# And where gnome-shell 51.2 drew its date menu then (transient-motion.js):
# opacity of 255, the rise from its place at rest, and the scale.
menu_close_gnome="$ROOT/tests/gnome-reference/transient-motion-reference.json"
menu_close_expected="$(jq -er '.families["panel-menu-close"].samples
    | .[0].menu.position[1] as $rest | .[] | select(.t_ms == 75) | .menu
    | "((.frame.alpha - \(.opacity / 255)) | fabs) < 0.005 and ((.frame.dy - (\(.position[1] - $rest))) | fabs) < 0.5 and ((.frame.scale - \(.scale[1])) | fabs) < 0.001"' \
    "$menu_close_gnome")" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the GNOME 51 capture has no menu close sample at 75 ms"
cstate "$(menu_ghost ".elapsed_ms == 75 and $menu_close_expected")" "menu close at GNOME's 75 ms frame" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the menu was not where GNOME 51 drew it 75 ms in: $menu_close_expected"
snapshot_state "$CSTATE" "$ARTIFACTS/menu-close-75ms.json"
menu_close_grab 75ms 0ms
anim_clock 150
cstate '(.menu_close.closing | length) == 0 and .menu_close.history[-1].outcome == "started"' "menu close at 150 ms" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the menu close had not finished 150 ms in"
menu_close_grab 150ms 75ms
"$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" check \
    "$ARTIFACTS/menu-close-before.png" "$ARTIFACTS/menu-close-0ms.png" \
    "$ARTIFACTS/menu-close-75ms.png" "$ARTIFACTS/menu-close-150ms.png" --top 32 ||
    fail G-TRANSIENT-CLOSE-CLOCK "the rendered menu close was not GNOME's curve at 75 ms (errors above)"
# Opening again replaces a close under way (BoxPointer.open). The menu
# opens on the proof clock now (Player runs on anim_clock), so step the
# clock a full MENU_MS past the reopen or the open never leaves t=0 and
# the second Escape finds no close to start.
open_calendar
snapshot_state "$CSTATE" "$ARTIFACTS/menu-close-reopen-frozen.json"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-close-reopen.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
anim_clock 300
snapshot_state "$CSTATE" "$ARTIFACTS/menu-close-reopen-300ms.json"
menu_drawn ||
    fail G-TRANSIENT-CLOSE-CLOCK "the reopened menu never drew a frame on the proof clock"
xdotool key Escape
cstate "$(menu_ghost '.elapsed_ms == 0')" "second frozen close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "the second Escape did not start a close"
open_calendar
cstate '(.menu_close.closing | length) == 0' "reopen drops the close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "reopening the menu left its close drawn"
# Same again for the outside click: let the reopened menu finish opening.
anim_clock 450
menu_drawn ||
    fail G-TRANSIENT-CLOSE-CLOCK "the menu reopened for the outside click never drew a frame on the proof clock"
# An outside click closes on the first click and still animates.
xdotool mousemove --window "$WID" 40 $((HEIGHT - 40)) click 1
cstate "$(menu_ghost '.elapsed_ms == 0 and .motion')" "outside-click close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "an outside click did not close the menu with a BoxPointer close"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-close-click.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
hidden "$ARTIFACTS/a11y-menu-close-click.json" "Previous month" ||
    fail G-TRANSIENT-CLOSE-CLOCK "one outside click left the menu open"
# The outside-click close started at 450, so step a full MENU_MS past it.
anim_clock 600
cstate '(.menu_close.closing | length) == 0' "outside-click close done" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the outside-click close never finished"
# PanelMenu.Button.vfunc_hide (panelMenu.js:149-154): a panel button
# hidden under its open menu closes it with animate: false, so the
# compositor draws no BoxPointer close. The Accessibility button shows
# while always-show-universal-access-status is on.
tuna_gsettings_set org.gnome.desktop.a11y always-show-universal-access-status true
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-hide-button.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
a11y_button="$(jq -er '[.[] | select(.showing and .name == "Accessibility" and ((.bounds[2] // 0) > 0) and ((.bounds[3] // 0) > 0))][0].bounds | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$ARTIFACTS/a11y-menu-hide-button.json")" ||
    fail G-TRANSIENT-CLOSE-CLOCK "always-show-universal-access-status showed no Accessibility button"
# shellcheck disable=SC2086
xdotool mousemove --window "$WID" $a11y_button click 1
# The Accessibility menu opens on the frozen clock too: step a full
# MENU_MS past the click so its open finishes before the retained check.
anim_clock 750
cstate '.menu_close.retained == 1 and (.menu_close.closing | length) == 0' "accessibility menu open" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "the Accessibility menu did not open"
tuna_gsettings_set org.gnome.desktop.a11y always-show-universal-access-status false
cstate '.menu_close.retained == 0 and (.menu_close.closing | length) == 0 and .menu_close.history[-1].outcome == "unanimated" and (.menu_close.unanimated_pending | not)' "unanimated close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "hiding the Accessibility button under its menu drew BoxPointer's close (GNOME closes it unanimated)"
tuna_gsettings_reset org.gnome.desktop.a11y always-show-universal-access-status
real_clock
pass G-TRANSIENT-CLOSE-CLOCK "panel menus close logically at once (accessible tree, one outside click) while the compositor draws BoxPointer's 150 ms out-quad fade, 6px rise and 96% shrink, sampled at 0/75/150 ms and matching the gnome-shell 51.2 capture at 75 ms, where the date menu's rendered pixels are that curve too; reopening replaces the close; a button hidden under its menu closes it unanimated"

# BoxPointer.open in rendered pixels, the close's counterpart: GTK draws it,
# so the screen with the menu closed is the background and the 150 ms frame
# the menu at rest. Grabs never move the proof clock.
menu_open_grab() {
    "$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" grab \
        "$ARTIFACTS/menu-open-$1.png" --top 32 ${2:+--after "$ARTIFACTS/menu-open-$2.png"} ||
        fail G-TRANSIENT-OPEN-CLOCK "no settled screenshot of the menu open ($1)"
}
# The pointer goes where open_calendar clicks, as for the close.
xdotool mousemove --window "$WID" $((WIDTH / 2)) 16
menu_open_grab closed
anim_clock 0
cstate '.animation_clock_manual and .motion_policy == "full" and .menu_close.retained == 0 and (.menu_close.closing | length) == 0' "frozen clock, menu closed" ||
    fail G-TRANSIENT-OPEN-CLOCK "the clock did not freeze or a menu was still open"
open_calendar
anim_clock 75
menu_open_grab 75ms closed
anim_clock 150
menu_open_grab 150ms 75ms
"$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" check-open \
    "$ARTIFACTS/menu-open-closed.png" "$ARTIFACTS/menu-open-75ms.png" \
    "$ARTIFACTS/menu-open-150ms.png" --top 32 ||
    fail G-TRANSIENT-OPEN-CLOCK "the rendered menu open was not GNOME's curve at 75 ms (errors above)"
real_clock
xdotool key Escape
cstate '.menu_close.retained == 0 and (.menu_close.closing | length) == 0' "date menu closed again" 5 ||
    fail G-TRANSIENT-OPEN-CLOCK "the date menu did not close after the open check"
pass G-TRANSIENT-OPEN-CLOCK "the date menu's rendered pixels 75 ms into BoxPointer.open on the proof clock are three quarters of its 150 ms frame's difference from the closed screen, 1.5px up and 99% about its top centre"

# The OSD's fade-out in rendered pixels, over the same flat backdrop. Its
# 1.5 s hide timer runs on real time, its fade on the proof clock: freeze the
# clock once the fade-in has settled, and the fade-out the timer starts stands
# at full opacity until the clock moves.
osd_grab() {
    "$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" grab \
        "$ARTIFACTS/osd-$1.png" --top 32 ${2:+--after "$ARTIFACTS/osd-$2.png"} ||
        fail G-TRANSIENT-OSD-CLOCK "no settled screenshot of the OSD ($1)"
}
osd_volume_before="$(cat "$VOLUME_FILE")"
osd_grab before
osd_mark="$(log_mark)"
# The native volume binding (no gsd-media-keys here) shows the volume OSD.
xdotool key XF86AudioRaiseVolume
log_wait "$osd_mark" "tuna-shell-gtk: transient osd settled after" ||
    fail G-TRANSIENT-OSD-CLOCK "the volume key showed no OSD that faded in"
anim_clock 0
cstate '.animation_clock_manual and .motion_policy == "full"' "frozen clock, OSD shown" ||
    fail G-TRANSIENT-OSD-CLOCK "the clock did not freeze"
osd_grab full before
# Well past HIDE_AFTER (1.5 s): the fade-out has started, and holds at 0 ms.
sleep 3
anim_clock 50
osd_grab 50ms full
anim_clock 100
osd_grab 100ms 50ms
"$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" check-osd \
    "$ARTIFACTS/osd-before.png" "$ARTIFACTS/osd-full.png" \
    "$ARTIFACTS/osd-50ms.png" "$ARTIFACTS/osd-100ms.png" --top 32 ||
    fail G-TRANSIENT-OSD-CLOCK "the rendered OSD fade-out was not GNOME's curve at 50 ms (errors above)"
real_clock
pass G-TRANSIENT-OSD-CLOCK "the volume OSD's rendered pixels 50 ms into its 100 ms fade-out on the proof clock are a quarter of its full frame's difference from the background, which it has left at 100 ms"

# The OSD's level ease in rendered pixels: a visible OSD eases its bar from
# the level it shows to the new one. Show 10%, then raise from 84% to 90% on a
# frozen clock. The 1.5 s hide timer runs on real time: each sample gets its
# own two key presses and one clock step right after its 0 ms grab, and fails
# if either came too late to rule out a fade-out under way.
osd_level_grab() {
    "$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" grab \
        "$ARTIFACTS/osd-level-$1.png" --top 32 --min-changed 40 \
        --after "$ARTIFACTS/osd-level-$2.png" ||
        fail G-TRANSIENT-OSD-LEVEL-CLOCK "no settled screenshot of the OSD level ($1)"
}
# Show the OSD at 10% with a volume key and freeze the clock once it is in.
osd_level_show() {
    # The last OSD's hide timer and fade-out, on real time.
    sleep 2
    echo 0.04 >"$VOLUME_FILE"
    osd_mark="$(log_mark)"
    osd_level_pressed="$(date +%s%N)"
    xdotool key XF86AudioRaiseVolume
    log_wait "$osd_mark" "tuna-shell-gtk: transient osd settled after" ||
        fail G-TRANSIENT-OSD-LEVEL-CLOCK "the volume key showed no OSD that faded in"
    anim_clock 0
    cstate '.animation_clock_manual and .motion_policy == "full"' "frozen clock, OSD level shown" ||
        fail G-TRANSIENT-OSD-LEVEL-CLOCK "the clock did not freeze"
}
osd_level_in_time() {
    [ "$((($(date +%s%N) - osd_level_pressed) / 1000000))" -lt 1400 ] ||
        fail G-TRANSIENT-OSD-LEVEL-CLOCK "$1 came 1.4 s or more after the last key: the OSD may have started to hide"
}
osd_level_muted_before="$(cat "$VOLUME_MUTED_FILE")"
echo 0 >"$VOLUME_MUTED_FILE"
# What the screen shows before the measured key, to tell its repaint by. A
# fade-out the timer starts during this grab holds on the frozen clock.
osd_level_show
"$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" grab \
    "$ARTIFACTS/osd-level-shown.png" --top 32 ||
    fail G-TRANSIENT-OSD-LEVEL-CLOCK "no settled screenshot of the shown OSD level"
real_clock
for osd_level_ms in 50 100; do
    osd_level_show
    osd_level_in_time "the second key"
    echo 0.84 >"$VOLUME_FILE"
    osd_level_pressed="$(date +%s%N)"
    xdotool key XF86AudioRaiseVolume
    # The icon changes with the key, the bar not before the clock moves.
    osd_level_grab "0ms-$osd_level_ms" shown
    anim_clock "$osd_level_ms"
    osd_level_in_time "the $osd_level_ms ms step"
    osd_level_grab "${osd_level_ms}ms" "0ms-$osd_level_ms"
    real_clock
done
"$PY" "$ROOT/scripts/lib/tuna-menu-close-pixels.py" check-level \
    "$ARTIFACTS/osd-level-0ms-50.png" "$ARTIFACTS/osd-level-50ms.png" \
    "$ARTIFACTS/osd-level-100ms.png" --top 32 ||
    fail G-TRANSIENT-OSD-LEVEL-CLOCK "the rendered OSD level ease was not GNOME's curve at 50 ms (errors above)"
echo "$osd_volume_before" >"$VOLUME_FILE"
echo "$osd_level_muted_before" >"$VOLUME_MUTED_FILE"
"$PY" "$ROOT/scripts/lib/tuna-audio-fixture.py" "$ARTIFACTS" --event
menu_backdrop_down
pass G-TRANSIENT-OSD-LEVEL-CLOCK "the visible volume OSD's level bar, 50 ms into its 100 ms ease on the proof clock, has its rendered filled edge three quarters of the way from the old level to the new"
