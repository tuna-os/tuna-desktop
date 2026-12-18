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
#   G-BLUR-APPS-OFFLOAD a window laid out as GTK offloads a maximized
#                     Ghostty (transparent toplevel, content in a
#                     subsurface placed below it) is blurred behind, and its
#                     content shows sharp: the blur goes beneath the whole
#                     surface tree, not over the window's own content
#   G-BLUR-STYLE      Blur my Shell's brightness 0.5 darkens the blurred
#                     backdrop behind the window, and sigma 30 blurs with
#                     radius 60, still smooth
#   G-BLUR-PIPELINE   Blur my Shell 2's pipelines (himachal's owner's)
#                     win over the root sigma: the top bar's dark
#                     pipeline, dual Kawase radius 30 at brightness 0.6,
#                     still smooth
#   G-BLUR-EFFECTS    the applications part's own pipeline with a red
#                     `color` effect (Normal, alpha 0.8) tints the
#                     blurred backdrop behind the window red, where the
#                     effectless pipeline left it grey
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
    blur_apps_offload_build "$ARTIFACTS/offload" ||
        fail G-BLUR-APPS-OFFLOAD "scripts/lib/tuna-offload-window.c does not build"
}

# blur_apps_offload_build DIR: the G-BLUR-APPS-OFFLOAD client, in DIR.
blur_apps_offload_build() {
    mkdir -p "$1"
    blur_apps_xml="${WAYLAND_PROTOCOLS_DIR:-$(pkg-config --variable=pkgdatadir wayland-protocols)}/stable/xdg-shell/xdg-shell.xml"
    wayland-scanner client-header "$blur_apps_xml" "$1/xdg-shell-client-protocol.h" || return 1
    wayland-scanner private-code "$blur_apps_xml" "$1/xdg-shell-protocol.c" || return 1
    # The proofs run under sh: xargs splits pkg-config's flags (no bash
    # arrays) and appends them after the sources, where -l must go.
    pkg-config --cflags --libs wayland-client >"$1/wayland-client.flags" || return 1
    xargs cc -std=c11 -O2 -Wall -Wextra -Werror -I "$1" -o "$1/tuna-offload-window" \
        "$ROOT/scripts/lib/tuna-offload-window.c" "$1/xdg-shell-protocol.c" \
        <"$1/wayland-client.flags"
}

# Blur my Shell 2's pipelines as himachal's owner's GNOME session holds
# them (the default dark one, a migrated radius 60 and a light one).
BLUR_PIPELINES="{'pipeline_default': {'name': <'Default'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_000000000000'>, 'params': <{'unscaled_radius': <30>, 'brightness': <0.6>}>}>]>}, 'pipeline_migrated_dynamic_blur': {'name': <'Migrated dynamic blur'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_migrated_dynamic_blur'>, 'params': <{'unscaled_radius': <60>, 'brightness': <0.6>}>}>]>}, 'pipeline_default_light': {'name': <'Default (Light mode)'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_default_light_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <1>}>}>, <{'type': <'color'>, 'id': <'effect_default_light_color'>, 'params': <{'color': <(1.0, 1.0, 1.0, 0.5)>, 'blend_mode': <3>}>}>]>}, 'pipeline_tuna_red': {'name': <'Red'>, 'effects': <[<{'type': <'dual_kawase_blur'>, 'id': <'effect_red_blur'>, 'params': <{'unscaled_radius': <30>, 'brightness': <1.0>}>}>, <{'type': <'color'>, 'id': <'effect_red_color'>, 'params': <{'color': <(1.0, 0.0, 0.0, 0.8)>, 'blend_mode': <0>}>}>]>}}"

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

BLUR_APP='.windows[] | select(.app_id == "org.tunaos.blueshell")'

# blur_apps_red STEP: the mean red minus the mean green inside the
# translucent window in the frame blur_apps_steps saved for STEP.
blur_apps_red() {
    "$PY" - "$ARTIFACTS/blur-apps-$1.png" "$(jq -c "[$BLUR_APP | .rect] | first" "$ARTIFACTS/blur-apps-$1.json")" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
x, y, w, h = json.loads(sys.argv[2])
inset = 40
pixels = [image.getpixel((px, py)) for py in range(y + inset, y + h - inset, 4)
          for px in range(x + inset, x + w - inset, 4)]
print(round(sum(p[0] - p[1] for p in pixels) / len(pixels), 1))
PY
}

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
    # Without auto mode the windows' own pipeline (Blur my Shell's
    # applications part): the migrated radius 60. The bar's pipeline no
    # longer reaches them.
    tuna_gsettings_set org.tuna.shell.blur-my-shell.panel pipeline-auto-mode false
    tuna_gsettings_set org.tuna.shell.blur-my-shell.panel pipeline pipeline_migrated_dynamic_blur
    sleep 1
    jq -e "$BLUR_APP | .blur_style.radius == 30" "$CSTATE" >/dev/null ||
        fail G-BLUR-PIPELINE "the bar's pipeline changed the windows' blur; they have their own part"
    gsettings reset-recursively org.tuna.shell.blur-my-shell.panel
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline-auto-mode false
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline pipeline_migrated_dynamic_blur
    cstate "$BLUR_APP | .blur_style.radius == 60" "the windows' own pipeline" ||
        fail G-BLUR-PIPELINE "the applications pipeline_migrated_dynamic_blur did not give radius 60"
    tuna_gsettings_reset org.tuna.shell.blur-my-shell.applications pipeline
    tuna_gsettings_reset org.tuna.shell.blur-my-shell.applications pipeline-auto-mode
    cstate "$BLUR_APP | .blur_style.radius == 30" "auto mode again" ||
        fail G-BLUR-PIPELINE "auto mode did not bring the dark pipeline back"
    pass G-BLUR-PIPELINE "Blur my Shell's pipelines win over the root sigma: the windows' dark pipeline (pipeline_default) blurs with radius 30 at brightness 0.6, the applications part's own pipeline without auto mode with radius 60, and the bar's pipeline leaves them alone ($blur_apps_last)"

    # A colour effect after the blur (#1945): red, Normal, alpha 0.8.
    blur_apps_expect G-BLUR-EFFECTS grey blurred
    blur_apps_grey="$(blur_apps_red grey)"
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline-auto-mode false
    tuna_gsettings_set org.tuna.shell.blur-my-shell.applications pipeline pipeline_tuna_red
    cstate "$BLUR_APP | .blur_style.effects[0].type == \"color\" and .blur_style.brightness == 1" "the red colour effect applied" ||
        fail G-BLUR-EFFECTS "the compositor did not take pipeline_tuna_red's colour effect for the windows"
    blur_apps_expect G-BLUR-EFFECTS red blurred
    blur_apps_tint="$(blur_apps_red red)"
    "$PY" -c 'import sys; g, r = map(float, sys.argv[1:]); sys.exit(0 if abs(g) < 20 and r > 100 else 1)' "$blur_apps_grey" "$blur_apps_tint" ||
        fail G-BLUR-EFFECTS "red minus green inside the window went from $blur_apps_grey to $blur_apps_tint (want under 20 without the effect, over 100 with it)"
    tuna_gsettings_reset org.tuna.shell.blur-my-shell.applications pipeline
    tuna_gsettings_reset org.tuna.shell.blur-my-shell.applications pipeline-auto-mode
    cstate "$BLUR_APP | .blur_style.effects == []" "no effect again" ||
        fail G-BLUR-EFFECTS "resetting the pipeline left the colour effect"
    pass G-BLUR-EFFECTS "a pipeline's colour effect is drawn after the blur: red minus green behind the Blueshell window goes from $blur_apps_grey to $blur_apps_tint, still blurred ($blur_apps_last)"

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

    gsettings reset-recursively org.tuna.shell.blur-my-shell
    tuna_gsettings_reset org.tuna.shell.blur enabled
    cstate '.overview_blur == null' "blur off" ||
        fail G-BLUR-OVERVIEW "turning the shell blur off left the overview blurred"
    kill "$blur_apps_window" 2>/dev/null || true
    tuna_gsettings_set org.tuna.shell.blur enabled true
    WAYLAND_DISPLAY="$SOCKET_NAME" "$ARTIFACTS/offload/tuna-offload-window" com.mitchellh.ghostty \
        >"$ARTIFACTS/blur-apps-offload.log" 2>&1 &
    blur_apps_offload=$!
    BLUR_APP='.windows[] | select(.app_id == "com.mitchellh.ghostty")'
    cstate "$BLUR_APP | .blur_behind" "the offloaded Ghostty-like window blurred behind" ||
        fail G-BLUR-APPS-OFFLOAD "the window with its content below the toplevel never mapped blurred behind"
    cstate ".windows | all(.app_id != \"org.tunaos.blueshell\")" "the translucent window gone" ||
        fail G-BLUR-APPS-OFFLOAD "the translucent window did not close"
    blur_apps_expect G-BLUR-APPS-OFFLOAD offload sharp
    pass G-BLUR-APPS-OFFLOAD "blurred behind as a whole, a window whose content is in a subsurface below its transparent toplevel (GTK's offload of a maximized Ghostty) shows that content sharp ($blur_apps_last)"
    tuna_gsettings_reset org.tuna.shell.blur enabled
    BLUR_APP='.windows[] | select(.app_id == "org.tunaos.blueshell")'
    kill "$blur_apps_offload" "$blur_apps_stripes" 2>/dev/null || true
}
