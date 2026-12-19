# Sourced by tuna-gtk-shell-proof: the --color-filter-only slice, Tuna's
# colour-vision filters (#1643, org.tuna.shell.color-filter,
# docs/color-filters.md), a Tuna extension beyond GNOME 51. A maximized
# window of three bands (red, green, blue) is read back from the nested
# framebuffer; scripts/lib/tuna-color-filter-check.py holds an independent
# reference of every filter's matrix and checks the compositor's published
# matrix and the band pixels. Frames are color-filter-<step>.png.
#   G-COLOR-FILTER-OFF     GNOME 51's picture by default: no filter, the
#                          bands draw their own colours
#   G-COLOR-FILTER-MENU    the Accessibility menu's "Color Filter" item
#                          turns the key on, and the screen is drawn
#                          through the default deuteranopia correction
#   G-COLOR-FILTER-PIXELS  each other filter (simulations, tritanopia
#                          correction, grayscale) draws its linear-light
#                          matrix live
#   G-COLOR-FILTER-CAPTURE a screenshot carries the filter, as GNOME's
#                          stage colour effects reach its screenshots
#   G-COLOR-FILTER-RESET   turned off, the bands are their own colours again

color_filter_setup() {
    gsettings reset-recursively org.tuna.shell.color-filter
}

# color_filter_expect GATE STEP NICK: the nested frame STEP shows NICK.
color_filter_expect() {
    sleep 1
    scrot -o "$ARTIFACTS/color-filter-$2.png" >/dev/null
    snapshot_state "$CSTATE" "$ARTIFACTS/color-filter-$2.json"
    color_filter_last="$("$PY" "$ROOT/scripts/lib/tuna-color-filter-check.py" \
        "$ARTIFACTS/color-filter-$2.png" "$ARTIFACTS/color-filter-$2.json" "$3" 2>&1)" ||
        fail "$1" "$2: $color_filter_last"
}

color_filter_gates() {
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-color-filter-window.py" \
        >"$ARTIFACTS/color-filter-window.log" 2>&1 &
    color_filter_window=$!
    cstate '.windows | any(.app_id == "org.tuna.ColorFilterProbe")' "probe window" ||
        fail G-COLOR-FILTER-OFF "the probe window never mapped"
    # Keep the pointer off the bands' centres.
    xdotool mousemove --window "$WID" $((WIDTH - 4)) $((HEIGHT - 4))
    cstate '.color_filter.filter == "none"' "no filter" ||
        fail G-COLOR-FILTER-OFF "the compositor draws a filter by default"
    color_filter_expect G-COLOR-FILTER-OFF off none
    pass G-COLOR-FILTER-OFF "off by default, as GNOME 51 has no colour filters: $color_filter_last"

    # The Accessibility menu: its button shows while
    # always-show-universal-access-status is on.
    tuna_gsettings_set org.gnome.desktop.a11y always-show-universal-access-status true
    sleep 1
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-color-filter-button.json" 20 ||
        fail G-COLOR-FILTER-MENU "a11y dump failed"
    color_filter_button="$(jq -er '[.[] | select(.showing and .name == "Accessibility" and ((.bounds[2] // 0) > 0) and ((.bounds[3] // 0) > 0))][0].bounds | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$ARTIFACTS/a11y-color-filter-button.json")" ||
        fail G-COLOR-FILTER-MENU "no Accessibility button in the top bar"
    color_filter_x="${color_filter_button% *}"
    color_filter_y="${color_filter_button#* }"
    xdotool mousemove --window "$WID" "$color_filter_x" "$color_filter_y" click 1
    cstate '.menu_close.retained == 1' "accessibility menu open" 5 ||
        fail G-COLOR-FILTER-MENU "the Accessibility menu did not open"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-color-filter-menu.json" 20 ||
        fail G-COLOR-FILTER-MENU "a11y dump failed"
    showing "$ARTIFACTS/a11y-color-filter-menu.json" "Color Filter" ||
        fail G-COLOR-FILTER-MENU "the Accessibility menu shows no Color Filter item"
    # GTK 4 check buttons expose no AT-SPI action, and a popover's AT-SPI
    # bounds are not screen positions: walk the menu's focus to the item
    # and toggle it with Space, as a keyboard user does.
    color_filter_focused=0
    for _ in $(seq 1 16); do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-color-filter-focus.json" 10 ||
            fail G-COLOR-FILTER-MENU "a11y dump failed"
        if focused "$ARTIFACTS/a11y-color-filter-focus.json" "Color Filter"; then
            color_filter_focused=1
            break
        fi
        xdotool key Tab
        sleep 0.2
    done
    [ "$color_filter_focused" = 1 ] || fail G-COLOR-FILTER-MENU "Tab never reached the Color Filter item"
    scrot -o "$ARTIFACTS/color-filter-menu.png" >/dev/null
    xdotool key space
    sleep 1
    [ "$(gsettings get org.tuna.shell.color-filter enabled)" = true ] ||
        fail G-COLOR-FILTER-MENU "Color Filter did not turn org.tuna.shell.color-filter enabled on"
    xdotool key Escape
    xdotool mousemove --window "$WID" $((WIDTH - 4)) $((HEIGHT - 4))
    cstate '.color_filter.filter == "deuteranopia-correction"' "deuteranopia correction" ||
        fail G-COLOR-FILTER-MENU "the compositor did not take the default filter"
    color_filter_expect G-COLOR-FILTER-MENU deuteranopia-correction deuteranopia-correction
    pass G-COLOR-FILTER-MENU "the Accessibility menu's Color Filter turns on the default deuteranopia correction: $color_filter_last"

    color_filter_seen=""
    for nick in protanopia-simulation deuteranopia-simulation tritanopia-simulation \
        protanopia-correction tritanopia-correction grayscale; do
        tuna_gsettings_set org.tuna.shell.color-filter filter "$nick"
        cstate ".color_filter.filter == \"$nick\"" "$nick" ||
            fail G-COLOR-FILTER-PIXELS "the compositor did not take $nick"
        color_filter_expect G-COLOR-FILTER-PIXELS "$nick" "$nick"
        color_filter_seen="$color_filter_seen $nick: $color_filter_last;"
    done
    pass G-COLOR-FILTER-PIXELS "every filter draws its linear-light matrix live:$color_filter_seen"

    # A screenshot (the quick-settings button, the compositor's capture
    # path) carries the filter, as GNOME's stage effects reach its
    # screenshots (shell-screenshot.c paints the stage).
    color_filter_before="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null | wc -l)"
    snapshot_state "$CSTATE" "$ARTIFACTS/color-filter-capture.json"
    # Quick settings (open_qs is defined after the slices return).
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
    sleep 2
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-color-filter-shot.json" 20 \
        --press "Take Screenshot" || fail G-COLOR-FILTER-CAPTURE "could not press Take Screenshot"
    end=$(($(date +%s) + 15))
    until [ "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null | wc -l)" -gt "$color_filter_before" ] ||
        [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
    color_filter_shot="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' -newer "$ARTIFACTS/color-filter-capture.json" 2>/dev/null | head -1)"
    [ -n "$color_filter_shot" ] || fail G-COLOR-FILTER-CAPTURE "the screenshot saved nothing"
    color_filter_last="$("$PY" "$ROOT/scripts/lib/tuna-color-filter-check.py" \
        "$color_filter_shot" "$ARTIFACTS/color-filter-capture.json" grayscale 2>&1)" ||
        fail G-COLOR-FILTER-CAPTURE "the screenshot does not carry the filter: $color_filter_last"
    xdotool key Escape
    pass G-COLOR-FILTER-CAPTURE "the screenshot carries the grayscale filter, as GNOME's stage colour effects reach its captures: $color_filter_last"

    tuna_gsettings_reset org.tuna.shell.color-filter enabled
    xdotool mousemove --window "$WID" $((WIDTH - 4)) $((HEIGHT - 4))
    cstate '.color_filter.filter == "none"' "filter off" ||
        fail G-COLOR-FILTER-RESET "turning the filter off left it on"
    color_filter_expect G-COLOR-FILTER-RESET reset none
    gsettings reset-recursively org.tuna.shell.color-filter
    tuna_gsettings_reset org.gnome.desktop.a11y always-show-universal-access-status
    pass G-COLOR-FILTER-RESET "off again, the bands are their own colours: $color_filter_last"
    kill "$color_filter_window" 2>/dev/null || true
}
