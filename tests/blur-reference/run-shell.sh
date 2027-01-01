#!/bin/sh
# Inside the blur reference container: Tuna's opt-in shell blur
# (org.tuna.shell.blur) on the candidate compositor and its GTK 4.24
# shell, nested on Xvfb at 1920x1200, scale 1, over a wallpaper of
# one-pixel black and white columns. It runs its own session bus: the
# shell and gsettings share one dconf, so every step changes the key live.
# Writes, in OUT, shell-<step>.png (the Xvfb frame) and shell-<step>.json
# (the compositor's layer surfaces with their committed blur regions, and
# its lock state and what the resize popup shows):
#   off           key unset (GNOME 51's default)
#   off-overview  the overview open, key unset
#   on            enabled while the shell runs
#   overview      the overview open: GNOME's see-through bar, the dash
#   near          a maximized window reaches the bar
#   on-again      the window is gone
#   overview-style-light  the overview open, style-components 0
#   overview-style-dark   the overview open, style-components 1
#   overview-style-off    the overview open, the component override off
#   datemenu      the date menu open (a popup of the bar's layer surface)
#   banner        a notification's banner showing
#   banner-off    the banner still showing, blur-notifications false
#   parts         the bar blurred with its red panel pipeline
#   parts-menu    the date menu blurred with its distinct green popup pipeline
#   dialog        the run dialog open, the dimmed screen behind it blurred
#   dialog-off    the dialog still open, blur-behind-dialogs false
#   screenshot    the screenshot UI open, its panel blurring the frozen screen
#   screenshot-off the UI reopened with blur-screenshot false
#   resize        an X11 window with resize increments being resized, its
#                 size popup blurring the window under it
#   resize-off    still being resized, blur-resize-popups false
#   switcher      the window switcher (switch-windows) held open over a
#                 maximized striped window, its list blurring what is behind
#   switcher-off  still open, blur-switchers false
#   static-plain  the bar's blur static, the default, no window open, sigma 30
#   live-plain    the same with panel static-blur false
#   live-window   still live, a white maximized window at the bar
#   static-window the window still there, the key reset: static again
#   power-saver   the Power Saver profile active, the blur still enabled
#   power-saver-key-off still in Power Saver, the power-saver key false
#   power-saver-over the key reset, the profile balanced again
#   osk           the on-screen keyboard showing
#   osk-off       the keyboard still showing, blur-keyboard false
#   osk-disabled  the keyboard still showing, the whole blur disabled live
#   off-again     disabled while the shell runs
#   lock          locked, the blur enabled without pipelines: GNOME's look
#   lock-pipeline still locked, a lockscreen pipeline of brightness 0.3 set
#   lock-effects  still locked, a red colour effect added to that pipeline
#   lock-effects-off  still locked, the effect removed again
#   lock-off      still locked, lockscreen blur false: GNOME's look again
# plus shell-off.offset, the size the compositor log (the shell's
# WAYLAND_DEBUG=client requests among it) had when the key was set.
set -eu
# A session bus of its own, inside this throwaway container.
[ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] || exec dbus-run-session -- "$0" "$@"
OUT="${OUT:-/out}"
BREF="${BREF:-/bref}"
CANDIDATE="${CANDIDATE:-/candidate}"
# What it looks for is what the GTK shell writes and draws. `runa/wallpaper` checks Runa.
COMPOSITOR="$CANDIDATE/usr/bin/tuna-compositor"
export DISPLAY="${DISPLAY:-:98}" GSK_RENDERER=gl GDK_BACKEND=wayland
export HOME="$OUT/shell-home" XDG_RUNTIME_DIR="$OUT/shell-runtime"
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME="$HOME/.local/state"
unset WAYLAND_DISPLAY GSETTINGS_BACKEND
umask 077
rm -rf "$HOME" "$XDG_RUNTIME_DIR"
mkdir -p "$HOME" "$XDG_RUNTIME_DIR"
pids=""
cleanup() {
    for pid in $pids; do kill "$pid" 2>/dev/null || true; done
}
trap cleanup EXIT INT TERM
# The candidate's own schema beside the system's, as its package installs it.
mkdir -p "$HOME/schemas"
cp "$CANDIDATE/usr/share/glib-2.0/schemas/org.tuna.shell.gschema.xml" "$HOME/schemas/"
glib-compile-schemas --strict "$HOME/schemas"
export GSETTINGS_SCHEMA_DIR="$HOME/schemas"
# dconf-service, activated by the first write, must keep the same
# database the shell reads.
dbus-update-activation-environment HOME XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME \
    XDG_RUNTIME_DIR GSETTINGS_SCHEMA_DIR
# A system bus of its own with a stand-in power-profiles-daemon, which
# starts balanced, for the shell the compositor starts.
sysbus="$(dbus-daemon --session --fork --print-address=1 --print-pid=1)"
DBUS_SYSTEM_BUS_ADDRESS="$(printf '%s\n' "$sysbus" | sed -n 1p)"
export DBUS_SYSTEM_BUS_ADDRESS
pids="$pids $(printf '%s\n' "$sysbus" | sed -n 2p)"
mkdir -p "$HOME/backlight"
TUNA_STUB_SERVICES=ppd python3 "${PROOF_LIB:-/proof-lib}/tuna-service-stubs.py" "$HOME/backlight" \
    >"$OUT/shell-stubs.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 50); do
    grep -q 'tuna-service-stubs: ready' "$OUT/shell-stubs.log" && break
    sleep 0.2
done
grep -q 'tuna-service-stubs: ready' "$OUT/shell-stubs.log" || {
    echo "shell blur: the power-profiles-daemon stub never got ready (step: system bus)" >&2
    cat "$OUT/shell-stubs.log" >&2
    exit 1
}
# One-pixel black and white columns: unblurred, the bar shows them.
python3 - "$OUT/shell-stripes.png" <<'EOF'
import sys
from PIL import Image
row = bytes(255 * (x % 2) for x in range(1920))
Image.frombytes("L", (1920, 1200), row * 1200).save(sys.argv[1])
EOF
gsettings set org.gnome.desktop.interface enable-animations false
for key in picture-uri picture-uri-dark; do
    gsettings set org.gnome.desktop.background "$key" "file://$OUT/shell-stripes.png"
done
gsettings set org.gnome.desktop.background picture-options zoom
# The lock screen has a picture of its own.
gsettings set org.gnome.desktop.screensaver picture-uri "file://$OUT/shell-stripes.png"
gsettings set org.gnome.desktop.screensaver picture-options zoom
Xvfb "$DISPLAY" -screen 0 1920x1200x24 >"$OUT/shell-xvfb.log" 2>&1 &
pids="$pids $!"
for _ in $(seq 1 50); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.2; done
export TUNA_COMPOSITOR_STATE="$OUT/shell-state.json"
rm -f "$TUNA_COMPOSITOR_STATE"
# WAYLAND_DEBUG reaches the shell the compositor starts beside it; the
# compositor itself is the Wayland server and an X11 client here.
WAYLAND_DEBUG=client "$COMPOSITOR" --backend winit --width 1920 --height 1200 --scale 1 \
    --shell-bin "$CANDIDATE/usr/bin/tuna-shell-gtk" \
    --socket tuna-shell-blur >"$OUT/shell-compositor.log" 2>&1 &
pids="$pids $!"
wid=""
for _ in $(seq 1 60); do
    wid="$(xdotool search --name Smithay 2>/dev/null | head -1 || true)"
    [ -z "$wid" ] || break
    sleep 0.2
done
[ -n "$wid" ]
xdotool windowsize "$wid" 1920 1200
# wait_for TEST [STEP]: poll the state file until the jq TEST holds (30 s);
# on failure, name the STEP it was waiting in.
wait_for() {
    for _ in $(seq 1 150); do
        jq -e "$1" "$TUNA_COMPOSITOR_STATE" >/dev/null 2>&1 && return 0
        sleep 0.2
    done
    echo "shell blur: never saw $1${2:+ (step: $2)}" >&2
    return 1
}
PANEL='.layers[] | select(.namespace == "tuna-panel")'
# capture STEP: the frame and the layer surfaces once the scene settled.
capture() {
    sleep 2
    scrot -o "$OUT/shell-$1.png"
    jq '{layers, locked, lock_blur, lock_effects, resize_popup}' "$TUNA_COMPOSITOR_STATE" >"$OUT/shell-$1.json"
}
# overview STEP: open the overview (Super), capture STEP, close it.
overview() {
    xdotool windowfocus --sync "$wid"
    xdotool key --clearmodifiers super
    wait_for '.overview_open and ([.layers[] | select(.namespace == "tuna-shell-dash")] | length == 1)'
    wait_for "$2"
    capture "$1"
    xdotool key --clearmodifiers super
    wait_for '.overview_open | not'
}
DASH='.layers[] | select(.namespace == "tuna-shell-dash")'
wait_for "[$PANEL] | length == 1"
capture off
overview off-overview "$PANEL | .blur_region == null"
stat -c %s "$OUT/shell-compositor.log" >"$OUT/shell-off.offset"
gsettings set org.tuna.shell.blur enabled true
# The bar's blur is static by default, once the wallpaper's copy is ready.
wait_for "$PANEL | .blur_region != null and .blur_source == \"static\"" "on: the bar's blur is static"
capture on
# The dash asks for no blur of its own there: Blur my Shell's component style,
# the default, tints it over a backdrop the compositor has blurred already.
overview overview "($DASH | .blur_region == null) and ($PANEL | .blur_region == null)"
wait_for "$PANEL | .blur_region != null"
WAYLAND_DISPLAY=tuna-shell-blur python3 "$BREF/blur-client.py" stripes >"$OUT/shell-window.log" 2>&1 &
client=$!
pids="$pids $client"
wait_for ".windows | any(.app_id == \"org.tuna.BlurProbe.Stripes\")"
wait_for "$PANEL | .blur_region == null"
capture near
kill "$client"
wait_for ".windows | length == 0"
wait_for "$PANEL | .blur_region != null and .blur_source == \"static\"" "on-again: the bar's blur is back, static"
capture on-again
# Blur my Shell's overview component styles: the search entry light, dark,
# then GNOME's own with the override off. The pointer stays off the entry.
BMS_OVERVIEW=org.tuna.shell.blur-my-shell.overview
STYLED="($DASH | .blur_region == null) and ([.layers[] | select(.namespace == \"tuna-shell-overview\")] | length == 1)"
xdotool mousemove --window "$wid" 20 600
gsettings set "$BMS_OVERVIEW" style-components 0
overview overview-style-light "$STYLED"
gsettings set "$BMS_OVERVIEW" style-components 1
overview overview-style-dark "$STYLED"
gsettings set "$BMS_OVERVIEW" override-overview-component-style false
# Without the style the dash blurs again, live: its backdrop is not the wallpaper.
overview overview-style-off "($DASH | .blur_region != null and .blur_source == \"live\") and ($PANEL | .blur_region == null)"
gsettings reset "$BMS_OVERVIEW" style-components
gsettings reset "$BMS_OVERVIEW" override-overview-component-style
wait_for "$PANEL | .blur_region != null" "overview-style: the bar is blurred again"
# The date menu: clicking the clock opens a popover, an xdg popup of the
# bar's layer surface; it commits its own blur region.
POPUPS='[.layers[].popups[]?]'
# Click the middle of the bar, where the clock is, from the bar's own rect.
click_x="$(jq -r "$PANEL | .rect[0] + (.rect[2] / 2 | floor)" "$TUNA_COMPOSITOR_STATE")"
click_y="$(jq -r "$PANEL | .rect[1] + (.rect[3] / 2 | floor)" "$TUNA_COMPOSITOR_STATE")"
xdotool windowfocus --sync "$wid"
xdotool mousemove --window "$wid" "$click_x" "$click_y" click 1
wait_for "$POPUPS | any(.blur_region != null)" "datemenu: click at $click_x,$click_y opens a popup with a blur region"
capture datemenu
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers Escape
wait_for "$POPUPS | length == 0" "datemenu: Escape closes the popup"
# A notification: the banners layer commits a blur region while the
# banner shows. Urgency 2 and no timeout keep it up until closed.
BANNERS='.layers[] | select(.namespace == "tuna-shell-banners")'
# Notify needs the shell's own notification server on this bus.
for _ in $(seq 1 150); do
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.freedesktop.Notifications 2>/dev/null \
        | grep -q true && break
    sleep 0.2
done
gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
    --method org.freedesktop.DBus.NameHasOwner org.freedesktop.Notifications | grep -q true || {
    echo "shell blur: org.freedesktop.Notifications never had an owner (step: banner)" >&2
    exit 1
}
notified="$(gdbus call --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.Notify \
    "Tuna Blur Proof" 0 "" "Blur proof" "A banner over the stripes" '[]' \
    '{"urgency": <byte 2>}' 0)" || {
    echo "shell blur: Notify failed (step: banner)" >&2
    exit 1
}
# gdbus prints the id as `(uint32 N,)`; stripping non-digits would keep
# the 32 from the type as well ("321"), and CloseNotification would then
# silently ignore the unknown id while the banner stays up.
notification="$(printf '%s' "$notified" | sed -n 's/^.*uint32 \([0-9][0-9]*\).*$/\1/p')"
[ -n "$notification" ] || {
    echo "shell blur: Notify returned no id: $notified (step: banner)" >&2
    exit 1
}
wait_for "[$BANNERS | select(.blur_region != null)] | length == 1" "banner: tuna-shell-banners commits a region"
capture banner
# Blur my Shell's popup blur-notifications switch takes the region away.
gsettings set org.tuna.shell.blur-my-shell.popup blur-notifications false
wait_for "[$BANNERS | select(.blur_region != null)] | length == 0" "banner-off: the switch removes the region"
capture banner-off
gsettings reset org.tuna.shell.blur-my-shell.popup blur-notifications
gdbus call --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.CloseNotification "$notification" >/dev/null
wait_for "[$BANNERS | select(.blur_region != null)] | length == 0" "banner closed"
# Give the panel and popup deliberately different pipelines. The captured
# pixels prove each shell surface uses its own style through the wire and
# the compositor's blur composite.
PART_PIPELINES="{'pipeline_part_panel': {'name': <'Proof red panel'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_part_panel_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <1.0>}>}>, <{'type': <'color'>, 'id': <'effect_part_panel_color'>, 'params': <{'color': <(1.0, 0.0, 0.0, 1.0)>, 'blend_mode': <0>}>}>]>}, 'pipeline_part_popup': {'name': <'Proof green popup'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_part_popup_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <1.0>}>}>, <{'type': <'color'>, 'id': <'effect_part_popup_color'>, 'params': <{'color': <(0.0, 1.0, 0.0, 1.0)>, 'blend_mode': <0>}>}>]>}}"
gsettings set org.tuna.shell.blur-my-shell pipelines "$PART_PIPELINES"
gsettings set org.tuna.shell.blur-my-shell.panel pipeline-auto-mode false
gsettings set org.tuna.shell.blur-my-shell.panel pipeline pipeline_part_panel
gsettings set org.tuna.shell.blur-my-shell.popup pipeline-auto-mode false
gsettings set org.tuna.shell.blur-my-shell.popup pipeline pipeline_part_popup
wait_for "$PANEL | .blur_region != null and .blur_source == \"live\"" "part styles: panel blur region, live for its colour"
capture parts
click_x="$(jq -r "$PANEL | .rect[0] + (.rect[2] / 2 | floor)" "$TUNA_COMPOSITOR_STATE")"
click_y="$(jq -r "$PANEL | .rect[1] + (.rect[3] / 2 | floor)" "$TUNA_COMPOSITOR_STATE")"
xdotool windowfocus --sync "$wid"
xdotool mousemove --window "$wid" "$click_x" "$click_y" click 1
wait_for "$POPUPS | any(.blur_region != null)" "part styles: popup blur region"
capture parts-menu
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers Escape
wait_for "$POPUPS | length == 0" "part styles: date menu closed"
for schema in blur-my-shell.panel blur-my-shell.popup blur-my-shell; do
    gsettings reset-recursively "org.tuna.shell.$schema"
done
# A modal dialog, the run dialog (Alt+F2): its full-screen layer commits a
# region covering all of it, the dimmed screen behind the card.
DIALOG='.layers[] | select(.namespace == "tuna-run-dialog")'
COVERED='(([.blur_region[]? | .[2] * .[3]] | add // 0) >= .rect[2] * .rect[3])'
wait_for ".windows | length == 0" "dialog: no window open"
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers alt+F2
wait_for "[$DIALOG | select($COVERED)] | length == 1" "dialog: Alt+F2 opens the run dialog, its region covers its layer"
capture dialog
# The card keeps its own region: blur-dialogs is still on.
gsettings set org.tuna.shell.blur-my-shell.popup blur-behind-dialogs false
wait_for "[$DIALOG | $COVERED] == [false]" "dialog-off: the switch removes the backdrop's region, the dialog stays"
capture dialog-off
gsettings reset org.tuna.shell.blur-my-shell.popup blur-behind-dialogs
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers Escape
wait_for "[$DIALOG] | length == 0" "dialog: Escape closes the run dialog"
# The screenshot UI (Print): its window paints the frozen screen itself and
# GTK blurs that behind the panel, so the pixels tell, not a blur region.
# Closed between the captures, the first panel is not in the second's
# frozen picture.
SHOT='.layers[] | select(.namespace == "tuna-screenshot-ui")'
wait_for ".windows | length == 0" "screenshot: no window open"
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers Print
wait_for "[$SHOT] | length == 1" "screenshot: Print opens the screenshot UI"
capture screenshot
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers Escape
wait_for "[$SHOT] | length == 0" "screenshot: Escape closes the screenshot UI"
gsettings set org.tuna.shell.blur-my-shell.popup blur-screenshot false
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers Print
wait_for "[$SHOT] | length == 1" "screenshot-off: Print opens the screenshot UI again"
capture screenshot-off
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers Escape
wait_for "[$SHOT] | length == 0" "screenshot-off: Escape closes the screenshot UI"
gsettings reset org.tuna.shell.blur-my-shell.popup blur-screenshot
# The window switcher. GNOME binds no key to switch-windows, so bind one,
# and hold Control while its list shows, over a maximized striped window.
SWITCHER='.layers[] | select(.namespace == "tuna-shell-switcher")'
ICONS='.layers[] | select(.namespace == "tuna-shell-switcher-icons")'
gsettings set org.gnome.desktop.wm.keybindings switch-windows "['<Control>Tab']"
WAYLAND_DISPLAY=tuna-shell-blur python3 "$BREF/blur-client.py" stripes >"$OUT/shell-switched.log" 2>&1 &
client=$!
pids="$pids $client"
wait_for "(.focused as \$f | [.windows[] | select(.app_id == \"org.tuna.BlurProbe.Stripes\" and .id == \$f)] | length == 1)" "switcher: the striped window maps with the focus"
sleep 1
xdotool windowfocus --sync "$wid"
xdotool keydown Control_L
xdotool key Tab
wait_for "([$SWITCHER | select(.blur_region != null)] | length == 1) and ([$ICONS] | length == 1)" "switcher: Control+Tab opens the window switcher, its list commits a region"
capture switcher
gsettings set org.tuna.shell.blur-my-shell.popup blur-switchers false
wait_for "[$SWITCHER | .blur_region] == [null]" "switcher-off: the switch removes the region, the list stays"
capture switcher-off
gsettings reset org.tuna.shell.blur-my-shell.popup blur-switchers
xdotool keyup Control_L
wait_for "[$SWITCHER] | length == 0" "switcher: releasing Control closes the switcher"
gsettings reset org.gnome.desktop.wm.keybindings switch-windows
kill "$client"
wait_for ".windows | length == 0" "switcher: the striped window is gone"
# The resize popup: gnome-shell shows it only for an X11 window with resize
# increments. Alt+F8 resizes the focused window from its bottom right corner
# as the pointer moves, with no button held, until a click.
RESIZE='.layers[] | select(.namespace == "tuna-resize-popup")'
GRID='.windows[] | select(.x11_window_id != null)'
wait_for '.x11_display != null' "resize: XWayland is there"
DISPLAY="$(jq -r .x11_display "$TUNA_COMPOSITOR_STATE")" GDK_BACKEND=x11 \
    python3 "$BREF/x11-grid-client.py" >"$OUT/shell-grid.log" 2>&1 &
client=$!
pids="$pids $client"
wait_for "(.focused as \$f | [$GRID | select(.id == \$f)] | length == 1)" "resize: the X11 window maps with the focus"
xdotool windowfocus --sync "$wid"
xdotool mousemove --window "$wid" 1500 1000
xdotool key --clearmodifiers alt+F8
wait_for '.resize_popup.columns == 80 and .resize_popup.rows == 20' "resize: Alt+F8 starts a resize from 80 by 20"
xdotool mousemove --window "$wid" 1600 1040
xdotool mousemove --window "$wid" 1705 1105
wait_for '.resize_popup.columns == 100 and .resize_popup.rows == 25' "resize: the pointer makes it 100 by 25"
wait_for "[$RESIZE | select(.blur_region != null)] | length == 1" "resize: tuna-resize-popup commits a region"
capture resize
gsettings set org.tuna.shell.blur-my-shell.popup blur-resize-popups false
wait_for "[$RESIZE | .blur_region] == [null]" "resize-off: the switch removes the region, the popup stays"
capture resize-off
gsettings reset org.tuna.shell.blur-my-shell.popup blur-resize-popups
xdotool click 1
wait_for ".resize_popup == null and ([$RESIZE] | length == 0)" "resize: a click ends the resize and hides the popup"
kill "$client"
wait_for ".windows | length == 0" "resize: the X11 window is gone"
# Blur my Shell's panel static-blur, on by default: the bar shows the
# wallpaper blurred once, so a white window under it does not lighten it as
# it does the live blur. A wide sigma reaches further into the window.
static_is() { printf '%s' "$PANEL | .blur_region != null and .blur_source == \"$1\""; }
gsettings set org.tuna.shell.blur panel-opaque-near-windows false
gsettings set org.tuna.shell.blur-my-shell sigma 30
wait_for "$(static_is static)" "static-plain: the bar's blur is static by default"
capture static-plain
gsettings set org.tuna.shell.blur-my-shell.panel static-blur false
wait_for "$(static_is live)" "live-plain: the key makes the bar's blur live"
capture live-plain
WAYLAND_DISPLAY=tuna-shell-blur python3 "$BREF/blur-client.py" solid >"$OUT/shell-solid.log" 2>&1 &
client=$!
pids="$pids $client"
wait_for ".windows | any(.app_id == \"org.tuna.BlurProbe.Solid\")" "live-window: the white window maps"
wait_for "$(static_is live)" "live-window: the bar beside the window is still blurred, live"
capture live-window
gsettings reset org.tuna.shell.blur-my-shell.panel static-blur
wait_for "$(static_is static)" "static-window: the default makes the bar's blur static again"
capture static-window
kill "$client"
wait_for ".windows | length == 0" "static: the white window is gone"
gsettings reset org.tuna.shell.blur-my-shell sigma
gsettings reset org.tuna.shell.blur panel-opaque-near-windows
# Blur my Shell's power-saver key, on by default: the Power Saver profile
# turns every blur off, and it comes back live with the key false or with
# another profile.
PPD=org.freedesktop.UPower.PowerProfiles
power_profile() {
    gdbus call --system --dest "$PPD" --object-path /org/freedesktop/UPower/PowerProfiles \
        --method org.freedesktop.DBus.Properties.Set "$PPD" ActiveProfile "<'$1'>" >/dev/null || {
        echo "shell blur: could not set the power profile $1 (step: power-saver)" >&2
        return 1
    }
}
wait_for "$PANEL | .blur_region != null" "power-saver: the bar is blurred in the balanced profile"
power_profile power-saver
wait_for "$PANEL | .blur_region == null" "power-saver: the profile removes the bar's region"
capture power-saver
gsettings set org.tuna.shell.blur-my-shell power-saver false
wait_for "$PANEL | .blur_region != null" "power-saver-key-off: the key brings the bar's region back"
gdbus call --system --dest "$PPD" --object-path /org/freedesktop/UPower/PowerProfiles \
    --method org.freedesktop.DBus.Properties.Get "$PPD" ActiveProfile | grep -q "'power-saver'" || {
    echo "shell blur: the profile is not power-saver any more (step: power-saver-key-off)" >&2
    exit 1
}
capture power-saver-key-off
gsettings reset org.tuna.shell.blur-my-shell power-saver
wait_for "$PANEL | .blur_region == null" "power-saver: resetting the key removes the region again"
power_profile balanced
wait_for "$PANEL | .blur_region != null" "power-saver-over: the balanced profile brings the region back"
capture power-saver-over
# The on-screen keyboard: as in GNOME, the setting only lets it open; a
# tap into a focused text field asks for it. GTK 4.24 asks only for touch
# (gtktext.c gtk_text_click_gesture_released), never for a mouse click, so
# touch-ui makes the entry client take the pointer for one.
OSK='.layers[] | select(.namespace == "tuna-osk")'
ENTRY='.windows[] | select(.app_id == "org.tuna.BlurProbe.Entry")'
gsettings set org.gnome.desktop.a11y.applications screen-keyboard-enabled true
GTK_DEBUG=touch-ui GTK_IM_MODULE=wayland WAYLAND_DISPLAY=tuna-shell-blur \
    python3 "$BREF/blur-client.py" entry \
    >"$OUT/shell-entry.log" 2>&1 &
client=$!
pids="$pids $client"
wait_for "[$ENTRY] | length == 1" "osk: the entry window maps"
xdotool windowfocus --sync "$wid"
# GTK 4.24 sends show_input_panel after the tap's last commit, and it
# applies at the next one, which another tap makes: tap until it opens.
for _ in $(seq 1 10); do
    sleep 1
    ! jq -e "[$OSK] | length == 1" "$TUNA_COMPOSITOR_STATE" >/dev/null 2>&1 || break
    # The entry is in the middle of its window.
    entry_x="$(jq -r "$ENTRY | .rect[0] + (.rect[2] / 2 | floor)" "$TUNA_COMPOSITOR_STATE")"
    entry_y="$(jq -r "$ENTRY | .rect[1] + (.rect[3] / 2 | floor)" "$TUNA_COMPOSITOR_STATE")"
    xdotool mousemove --window "$wid" "$entry_x" "$entry_y" click 1
done
wait_for "[$OSK] | length == 1" "osk: tapping the entry opens the keyboard"
wait_for "[$OSK | select(.blur_region != null)] | length == 1" "osk: tuna-osk commits a region"
capture osk
gsettings set org.tuna.shell.blur-my-shell.popup blur-keyboard false
wait_for "[$OSK | .blur_region] == [null]" "osk-off: the switch removes the region, the keyboard stays"
capture osk-off
gsettings reset org.tuna.shell.blur-my-shell.popup blur-keyboard
wait_for "[$OSK | select(.blur_region != null)] | length == 1" "osk: the region is back with the switch"
# The whole blur off while the keyboard shows: its region goes too.
gsettings set org.tuna.shell.blur enabled false
wait_for "[$OSK | .blur_region] == [null]" "osk-disabled: disabling the blur removes the region, the keyboard stays"
capture osk-disabled
gsettings set org.gnome.desktop.a11y.applications screen-keyboard-enabled false
wait_for "[$OSK] | length == 0" "osk: the keyboard closes with the setting"
kill "$client"
wait_for ".windows | length == 0" "osk: the entry window is gone"
wait_for "$PANEL | .blur_region == null"
capture off-again
# The lock screen, last: nothing here has to unlock. Without pipelines it
# stays GNOME's, whatever Tuna's root sigma and brightness are.
gsettings set org.tuna.shell.blur enabled true
wait_for "$PANEL | .blur_region != null" "lock: the blur is on again"
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers super+l
wait_for '.locked == true and .lock_blur == null' "lock: Super+L locks, with no lock blur"
# The curtain lands, then a manual lock fades to black; moving the pointer
# (one of the two is a real motion) lights that off and opens no prompt.
wait_for '.transitions.manual_fade.phase | IN("lit", "off")' "lock: the curtain lands and the manual fade ends"
xdotool mousemove --window "$wid" 960 1000
xdotool mousemove --window "$wid" 961 1000
wait_for '.transitions.manual_fade.phase == "off"' "lock: pointer motion lights the manual fade off"
# capture_lock STEP: capture once the blur worker is done with the picture;
# the flat colour shows until then and the state does not tell.
capture_lock() {
    sleep 3
    capture "$1"
}
capture_lock lock
LOCK_PIPELINES="{'pipeline_lock': {'name': <'Proof dim lock'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_lock_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.3>}>}>]>}}"
gsettings set org.tuna.shell.blur-my-shell.lockscreen pipeline-auto-mode false
gsettings set org.tuna.shell.blur-my-shell.lockscreen pipeline pipeline_lock
gsettings set org.tuna.shell.blur-my-shell pipelines "$LOCK_PIPELINES"
wait_for '.locked and .lock_blur.sigma == 15 and (.lock_blur.brightness * 1000 | round) == 300' "lock-pipeline: the pipeline reaches the locked compositor"
capture_lock lock-pipeline
# A red colour effect on the same pipeline, over GNOME's brightness if it
# were not capped.
LOCK_TINTED="{'pipeline_lock': {'name': <'Proof dim lock'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_lock_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.3>}>}>, <{'type': <'color'>, 'id': <'effect_lock_color'>, 'params': <{'color': <(1.0, 0.0, 0.0, 0.8)>, 'blend_mode': <0>}>}>]>}}"
gsettings set org.tuna.shell.blur-my-shell pipelines "$LOCK_TINTED"
wait_for '.locked and .lock_effects.color_rgba_milli == [1000, 0, 0, 800]' "lock-effects: the colour reaches the locked compositor"
capture_lock lock-effects
gsettings set org.tuna.shell.blur-my-shell pipelines "$LOCK_PIPELINES"
wait_for '.locked and .lock_effects == null and .lock_blur != null' "lock-effects-off: removing the effect leaves the blur"
capture_lock lock-effects-off
gsettings set org.tuna.shell.blur-my-shell.lockscreen blur false
wait_for '.locked == true and .lock_blur == null' "lock-off: the switch brings GNOME's look back"
capture_lock lock-off
grep -h 'tuna-shell-gtk: shell blur' "$OUT/shell-compositor.log" >"$OUT/shell-blur-states.txt" || true
echo "shell blur done"
