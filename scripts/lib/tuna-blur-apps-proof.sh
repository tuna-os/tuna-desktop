# Sourced by tuna-gtk-shell-proof: the --blur-apps-only slice, Blur my
# Shell's applications blur (org.tuna.shell.blur-my-shell.applications at
# the extension's dconf path; docs/dock-and-blur.md). A maximized window
# of one-pixel stripes lies under a 15%-white translucent window that asks
# for no blur region, as Blueshell (Ghostty with a background opacity)
# does. Frames are blur-apps-<step>.png.
#   G-BLUR-APPS-OFF   GNOME 51's default: the shell blur off, the stripes
#                     show sharp through the translucent window
#   G-BLUR-APPS       org.tuna.shell.blur enabled live: the compositor
#                     blurs behind the whole Blueshell window (its stripes
#                     smooth out) and nowhere beside it, nor in the
#                     window's corners, which a client-decorated window
#                     draws rounded (#1871)
#   G-BLUR-APPS-LIST  out of the whitelist the window is sharp again;
#                     enable-all blurs it, the blacklist wins over that
#   G-BLUR-APPS-OVERVIEW  over a striped wallpaper, the Blueshell window's
#                     overview preview shows the stripes sharp by default;
#                     Blur my Shell's blur-on-overview, set live with the
#                     overview open, smooths them, unless the window is off
#                     the whitelist
#   G-BLUR-APPS-OFFLOAD  a window laid out as GTK lays out a maximized
#                     window with offloaded content (#2121): a transparent
#                     toplevel over a striped subsurface placed below it.
#                     The window is blurred behind and its stripes stay
#                     sharp: the blur sits beneath the lowest subsurface,
#                     not over it
#   G-BLUR-STYLE      Blur my Shell's brightness 0.5 darkens the blurred
#                     backdrop behind the window, and sigma 30 blurs with
#                     radius 60, still smooth
#   G-BLUR-PIPELINE   Blur my Shell 2's pipelines (himachal's owner's)
#                     win over the root sigma: the top bar's dark
#                     pipeline, dual Kawase radius 30 at brightness 0.6,
#                     still smooth
#   G-BLUR-APPS-PIPELINE  the applications part's own pipeline, set live:
#                     a half-red tint shows behind the Blueshell window
#                     while the bar keeps pipeline_default; a pipeline
#                     that does not exist is pipeline_default again
#   G-BLUR-APPS-REFRACTION  a pipeline of refraction alone behind the
#                     window: raising its strength from 0 to 1 live bends
#                     the stripes along the window's edge, while its centre
#                     stays as it was, sharp; then backdrop_zoom, the
#                     lighting and `reach` each change pixels, live
#   G-BLUR-OVERVIEW   the overview's backdrop is the wallpaper blurred
#                     with the overview's pipeline (sigma 15, brightness
#                     0.6); Blur my Shell's overview switch or Tuna's
#                     overview key turns it back to GNOME's flat grey

# Before the shell starts: Tuna's schema beside the proof's fixtures.
blur_apps_setup() {
    mkdir -p "$ARTIFACTS/schemas"
    cp "$ROOT/share/glib-2.0/schemas/org.tuna.shell.gschema.xml" "$ARTIFACTS/schemas/"
    glib-compile-schemas --strict "$ARTIFACTS/schemas" ||
        fail G-BLUR-APPS-OFF "org.tuna.shell.gschema.xml does not compile"
    GSETTINGS_SCHEMA_DIR="$ARTIFACTS/schemas${GSETTINGS_SCHEMA_DIR:+:$GSETTINGS_SCHEMA_DIR}"
    export GSETTINGS_SCHEMA_DIR
    gsettings reset-recursively org.tuna.shell.blur
    gsettings reset-recursively org.tuna.shell.blur-my-shell.applications
    gsettings reset-recursively org.tuna.shell.blur-my-shell
    gsettings reset-recursively org.tuna.shell.blur-my-shell.panel
    gsettings reset-recursively org.tuna.shell.blur-my-shell.overview
}

# Blur my Shell 2's pipelines as himachal's owner's GNOME session holds
# them (the default dark one, a migrated radius 60 and a light one).
BLUR_PIPELINES="{'pipeline_default': {'name': <'Default'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_000000000000'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.6>}>}>]>}, 'pipeline_migrated_dynamic_blur': {'name': <'Migrated dynamic blur'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_migrated_dynamic_blur'>, 'params': <{'unscaled_radius': <60>, 'brightness': <0.6>}>}>]>}, 'pipeline_default_light': {'name': <'Default (Light mode)'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_default_light_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <1>}>}>, <{'type': <'color'>, 'id': <'effect_default_light_color'>, 'params': <{'color': <(1.0, 1.0, 1.0, 0.5)>, 'blend_mode': <3>}>}>]>}}"

# blur_apps_luma STEP: the mean grey inside the translucent window in the
# frame blur_apps_steps saved for STEP.
blur_apps_luma() {
    "$PY" - "$ARTIFACTS/blur-apps-$1.png" "$(jq -c "[$BLUR_APP | .rect] | first" "$ARTIFACTS/blur-apps-$1.json")" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("L")
x, y, w, h = json.loads(sys.argv[2])
inset = 40
values = [image.getpixel((px, py)) for py in range(y + inset, y + h - inset, 4)
          for px in range(x + inset, x + w - inset, 4)]
print(round(sum(values) / len(values), 1))
PY
}

# A pipeline for application windows alone: BLUR_PIPELINES and one that
# tints the blurred backdrop half red (blend mode 0, Normal).
BLUR_PIPELINES_RED="${BLUR_PIPELINES%\}}, 'pipeline_apps_red': {'name': <'Red'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_apps_red_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.6>}>}>, <{'type': <'color'>, 'id': <'effect_apps_red_color'>, 'params': <{'color': <(1.0, 0.0, 0.0, 0.5)>, 'blend_mode': <0>}>}>]>}}"

# blur_apps_redness STEP: how far the mean red inside the translucent
# window is over its mean green, in the frame blur_apps_steps saved for
# STEP: 0 for the grey stripes, about 108 under the half-red tint (which
# the window's 15% white thins).
blur_apps_redness() {
    "$PY" - "$ARTIFACTS/blur-apps-$1.png" "$(jq -c "[$BLUR_APP | .rect] | first" "$ARTIFACTS/blur-apps-$1.json")" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
x, y, w, h = json.loads(sys.argv[2])
inset = 40
values = [image.getpixel((px, py)) for py in range(y + inset, y + h - inset, 4)
          for px in range(x + inset, x + w - inset, 4)]
print(round(sum(r - g for r, g, _ in values) / len(values), 1))
PY
}

# blur_apps_tint STEP red|grey: the blurred window's colour in a new frame
# STEP. The state file has no per-part style, so the frame alone tells;
# it is taken again for a few seconds while the live change lands.
blur_apps_tint() {
    for _ in 1 2 3 4 5; do
        blur_apps_expect G-BLUR-APPS-PIPELINE "$1" blurred
        blur_apps_red="$(blur_apps_redness "$1")" ||
            fail G-BLUR-APPS-PIPELINE "could not sample the $1 frame's colour"
        "$PY" -c 'import sys; red = float(sys.argv[1]); sys.exit(0 if (red > 60 if sys.argv[2] == "red" else abs(red) < 10) else 1)' \
            "$blur_apps_red" "$2" && return 0
    done
    return 1
}

# blur_apps_glass STRENGTH [ZOOM] [PARAMS]: BLUR_PIPELINES and one of
# refraction alone, unblurred and untinted, whose lens is 32 px wide, with
# any further PARAMS (", 'key': <value>").
blur_apps_glass() {
    printf '%s' "${BLUR_PIPELINES%\}}, 'pipeline_apps_glass': {'name': <'Glass'>, 'effects': <[<{'type': <'refraction'>, 'id': <'effect_apps_glass'>, 'params': <{'strength': <$1>, 'backdrop_zoom': <${2:-1.0}>, 'edge_size': <32>, 'blur_radius': <0>, 'tint': <0>${3:-}}>}>]>}}"
}

# blur_apps_bend FROM TO: the mean absolute grey difference between the
# frames blur_apps_steps saved for FROM and TO, first in the 12 pixels
# inside the translucent window's left edge at mid-height, then in its
# centre, 60 pixels or more from every edge. The lens (background_blur.rs)
# moves one-pixel stripes by 12 to 31 pixels at the edge, which differs by
# about 128 through the window's 15% white, and by nothing past 32 pixels.
blur_apps_bend() {
    "$PY" - "$ARTIFACTS/blur-apps-$1.png" "$ARTIFACTS/blur-apps-$2.png" \
        "$(jq -c "[$BLUR_APP | .rect] | first" "$ARTIFACTS/blur-apps-$2.json")" <<'PY'
import json, sys
from PIL import Image
before, after = (Image.open(path).convert("L") for path in sys.argv[1:3])
x, y, w, h = json.loads(sys.argv[3])
def difference(xs, ys):
    values = [abs(before.getpixel((px, py)) - after.getpixel((px, py))) for py in ys for px in xs]
    return sum(values) / len(values)
middle = y + h // 2
edge = difference(range(x, x + 12), range(middle - 10, middle + 10))
centre = difference(range(x + 60, x + w - 60), range(y + 60, y + h - 60, 4))
print(f"{edge:.1f} {centre:.1f}")
PY
}

# blur_apps_glass_frame STEP [FROM]: a new frame STEP whose stripes are
# sharp inside the window and, with FROM, bent along its edge alone since
# that frame. Taken again for a few seconds while the live change lands,
# as blur_apps_tint does.
blur_apps_glass_frame() {
    blur_apps_edge=0 blur_apps_centre=0
    for _ in 1 2 3 4 5; do
        sleep 1
        blur_apps_seen="$(blur_apps_steps "$1")" ||
            fail G-BLUR-APPS-REFRACTION "could not sample the $1 frame"
        blur_apps_inside=${blur_apps_seen%% *}
        if [ -n "${2:-}" ]; then
            blur_apps_seen="$(blur_apps_bend "$2" "$1")" ||
                fail G-BLUR-APPS-REFRACTION "could not compare the $2 and $1 frames"
            blur_apps_edge=${blur_apps_seen%% *}
            blur_apps_centre=${blur_apps_seen##* }
        fi
        "$PY" -c 'import sys
inside, edge, centre = map(float, sys.argv[1:4])
sys.exit(0 if inside > 128 and (not sys.argv[4] or edge > 40 and centre < 4) else 1)' \
            "$blur_apps_inside" "$blur_apps_edge" "$blur_apps_centre" "${2:-}" && return 0
    done
    return 1
}

BLUR_APP='.windows[] | select(.app_id == "org.tunaos.blueshell")'

# blur_apps_steps STEP: the mean step between neighbouring pixels inside
# the translucent window (away from its edges) and beside it, in frame
# STEP. One-pixel stripes step by about 255 (about 217 through the 15%
# white), blurred they smooth out.
blur_apps_steps() {
    scrot -o "$ARTIFACTS/blur-apps-$1.png" >/dev/null
    snapshot_state "$CSTATE" "$ARTIFACTS/blur-apps-$1.json"
    "$PY" - "$ARTIFACTS/blur-apps-$1.png" "$(jq -c "[$BLUR_APP | .rect] | first" "$ARTIFACTS/blur-apps-$1.json")" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("L")
x, y, w, h = json.loads(sys.argv[2])
inset = 40
def step(x0, y0, x1, y1):
    steps = [abs(image.getpixel((px + 1, py)) - image.getpixel((px, py)))
             for py in range(y0, y1, 4) for px in range(x0, x1 - 1)]
    return sum(steps) / len(steps)
inside = step(x + inset, y + inset, x + w - inset, y + h - inset)
beside = step(max(0, x - 3 * inset), y + inset, x - inset, y + h - inset)
print(f"{inside:.1f} {beside:.1f}")
PY
}

# blur_apps_corner STEP: the mean step between neighbouring pixels in
# the top-left and top-right 6x3 pixels of the translucent window, in the
# frame blur_apps_steps saved for STEP: outside the rounded blur region
# (background_effect::frame_region, 15px corners), so sharp stripes.
blur_apps_corner() {
    "$PY" - "$ARTIFACTS/blur-apps-$1.png" "$(jq -c "[$BLUR_APP | .rect] | first" "$ARTIFACTS/blur-apps-$1.json")" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("L")
x, y, w, h = json.loads(sys.argv[2])
steps = [abs(image.getpixel((px + 1, py)) - image.getpixel((px, py)))
         for py in range(y, y + 3)
         for x0 in (x, x + w - 7)
         for px in range(x0, x0 + 6)]
print(round(sum(steps) / len(steps), 1))
PY
}

# blur_apps_preview STEP sharp|blurred: the contrast (brightest less darkest
# pixel) along rows inside the Blueshell window's overview preview in a new
# frame STEP. The stripes of the wallpaper behind it keep it over 150, blur
# takes it under 60. Taken again for a few seconds while a change lands.
blur_apps_preview() {
    blur_apps_contrast=
    for _ in 1 2 3 4 5; do
        sleep 1
        scrot -o "$ARTIFACTS/blur-apps-$1.png" >/dev/null
        snapshot_state "$CSTATE" "$ARTIFACTS/blur-apps-$1.json"
        blur_apps_contrast="$("$PY" - "$ARTIFACTS/blur-apps-$1.png" \
            "$(jq -c '[.previews[] | select(.app_id == "org.tunaos.blueshell") | .rect] | first' "$ARTIFACTS/blur-apps-$1.json")" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("L")
x, y, w, h = (round(v) for v in json.loads(sys.argv[2]))
rows = []
for py in range(y + h // 4, y + h * 3 // 4, 4):
    row = [image.getpixel((px, py)) for px in range(x + w // 5, x + w * 4 // 5)]
    rows.append(max(row) - min(row))
print(round(sum(rows) / len(rows)))
PY
)" || return 1
        case "$2" in
            sharp) [ "$blur_apps_contrast" -gt 150 ] && return 0 ;;
            blurred) [ "$blur_apps_contrast" -lt 60 ] && return 0 ;;
        esac
    done
    return 1
}

blur_apps_overview_gate() {
    "$PY" - "$ARTIFACTS/blur-apps-wallpaper.png" <<'PY' ||
import sys
from PIL import Image, ImageDraw
image = Image.new("L", (1920, 1080), 0)
draw = ImageDraw.Draw(image)
for x in range(0, 1920, 16):
    draw.rectangle([x, 0, x + 7, 1079], fill=255)
image.save(sys.argv[1])
PY
        fail G-BLUR-APPS-OVERVIEW "could not draw the striped wallpaper"
    for key in picture-uri picture-uri-dark; do
        tuna_gsettings_set org.gnome.desktop.background "$key" "file://$ARTIFACTS/blur-apps-wallpaper.png"
    done
    cstate "$BLUR_APP | .blur_behind" "Blueshell blurred before the overview" ||
        fail G-BLUR-APPS-OVERVIEW "Blueshell is not blurred behind"
    cstate '.overview_window_blur == false' "blur-on-overview off by default" ||
        fail G-BLUR-APPS-OVERVIEW "blur-on-overview is on though unset"
    xdotool key Super_L
    cstate '.overview_open and .overview_progress == 1 and any(.previews[]; .app_id == "org.tunaos.blueshell")' "Blueshell's preview" 10 ||
        fail G-BLUR-APPS-OVERVIEW "the overview showed no preview of the Blueshell window"
    blur_apps_preview overview-off sharp ||
        fail G-BLUR-APPS-OVERVIEW "contrast $blur_apps_contrast in the preview with blur-on-overview unset (want > 150, sharp)"
    blur_apps_sharp=$blur_apps_contrast
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications blur-on-overview true
    cstate '.overview_window_blur == true' "blur-on-overview set live" ||
        fail G-BLUR-APPS-OVERVIEW "the compositor did not take blur-on-overview"
    blur_apps_preview overview-on blurred ||
        fail G-BLUR-APPS-OVERVIEW "contrast $blur_apps_contrast in the preview with blur-on-overview (want < 60, blurred)"
    blur_apps_smooth=$blur_apps_contrast
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications whitelist "['com.mitchellh.ghostty']"
    cstate "$BLUR_APP | .blur_behind == false" "out of the whitelist in the overview" ||
        fail G-BLUR-APPS-OVERVIEW "a window off the whitelist stayed blurred"
    blur_apps_preview overview-unlisted sharp ||
        fail G-BLUR-APPS-OVERVIEW "contrast $blur_apps_contrast in an unlisted window's preview (want > 150, sharp)"
    tuna_gsettings_reset org.tuna.shell.blur-my-shell.applications whitelist
    tuna_gsettings_reset org.tuna.shell.blur-my-shell.applications blur-on-overview
    cstate '.overview_window_blur == false' "blur-on-overview reset" ||
        fail G-BLUR-APPS-OVERVIEW "the compositor kept blur-on-overview after its reset"
    xdotool key Super_L
    cstate '(.overview_open | not) and .overview_progress == 0' "overview closed" 10 ||
        fail G-BLUR-APPS-OVERVIEW "the overview stayed open"
    for key in picture-uri picture-uri-dark; do
        tuna_gsettings_reset org.gnome.desktop.background "$key"
    done
    pass G-BLUR-APPS-OVERVIEW "the Blueshell window's overview preview shows the striped wallpaper sharp by default (contrast $blur_apps_sharp), blurred with blur-on-overview set live ($blur_apps_smooth), and sharp once the window is off the whitelist"
}

# blur_apps_expect GATE STEP blurred|sharp: the frame's verdict.
blur_apps_expect() {
    sleep 1
    blur_apps_seen="$(blur_apps_steps "$2")" || fail "$1" "could not sample the $2 frame"
    blur_apps_inside=${blur_apps_seen%% *}
    blur_apps_beside=${blur_apps_seen##* }
    set -- "$1" "$2" "$3" "$blur_apps_inside" "$blur_apps_beside"
    case "$3" in
        blurred) "$PY" -c 'import sys; sys.exit(0 if float(sys.argv[1]) < 16 and float(sys.argv[2]) > 128 else 1)' "$4" "$5" ||
            fail "$1" "$2: mean step $4 inside the window (want < 16, blurred), $5 beside it (want > 128)" ;;
        sharp) "$PY" -c 'import sys; sys.exit(0 if float(sys.argv[1]) > 128 and float(sys.argv[2]) > 128 else 1)' "$4" "$5" ||
            fail "$1" "$2: mean step $4 inside the window (want > 128, sharp), $5 beside it" ;;
    esac
    blur_apps_last="$4 inside, $5 beside"
}

blur_apps_gates() {
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-blur-app-window.py" stripes \
        >"$ARTIFACTS/blur-apps-stripes.log" 2>&1 &
    blur_apps_stripes=$!
    cstate '.windows | any(.app_id == "org.tuna.BlurProbe.Stripes")' "stripes window" ||
        fail G-BLUR-APPS-OFF "the stripes window never mapped"
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-blur-app-window.py" translucent org.tunaos.blueshell \
        >"$ARTIFACTS/blur-apps-blueshell.log" 2>&1 &
    blur_apps_window=$!
    cstate "[$BLUR_APP] | length == 1" "Blueshell window" ||
        fail G-BLUR-APPS-OFF "the translucent window never mapped"
    cstate ".focused == ([$BLUR_APP | .id] | first) and ($BLUR_APP | .blur_region == null)" "translucent window on top, no region of its own" ||
        fail G-BLUR-APPS-OFF "the translucent window is not focused, or asked for a region itself"
    jq -e "$BLUR_APP | .blur_behind == false" "$CSTATE" >/dev/null ||
        fail G-BLUR-APPS-OFF "the window is blurred behind with the shell blur off"
    jq -e '.overview_blur == null' "$CSTATE" >/dev/null ||
        fail G-BLUR-APPS-OFF "the overview's backdrop is blurred with the shell blur off"
    blur_apps_expect G-BLUR-APPS-OFF off sharp
    pass G-BLUR-APPS-OFF "with org.tuna.shell.blur unset nothing is blurred behind the translucent Blueshell window ($blur_apps_last)"

    tuna_gsettings_set org.tuna.shell.blur enabled true
    cstate "$BLUR_APP | .blur_behind == false" "applications blur off by default" ||
        fail G-BLUR-APPS "the shell blur alone blurred behind Blueshell; applications blur is off by default, as in Blur my Shell"
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications blur true
    cstate "$BLUR_APP | .blur_behind" "Blueshell blurred behind" ||
        fail G-BLUR-APPS "enabling the shell blur did not blur behind Blueshell"
    blur_apps_expect G-BLUR-APPS on blurred
    blur_apps_bright="$(blur_apps_luma on)"
    blur_apps_corner_step="$(blur_apps_corner on)" || fail G-BLUR-APPS "could not sample the window's corners"
    "$PY" -c 'import sys; sys.exit(0 if float(sys.argv[1]) > 128 else 1)' "$blur_apps_corner_step" ||
        fail G-BLUR-APPS "mean step $blur_apps_corner_step in the window's corners (want > 128, sharp): the blur fills the square frame past the rounded corners"
    pass G-BLUR-APPS "off by default as in Blur my Shell; turned on live, the compositor blurs behind the whole Blueshell window, which asked for no region ($blur_apps_last), and not in its rounded-off corners (step $blur_apps_corner_step)"

    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications whitelist "['com.mitchellh.ghostty']"
    cstate "$BLUR_APP | .blur_behind == false" "out of the whitelist" ||
        fail G-BLUR-APPS-LIST "a window off the whitelist stayed blurred"
    blur_apps_expect G-BLUR-APPS-LIST unlisted sharp
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications enable-all true
    cstate "$BLUR_APP | .blur_behind" "enable-all" ||
        fail G-BLUR-APPS-LIST "enable-all did not blur the window"
    blur_apps_expect G-BLUR-APPS-LIST all blurred
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications blacklist "['Blueshell']"
    cstate "$BLUR_APP | .blur_behind == false" "blacklisted" ||
        fail G-BLUR-APPS-LIST "the blacklist did not win over enable-all"
    blur_apps_expect G-BLUR-APPS-LIST blacklisted sharp
    gsettings reset-recursively org.tuna.shell.blur-my-shell.applications
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications blur true
    pass G-BLUR-APPS-LIST "off the whitelist the window is sharp, enable-all blurs it and the blacklist entry 'Blueshell' (its id's last part) wins over that"

    blur_apps_overview_gate

    cstate "$BLUR_APP | .blur_behind" "Blueshell blurred again" ||
        fail G-BLUR-STYLE "resetting the lists did not blur Blueshell again"
    tuna_gsettings_set org.tuna.shell.blur-my-shell brightness 0.5
    cstate "$BLUR_APP | .blur_style.brightness == 0.5" "brightness 0.5 applied" ||
        fail G-BLUR-STYLE "the compositor did not take brightness 0.5"
    blur_apps_expect G-BLUR-STYLE dimmed blurred
    blur_apps_dim="$(blur_apps_luma dimmed)"
    "$PY" -c 'import sys; b, d = map(float, sys.argv[1:]); sys.exit(0 if d < b - 30 else 1)' "$blur_apps_bright" "$blur_apps_dim" ||
        fail G-BLUR-STYLE "brightness 0.5 left the window's backdrop at grey $blur_apps_dim (it was $blur_apps_bright)"
    tuna_gsettings_set org.tuna.shell.blur-my-shell sigma 30
    cstate "$BLUR_APP | .blur_style.radius == 60" "sigma 30 applied" ||
        fail G-BLUR-STYLE "the compositor did not blur with radius 60 for sigma 30"
    blur_apps_expect G-BLUR-STYLE sigma-30 blurred
    pass G-BLUR-STYLE "brightness 0.5 darkens the blurred backdrop from grey $blur_apps_bright to $blur_apps_dim; sigma 30 blurs with radius 60 ($blur_apps_last)"

    # Pipelines (Blur my Shell 2) win over the root sigma 30 and
    # brightness 0.5 still set: the top bar's dark pipeline.
    tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines "$BLUR_PIPELINES"
    cstate "$BLUR_APP | .blur_style.radius == 30 and (.blur_style.brightness * 1000 | round) == 600" "pipeline_default applied" ||
        fail G-BLUR-PIPELINE "the compositor did not take pipeline_default's radius 30 and brightness 0.6 over sigma 30"
    blur_apps_expect G-BLUR-PIPELINE pipeline blurred
    # Without auto mode the bar's own pipeline: the migrated radius 60.
    tuna_gsettings_set org.tuna.shell.blur-my-shell.panel pipeline-auto-mode false
    tuna_gsettings_set org.tuna.shell.blur-my-shell.panel pipeline pipeline_migrated_dynamic_blur
    cstate "$BLUR_APP | .blur_style.radius == 60" "the bar's own pipeline" ||
        fail G-BLUR-PIPELINE "the bar's pipeline_migrated_dynamic_blur did not give radius 60"
    gsettings reset-recursively org.tuna.shell.blur-my-shell.panel
    cstate "$BLUR_APP | .blur_style.radius == 30" "auto mode again" ||
        fail G-BLUR-PIPELINE "auto mode did not bring the dark pipeline back"
    pass G-BLUR-PIPELINE "Blur my Shell's pipelines win over the root sigma: the bar's dark pipeline (pipeline_default) blurs with radius 30 at brightness 0.6, its own pipeline without auto mode with radius 60 ($blur_apps_last)"

    # Application windows' own pipeline, while the bar keeps its default.
    tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines "$BLUR_PIPELINES_RED"
    blur_apps_tint apps-default grey ||
        fail G-BLUR-APPS-PIPELINE "red is $blur_apps_red over green behind the window before its pipeline was chosen (want about 0)"
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline-auto-mode false
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline pipeline_apps_red
    blur_apps_tint apps-red red ||
        fail G-BLUR-APPS-PIPELINE "red is only $blur_apps_red over green behind the window with pipeline_apps_red (want > 60)"
    blur_apps_red_seen=$blur_apps_red
    cstate "$BLUR_APP | .blur_style.radius == 30 and (.blur_style.brightness * 1000 | round) == 600" "the bar still on pipeline_default" ||
        fail G-BLUR-APPS-PIPELINE "the applications pipeline changed the top bar's style"
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline pipeline_missing
    blur_apps_tint apps-missing grey ||
        fail G-BLUR-APPS-PIPELINE "red is $blur_apps_red over green behind the window with a pipeline that does not exist (want pipeline_default's grey)"
    # `reach` alone changes, live: it widens the 32 px lens to 200 px,
    # which bends the left edge much further.
    tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines \
        "$(blur_apps_glass 1.0 2.0 ", 'fresnel_angle': <-90.0>, 'fresnel_width': <6.0>, 'reach': <200>")"
    blur_apps_reached=0
    for _ in 1 2 3 4 5; do
        sleep 1
        blur_apps_steps glass-reach >/dev/null ||
            fail G-BLUR-APPS-REFRACTION "could not sample the glass-reach frame"
        blur_apps_seen="$(blur_apps_bend glass-lit glass-reach)" ||
            fail G-BLUR-APPS-REFRACTION "could not compare the glass-lit and glass-reach frames"
        blur_apps_reached=${blur_apps_seen%% *}
        "$PY" -c 'import sys; sys.exit(0 if float(sys.argv[1]) > 10 else 1)' "$blur_apps_reached" && break
    done
    "$PY" -c 'import sys; sys.exit(0 if float(sys.argv[1]) > 10 else 1)' "$blur_apps_reached" ||
        fail G-BLUR-APPS-REFRACTION "reach 200 changed the window's left edge by $blur_apps_reached (want > 10)"
    for key in pipeline pipeline-auto-mode; do
        tuna_gsettings_reset org.tuna.shell.blur-my-shell.applications "$key"
    done
    pass G-BLUR-APPS-PIPELINE "the applications part's own pipeline, set live, tints the backdrop behind the Blueshell window (red $blur_apps_red_seen over green, still blurred) with the bar on pipeline_default; a pipeline that does not exist draws pipeline_default's grey ($blur_apps_red)"

    # Refraction alone, its strength raised live.
    tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines "$(blur_apps_glass 0.0)"
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline-auto-mode false
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline pipeline_apps_glass
    blur_apps_glass_frame glass-flat ||
        fail G-BLUR-APPS-REFRACTION "mean step $blur_apps_inside inside the window with refraction of strength 0 and no blur (want > 128, sharp)"
    tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines "$(blur_apps_glass 1.0)"
    blur_apps_glass_frame glass-bent glass-flat ||
        fail G-BLUR-APPS-REFRACTION "strength 1 changed the window's left edge by $blur_apps_edge (want > 40) and its centre by $blur_apps_centre (want < 4), with mean step $blur_apps_inside inside (want > 128, sharp)"
    blur_apps_bent_edge=$blur_apps_edge blur_apps_bent_centre=$blur_apps_centre
    blur_apps_bent_step=$blur_apps_inside
    # backdrop_zoom alone changes, live: 2 magnifies the one-pixel stripes
    # in the centre, which the lens at zoom 1 left as they were.
    tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines "$(blur_apps_glass 1.0 2.0)"
    blur_apps_zoomed=0
    for _ in 1 2 3 4 5; do
        sleep 1
        blur_apps_steps glass-zoomed >/dev/null ||
            fail G-BLUR-APPS-REFRACTION "could not sample the glass-zoomed frame"
        blur_apps_seen="$(blur_apps_bend glass-bent glass-zoomed)" ||
            fail G-BLUR-APPS-REFRACTION "could not compare the glass-bent and glass-zoomed frames"
        blur_apps_zoomed=${blur_apps_seen##* }
        "$PY" -c 'import sys; sys.exit(0 if float(sys.argv[1]) > 40 else 1)' "$blur_apps_zoomed" && break
    done
    "$PY" -c 'import sys; sys.exit(0 if float(sys.argv[1]) > 40 else 1)' "$blur_apps_zoomed" ||
        fail G-BLUR-APPS-REFRACTION "backdrop_zoom 2 changed the window's centre by $blur_apps_zoomed (want > 40)"
    # The lighting alone changes, live: a wide glare from the left
    # (the default comes from the top) lights the left edge only.
    tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines \
        "$(blur_apps_glass 1.0 2.0 ", 'fresnel_angle': <-90.0>, 'fresnel_width': <6.0>")"
    blur_apps_lit=0 blur_apps_lit_centre=0
    for _ in 1 2 3 4 5; do
        sleep 1
        blur_apps_steps glass-lit >/dev/null ||
            fail G-BLUR-APPS-REFRACTION "could not sample the glass-lit frame"
        blur_apps_seen="$(blur_apps_bend glass-zoomed glass-lit)" ||
            fail G-BLUR-APPS-REFRACTION "could not compare the glass-zoomed and glass-lit frames"
        blur_apps_lit=${blur_apps_seen%% *}
        blur_apps_lit_centre=${blur_apps_seen##* }
        "$PY" -c 'import sys; sys.exit(0 if float(sys.argv[1]) > 3 else 1)' "$blur_apps_lit" && break
    done
    "$PY" -c 'import sys; e, c = map(float, sys.argv[1:]); sys.exit(0 if e > 3 and c < 4 else 1)' \
        "$blur_apps_lit" "$blur_apps_lit_centre" ||
        fail G-BLUR-APPS-REFRACTION "lighting from the left changed the window's left edge by $blur_apps_lit (want > 3) and its centre by $blur_apps_lit_centre (want < 4)"
    for key in pipeline pipeline-auto-mode; do
        tuna_gsettings_reset org.tuna.shell.blur-my-shell.applications "$key"
    done
    tuna_gsettings_set org.tuna.shell.blur-my-shell pipelines "$BLUR_PIPELINES"
    pass G-BLUR-APPS-REFRACTION "raising an applications pipeline's refraction from strength 0 to 1 live bends the stripes along the Blueshell window's left edge (mean difference $blur_apps_bent_edge) and leaves its centre as it was ($blur_apps_bent_centre), sharp (step $blur_apps_bent_step); backdrop_zoom 2, set live, then magnifies the centre (mean difference $blur_apps_zoomed); fresnel_angle -90 with fresnel_width 6 then lights the left edge (mean difference $blur_apps_lit) and not the centre ($blur_apps_lit_centre); reach 200 then changes the left edge (mean difference $blur_apps_reached)"

    cstate '.overview_blur.sigma == 15 and (.overview_blur.brightness * 1000 | round) == 600' "overview blur from its pipeline" ||
        fail G-BLUR-OVERVIEW "the overview's backdrop did not take the overview pipeline's sigma 15 and brightness 0.6"
    xdotool key Super_L
    if cstate '.overview_open and .overview_progress == 1' "overview open" 10; then
        sleep 1
        scrot -o "$ARTIFACTS/blur-apps-overview.png" >/dev/null
        xdotool key Super_L
        cstate '.overview_open | not' "overview closed" 10 || xdotool key Escape
    fi
    tuna_gsettings_set org.tuna.shell.blur-my-shell.overview blur false
    cstate '.overview_blur == null' "Blur my Shell's overview switch off" ||
        fail G-BLUR-OVERVIEW "Blur my Shell's overview blur=false left the backdrop blurred"
    tuna_gsettings_reset org.tuna.shell.blur-my-shell.overview blur
    cstate '.overview_blur != null' "overview blur again" ||
        fail G-BLUR-OVERVIEW "resetting the switch did not blur the backdrop again"
    tuna_gsettings_set org.tuna.shell.blur overview false
    cstate '.overview_blur == null' "Tuna's overview key off" ||
        fail G-BLUR-OVERVIEW "org.tuna.shell.blur overview=false left the backdrop blurred"
    tuna_gsettings_reset org.tuna.shell.blur overview
    pass G-BLUR-OVERVIEW "the overview's backdrop is the wallpaper blurred with sigma 15 at brightness 0.6 (frame blur-apps-overview.png); Blur my Shell's overview switch and Tuna's overview key each turn it off live"

    # GTK's graphics offload (#2121): the translucent window makes way
    # for a transparent toplevel over a striped subsurface placed below.
    kill "$blur_apps_window" 2>/dev/null || true
    cstate "[$BLUR_APP] | length == 0" "translucent window gone" ||
        fail G-BLUR-APPS-OFFLOAD "the translucent window did not close"
    "$ROOT/scripts/tuna-blur-offload-client-build" "$ARTIFACTS/offload-client" >"$ARTIFACTS/blur-apps-offload-build.log" 2>&1 ||
        fail G-BLUR-APPS-OFFLOAD "the offload layout client does not build (see blur-apps-offload-build.log)"
    WAYLAND_DISPLAY="$SOCKET_NAME" "$ARTIFACTS/offload-client/tuna-blur-offload-client" org.tunaos.blueshell \
        >"$ARTIFACTS/blur-apps-offload.log" 2>&1 &
    blur_apps_window=$!
    cstate "[$BLUR_APP] | length == 1" "offload window" ||
        fail G-BLUR-APPS-OFFLOAD "the offload window never mapped"
    cstate "$BLUR_APP | .blur_behind" "offload window blurred behind" ||
        fail G-BLUR-APPS-OFFLOAD "the offload window is not blurred behind"
    blur_apps_expect G-BLUR-APPS-OFFLOAD offload sharp
    pass G-BLUR-APPS-OFFLOAD "a transparent toplevel over a striped subsurface placed below it is blurred behind, and its stripes stay sharp ($blur_apps_last): the blur sits beneath the lowest subsurface, not over the window's own content"

    gsettings reset-recursively org.tuna.shell.blur-my-shell
    tuna_gsettings_reset org.tuna.shell.blur enabled
    cstate '.overview_blur == null' "blur off" ||
        fail G-BLUR-OVERVIEW "turning the shell blur off left the overview blurred"
    kill "$blur_apps_window" "$blur_apps_stripes" 2>/dev/null || true
}
