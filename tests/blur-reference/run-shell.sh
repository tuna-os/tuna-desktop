#!/bin/sh
# Inside the blur reference container: Tuna's opt-in shell blur
# (org.tuna.shell.blur) on the candidate compositor and its GTK 4.24
# shell, nested on Xvfb at 1920x1200, scale 1, over a wallpaper of
# one-pixel black and white columns. It runs its own session bus: the
# shell and gsettings share one dconf, so every step changes the key live.
# Writes, in OUT, shell-<step>.png (the Xvfb frame) and shell-<step>.json
# (the compositor's layer surfaces with their committed blur regions):
#   off           key unset (GNOME 51's default)
#   off-overview  the overview open, key unset
#   on            enabled while the shell runs
#   overview      the overview open: GNOME's see-through bar, the dash
#   near          a maximized window reaches the bar
#   on-again      the window is gone
#   banner        a critical notification's banner (#1946)
#   banner-off    the same with Blur my Shell's blur-notifications off
#   date-menu     the date menu open from the bar's clock
#   dialog        the run dialog (Alt+F2) over its dimmed backdrop
#   dialog-behind-off  the same with blur-behind-dialogs off
#   screenshot    the screenshot UI (Print)
#   screenshot-square  the same with screenshot-corner-radius 0
#   lock-default, lock-pipeline, lock-off  the lock screen's blur as the
#                 compositor holds it: GNOME's, Blur my Shell's lockscreen
#                 pipeline, and that component's blur off
#   components-light, components-dark  the overview with Blur my Shell's
#                 style-components 0 and 1
#   static-empty  Dash to Dock's dock on (shown, no strut) and the bar kept
#                 blurred near windows: both blurred static (Blur my
#                 Shell's static-blur defaults), over the wallpaper only
#   static        a maximized solid white window under the dock
#   static-later  the same after pointer motion repainted frames (its
#                 json has the compositor's static_blur counters)
#   dynamic       static-blur off for the bar and the dock: the window
#                 shows through the dock's live blur
#   off-again     disabled while the shell runs
# plus shell-off.offset, the size the compositor log (the shell's
# WAYLAND_DEBUG=client requests among it) had when the key was set.
set -eu
# A session bus of its own, inside this throwaway container.
[ -n "${DBUS_SESSION_BUS_ADDRESS:-}" ] || exec dbus-run-session -- "$0" "$@"
OUT="${OUT:-/out}"
BREF="${BREF:-/bref}"
CANDIDATE="${CANDIDATE:-/candidate}"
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
# Writes while the shell runs wait until it has seen them (tuna_gsettings_set,
# tuna_gsettings_reset); sourced before the shell starts so it serves the probe.
# shellcheck disable=SC1091 # scripts/lib/tuna-settings.sh, mounted at /proof-lib
. /proof-lib/tuna-settings.sh
Xvfb "$DISPLAY" -screen 0 1920x1200x24 >"$OUT/shell-xvfb.log" 2>&1 &
pids="$!"
for _ in $(seq 1 50); do xdotool getdisplaygeometry >/dev/null 2>&1 && break; sleep 0.2; done
export TUNA_COMPOSITOR_STATE="$OUT/shell-state.json"
rm -f "$TUNA_COMPOSITOR_STATE"
# WAYLAND_DEBUG reaches the shell the compositor starts beside it; the
# compositor itself is the Wayland server and an X11 client here.
WAYLAND_DEBUG=client "$COMPOSITOR" --backend winit --width 1920 --height 1200 --scale 1 \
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
# wait_for TEST: poll the state file until the jq TEST holds (30 s).
wait_for() {
    for _ in $(seq 1 150); do
        jq -e "$1" "$TUNA_COMPOSITOR_STATE" >/dev/null 2>&1 && return 0
        sleep 0.2
    done
    echo "shell blur: never saw $1" >&2
    return 1
}
PANEL='.layers[] | select(.namespace == "tuna-panel")'
# capture STEP: the frame and the layer surfaces once the scene settled.
capture() {
    sleep 2
    scrot -o "$OUT/shell-$1.png"
    jq '{layers, lock_blur}' "$TUNA_COMPOSITOR_STATE" >"$OUT/shell-$1.json"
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
tuna_gsettings_set org.tuna.shell.blur enabled true
wait_for "$PANEL | .blur_region != null"
capture on
overview overview "($DASH | .blur_region != null) and ($PANEL | .blur_region == null)"
wait_for "$PANEL | .blur_region != null"
WAYLAND_DISPLAY=tuna-shell-blur python3 "$BREF/blur-client.py" stripes >"$OUT/shell-window.log" 2>&1 &
client=$!
pids="$pids $client"
wait_for ".windows | any(.app_id == \"org.tuna.BlurProbe.Stripes\")"
wait_for "$PANEL | .blur_region == null"
capture near
kill "$client"
wait_for ".windows | length == 0"
wait_for "$PANEL | .blur_region != null"
capture on-again
# The pop-ups (#1946). A critical banner stays until it is closed.
POPUP=org.tuna.shell.blur-my-shell.popup
BANNER='.layers[] | select(.namespace == "tuna-shell-banners")'
note="$(gdbus call --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications --method org.freedesktop.Notifications.Notify \
    blur-proof 0 '' 'Blur proof' 'A banner over the stripes' '[]' '{"urgency": <byte 2>}' 0 |
    sed -n 's/^(uint32 \([0-9]*\),)$/\1/p')"
wait_for "$BANNER | .blur_region != null"
capture banner
tuna_gsettings_set "$POPUP" blur-notifications false
wait_for "[$BANNER] | length > 0 and all(.blur_region == null)"
capture banner-off
tuna_gsettings_reset "$POPUP" blur-notifications
gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.CloseNotification "$note" >/dev/null
wait_for "[$BANNER] | all(.blur_region == null)"
# The date menu: a popup of the bar, from its clock in the middle.
xdotool mousemove --window "$wid" 960 16 click 1
wait_for '.layers | any(.parent == "tuna-panel" and .blur_region != null)'
capture date-menu
xdotool key --clearmodifiers Escape
wait_for '.layers | all(.parent != "tuna-panel")'
# A modal dialog's dimmed backdrop, then the dialog's card alone.
RUN='.layers[] | select(.namespace == "tuna-run-dialog")'
AREA='(.blur_region // [] | map(.[2] * .[3]) | add // 0)'
xdotool windowfocus --sync "$wid"
xdotool key --clearmodifiers alt+F2
wait_for "$RUN | $AREA == .rect[2] * .rect[3]"
capture dialog
tuna_gsettings_set "$POPUP" blur-behind-dialogs false
wait_for "$RUN | $AREA > 0 and $AREA < .rect[2] * .rect[3]"
capture dialog-behind-off
tuna_gsettings_reset "$POPUP" blur-behind-dialogs
xdotool key --clearmodifiers Escape
wait_for "[$RUN] | length == 0"
# The screenshot UI's panel: GNOME's 32 px corners, then square.
SHOT='.layers[] | select(.namespace == "tuna-screenshot-ui")'
xdotool key --clearmodifiers Print
wait_for "[$SHOT | select(.blur_region != null)] | length == 1"
capture screenshot
tuna_gsettings_set "$POPUP" override-corner-radii true
tuna_gsettings_set "$POPUP" screenshot-corner-radius 0
wait_for "[$SHOT | select(.blur_region != null) | .blur_region | length] == [1]"
capture screenshot-square
tuna_gsettings_reset "$POPUP" override-corner-radii
tuna_gsettings_reset "$POPUP" screenshot-corner-radius
xdotool key --clearmodifiers Escape
wait_for "[$SHOT] | length == 0"
# The lock screen's blur: GNOME's until Blur my Shell's lockscreen
# pipeline is set, and GNOME's again with that component's blur off.
LOCK=org.tuna.shell.blur-my-shell.lockscreen
capture lock-default
tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines \
    "{'pipeline_default': {'name': <'Default'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'e0'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.6>}>}>]>}, 'pipeline_lock': {'name': <'Lock'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'e1'>, 'params': <{'unscaled_radius': <50>, 'brightness': <0.5>}>}>]>}}"
tuna_gsettings_set "$LOCK" pipeline-auto-mode false
tuna_gsettings_set "$LOCK" pipeline pipeline_lock
wait_for '.lock_blur.sigma == 25'
capture lock-pipeline
tuna_gsettings_set "$LOCK" blur false
wait_for '.lock_blur.sigma == 20'
capture lock-off
for key in blur pipeline pipeline-auto-mode; do tuna_gsettings_reset "$LOCK" "$key"; done
tuna_gsettings_reset org.tuna.shell.blur-my-shell pipelines
# The overview's components in Blur my Shell's light and dark styles.
tuna_gsettings_set org.tuna.shell.blur-my-shell.overview style-components 0
overview components-light "$DASH | .blur_region != null"
tuna_gsettings_set org.tuna.shell.blur-my-shell.overview style-components 1
overview components-dark "$DASH | .blur_region != null"
tuna_gsettings_reset org.tuna.shell.blur-my-shell.overview style-components
wait_for "$PANEL | .blur_region != null"
# Blur my Shell's static blur: the dock over a white window. Windows
# cannot go under the bar (its strip is outside the work area), but they
# do under a dock that is always shown without a strut.
tuna_gsettings_set org.tuna.shell.blur panel-opaque-near-windows false
tuna_gsettings_set org.tuna.shell.dock intellihide false
tuna_gsettings_set org.tuna.shell.dock autohide false
tuna_gsettings_set org.tuna.shell.dock enabled true
wait_for "($DASH | .blur_region != null) and ($DASH | .blur_static) and ($PANEL | .blur_static)"
capture_state() {
    jq '{layers, windows: [.windows[] | {app_id, rect}], static_blur}' "$TUNA_COMPOSITOR_STATE" >"$OUT/shell-$1.json"
}
sleep 2
scrot -o "$OUT/shell-static-empty.png"
capture_state static-empty
WAYLAND_DISPLAY=tuna-shell-blur python3 "$BREF/blur-client.py" white >"$OUT/shell-white.log" 2>&1 &
client=$!
pids="$pids $client"
wait_for ".windows | any(.app_id == \"org.tuna.BlurProbe.White\")"
wait_for "$PANEL | .blur_region != null"
sleep 2
scrot -o "$OUT/shell-static.png"
capture_state static
# Frames drawn with the static blur (pointer motion repaints the cursor),
# with no new blurred copy and no live blur pass.
for x in 300 600 900 1200 900 600; do
    xdotool mousemove "$x" 600
    sleep 0.3
done
sleep 1
scrot -o "$OUT/shell-static-later.png"
capture_state static-later
tuna_gsettings_set org.tuna.shell.blur-my-shell.panel static-blur false
tuna_gsettings_set org.tuna.shell.blur-my-shell.dash-to-dock static-blur false
wait_for "($DASH | .blur_static | not) and ($PANEL | .blur_static | not)"
sleep 2
scrot -o "$OUT/shell-dynamic.png"
capture_state dynamic
kill "$client"
wait_for ".windows | length == 0"
tuna_gsettings_reset org.tuna.shell.blur-my-shell.panel static-blur
tuna_gsettings_reset org.tuna.shell.blur-my-shell.dash-to-dock static-blur
tuna_gsettings_reset org.tuna.shell.dock enabled
tuna_gsettings_set org.tuna.shell.blur enabled false
wait_for "$PANEL | .blur_region == null"
capture off-again
grep -h 'tuna-shell-gtk: shell blur' "$OUT/shell-compositor.log" >"$OUT/shell-blur-states.txt" || true
echo "shell blur done"
