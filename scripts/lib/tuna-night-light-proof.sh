# shellcheck shell=bash
# Sourced by tuna-gtk-shell-proof (via part 2): rendered-pixel gate for
# Night Light (P-DS-01, #1204). Checks actual framebuffer pixels of a window,
# a client cursor surface, and a named theme cursor against GNOME 51 / colord's
# 2700 K Planckian blackbody, verifies compositor screenshots stay untinted,
# and verifies exact neutral restoration at 6500 K.

nl_color_call() {
    gdbus call --session --dest org.gnome.SettingsDaemon.Color \
        --object-path /org/gnome/SettingsDaemon/Color "$@" 2>/dev/null
}

nl_color_prop() {
    nl_color_call --method org.freedesktop.DBus.Properties.Get org.gnome.SettingsDaemon.Color "$1"
}

nl_color_temp() {
    nl_color_prop Temperature | sed -n 's/^(<uint32 \([0-9]*\)>,)$/\1/p'
}

nl_wait_temp() {
    nl_want="$1"
    nl_active="$2"
    for _ in $(seq 1 250); do
        if [ "$(nl_color_temp)" = "$nl_want" ] && nl_color_prop NightLightActive | grep -q "$nl_active"; then
            return 0
        fi
        sleep 0.1
    done
    return 1
}

# Put back the cursor and Night Light settings the gate changed, so later
# gates (locate-pointer, ...) see 6500 K and their own cursor; runs on every
# exit path, failures included.
nl_restore() {
    gsettings set org.gnome.desktop.interface cursor-theme "$nl_theme_before" || true
    gsettings set org.gnome.desktop.interface cursor-size "$nl_size_before" || true
    gsettings set org.gnome.settings-daemon.plugins.color night-light-temperature "$nl_temp_before" || true
    gsettings set org.gnome.settings-daemon.plugins.color night-light-enabled "$nl_enabled_before" || true
}

nl_fail() {
    nl_restore
    fail G-NIGHT-LIGHT-PIXELS "$@"
}

night_light_pixels_gates() {
    nl_theme_before="$(gsettings get org.gnome.desktop.interface cursor-theme)"
    nl_size_before="$(gsettings get org.gnome.desktop.interface cursor-size)"
    nl_temp_before="$(gsettings get org.gnome.settings-daemon.plugins.color night-light-temperature)"
    nl_enabled_before="$(gsettings get org.gnome.settings-daemon.plugins.color night-light-enabled)"

    gsettings set org.gnome.settings-daemon.plugins.color night-light-enabled false
    nl_wait_temp 6500 false ||
        nl_fail "Temperature did not settle at 6500 K before pixel check"

    # 1. Client cursor surface (32x32 solid (224,27,36)) over solid (143,63,208) window.
    cursor_probe surface 32 G-NIGHT-LIGHT-PIXELS
    cstate '.cursor.kind == "surface" and .cursor.image == [32, 32]' "night light client cursor" ||
        nl_fail "client cursor surface did not map for pixel gate"
    read -r wx wy ww wh <<EOF_NL_SURF
$(jq -r '.windows[] | select(.app_id == "tuna-cursor-probe") | .rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE")
EOF_NL_SURF
    eval "$(xdotool getmouselocation --shell)"
    px="$X"
    py="$Y"
    [ "$ww" -ge 160 ] && [ "$wh" -ge 120 ] ||
        nl_fail "unexpected cursor probe window rect $wx,$wy ${ww}x$wh"
    cat >"$ARTIFACTS/nl-surface-regions.json" <<EOF_NL_REG
[
  {"name": "probe-window", "kind": "window", "rect": [$((wx + 24)), $((wy + 24)), 16, 16], "baseline": [143, 63, 208]},
  {"name": "client-cursor-surface", "kind": "cursor", "rect": [$((px + 4)), $((py + 4)), 16, 16], "baseline": [224, 27, 36]}
]
EOF_NL_REG
    sleep 0.3
    scrot -o "$ARTIFACTS/nl-neutral-surface.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-night-light-pixels.py" check \
        "$ARTIFACTS/nl-neutral-surface.png" "$ARTIFACTS/nl-neutral-surface.png" \
        --regions "$ARTIFACTS/nl-surface-regions.json" --kelvin 6500 \
        --receipt "$ARTIFACTS/nl-neutral-surface-receipt.json" >/dev/null ||
        nl_fail "neutral baseline pixels disagree with probe fixture"

    # Drive 2700 K via NightLightPreview (25 s), wait for the 5 s smooth ease to land.
    gsettings set org.gnome.settings-daemon.plugins.color night-light-temperature 2700
    nl_color_call --method org.gnome.SettingsDaemon.Color.NightLightPreview 25 >/dev/null ||
        nl_fail "NightLightPreview(25) failed"
    nl_wait_temp 2700 true ||
        nl_fail "Night Light did not reach 2700 K (got $(nl_color_temp))"
    sleep 0.4
    scrot -o "$ARTIFACTS/nl-warm-surface.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-night-light-pixels.py" check \
        "$ARTIFACTS/nl-neutral-surface.png" "$ARTIFACTS/nl-warm-surface.png" \
        --regions "$ARTIFACTS/nl-surface-regions.json" --kelvin 2700 \
        --receipt "$ARTIFACTS/nl-warm-surface-receipt.json" >/dev/null ||
        nl_fail "2700 K framebuffer/client-cursor pixels did not match colord blackbody"

    # Compositor screenshot during 2700 K Night Light must stay untinted (GNOME parity).
    nl_color_call --method org.gnome.SettingsDaemon.Color.NightLightPreview 20 >/dev/null ||
        nl_fail "NightLightPreview(20) refresh before screenshot failed"
    nl_shot_before="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null | wc -l)"
    snapshot_state "$CSTATE" "$ARTIFACTS/nl-capture.json"
    open_qs
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-nl-shot.json" 20 \
        --press "Take Screenshot" || nl_fail "could not press Take Screenshot"
    end=$(($(date +%s) + 15))
    until [ "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null | wc -l)" -gt "$nl_shot_before" ] ||
        [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
    nl_shot="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' -newer "$ARTIFACTS/nl-capture.json" 2>/dev/null | head -1)"
    [ -n "$nl_shot" ] || nl_fail "Take Screenshot saved no PNG"
    nl_color_prop NightLightActive | grep -q true ||
        nl_fail "Night Light expired before screenshot capture"
    "$PY" "$ROOT/scripts/lib/tuna-night-light-pixels.py" untinted \
        "$ARTIFACTS/nl-neutral-surface.png" "$nl_shot" \
        --rect "$((wx + 24)),$((wy + 24)),16,16" \
        --receipt "$ARTIFACTS/nl-screenshot-untinted.json" >/dev/null ||
        nl_fail "saved screenshot carried Night Light tint instead of staying untinted"
    xdotool key Escape
    sleep 0.4

    # 2. Named theme cursor (TunaProof 24px default: solid (181,29,91), hotspot (1,1)).
    gsettings set org.gnome.desktop.interface cursor-theme 'TunaProof'
    gsettings set org.gnome.desktop.interface cursor-size 24
    cursor_probe shape default G-NIGHT-LIGHT-PIXELS
    cstate '.cursor.theme == "TunaProof" and .cursor.kind == "named" and .cursor.name == "default" and .cursor.image == [24, 24]' \
        "night light named cursor" ||
        nl_fail "named theme cursor did not activate for pixel gate"
    nl_color_call --method org.gnome.SettingsDaemon.Color.NightLightPreview 15 >/dev/null ||
        nl_fail "NightLightPreview(15) for named cursor failed"
    nl_wait_temp 2700 true ||
        nl_fail "Night Light was not at 2700 K for named cursor check"
    read -r wx2 wy2 _ _ <<EOF_NL_NAMED
$(jq -r '.windows[] | select(.app_id == "tuna-cursor-probe") | .rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE")
EOF_NL_NAMED
    eval "$(xdotool getmouselocation --shell)"
    px2="$X"
    py2="$Y"
    cat >"$ARTIFACTS/nl-named-regions.json" <<EOF_NL_NAMED_REG
[
  {"name": "probe-window", "kind": "window", "rect": [$((wx2 + 24)), $((wy2 + 24)), 16, 16], "baseline": [143, 63, 208]},
  {"name": "named-theme-cursor", "kind": "cursor", "rect": [$((px2 - 1 + 4)), $((py2 - 1 + 4)), 16, 16], "baseline": [181, 29, 91]}
]
EOF_NL_NAMED_REG
    sleep 0.4
    scrot -o "$ARTIFACTS/nl-warm-named.png" >/dev/null

    # Let the 8 s preview expire back to 6500 K and verify neutral pixels restore.
    nl_wait_temp 6500 false ||
        nl_fail "NightLightPreview did not restore 6500 K (got $(nl_color_temp))"
    sleep 0.4
    scrot -o "$ARTIFACTS/nl-restored-named.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-night-light-pixels.py" check \
        "$ARTIFACTS/nl-restored-named.png" "$ARTIFACTS/nl-restored-named.png" \
        --regions "$ARTIFACTS/nl-named-regions.json" --kelvin 6500 \
        --receipt "$ARTIFACTS/nl-restored-named-receipt.json" >/dev/null ||
        nl_fail "restored 6500 K pixels did not match neutral baseline"
    "$PY" "$ROOT/scripts/lib/tuna-night-light-pixels.py" check \
        "$ARTIFACTS/nl-restored-named.png" "$ARTIFACTS/nl-warm-named.png" \
        --regions "$ARTIFACTS/nl-named-regions.json" --kelvin 2700 \
        --receipt "$ARTIFACTS/nl-warm-named-receipt.json" >/dev/null ||
        nl_fail "2700 K named theme cursor pixels did not match colord blackbody"

    kill "$CURSOR_PID" 2>/dev/null || true
    wait "$CURSOR_PID" 2>/dev/null || true
    CURSOR_PID=""
    # Inherited from the caller's cursor proof setup.
    # shellcheck disable=SC2154
    cstate ".windows | length == $cursor_windows" "night light probe closed" ||
        nl_fail "the night light cursor probe did not close"

    nl_restore
    pass G-NIGHT-LIGHT-PIXELS "2700 K Night Light tints window, client cursor surface and named theme cursor to colord blackbody within 2 levels, keeps saved screenshots untinted, and restores exact neutral pixels at 6500 K"
}
