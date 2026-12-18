# Sourced by tuna-gtk-shell-proof: the --shake-only slice, Tuna's shake to
# find the pointer (#1647, org.tuna.shell.pointer shake-to-find,
# docs/shake-to-find.md), a Tuna extension beyond GNOME 51. The pointer
# shows the proof cursor theme's solid 24px image (48px image for larger
# rasters, scripts/lib/cursor-proof-theme.py), so the drawn size is read
# from actual pixels (scripts/lib/cursor-pixels.py). The animation clock
# is frozen and stepped, so sizes are sampled at exact moments.
#   G-SHAKE-OFF      GNOME 51's behaviour by default: a shake leaves the
#                    24px cursor alone
#   G-SHAKE-GROW     enabled live, a quick back-and-forth shake grows the
#                    cursor to 3x (72px of actual pixels) over KWin's
#                    200 ms in-out cubic, holds it 2 s, then shrinks it
#                    back to 24px
#   G-SHAKE-DRAG     shaking with a button held (a drag) does nothing
#   G-SHAKE-REDUCED  with animations off the cursor jumps to 3x without
#                    in-between sizes

shake_setup() {
    tuna_gsettings_reset org.tuna.shell.pointer shake-to-find
}

# shake_pointer: eight quick 300 px strokes over the bare desktop.
shake_pointer() {
    for stroke in 1 2 3 4 5 6 7 8; do
        if [ $((stroke % 2)) = 1 ]; then
            set -- 400 500 600 700
        else
            set -- 600 500 400 300
        fi
        for x in "$@"; do
            xdotool mousemove --window "$WID" "$x" 450
            sleep 0.01
        done
    done
}

shake_drawn() {
    cstate ".cursor.shake.magnification == $1 and .cursor.drawn == [$2, $2]" "$3"
}

shake_gates() {
    "$PY" "$ROOT/scripts/lib/cursor-proof-theme.py" "$XDG_DATA_HOME/icons"
    tuna_gsettings_set org.gnome.desktop.interface cursor-theme 'TunaProof'
    tuna_gsettings_set org.gnome.desktop.interface cursor-size 24
    xdotool mousemove --window "$WID" 300 450
    cstate '.cursor.theme == "TunaProof" and .cursor.image_theme == "TunaProofBase" and .cursor.drawn == [24, 24]' "24px proof cursor" ||
        fail G-SHAKE-OFF "the proof cursor theme did not draw its 24px image"
    anim_clock 0
    shake_pointer
    anim_clock 300
    sleep 0.5
    shake_drawn 1 24 "no shake by default" ||
        fail G-SHAKE-OFF "a shake changed the cursor with org.tuna.shell.pointer shake-to-find unset"
    jq -e '.cursor.shake.enabled == false and .cursor.shake.shakes == 0' "$CSTATE" >/dev/null ||
        fail G-SHAKE-OFF "the detector ran while off"
    "$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/shake-off.png" 24 1 1 181,29,91 ||
        fail G-SHAKE-OFF "the actual cursor is not the 24px image"
    pass G-SHAKE-OFF "off by default, as GNOME 51 has no shake to find: a shake leaves the 24px cursor"

    tuna_gsettings_set org.tuna.shell.pointer shake-to-find true
    cstate '.cursor.shake.enabled' "shake to find on" ||
        fail G-SHAKE-GROW "the compositor did not take shake-to-find"
    anim_clock 1000
    shake_pointer
    cstate '.cursor.shake.shakes == 1 and .cursor.shake.target == 3' "shake detected" ||
        fail G-SHAKE-GROW "a quick back-and-forth shake was not detected"
    # Halfway through KWin's 200 ms in-out cubic the cursor is 2x.
    anim_clock 1100
    shake_drawn 2 48 "halfway, 2x" ||
        fail G-SHAKE-GROW "100 ms in, the cursor is not 2x (48px)"
    anim_clock 1250
    shake_drawn 3 72 "grown, 3x" ||
        fail G-SHAKE-GROW "after 200 ms the cursor is not 3x (72px)"
    "$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/shake-grown.png" 72 3 3 25,173,125 --tolerance 2 ||
        fail G-SHAKE-GROW "the actual enlarged cursor is not a 72px square from the 48px image at the scaled hotspot"
    # Held for 2 s after the shake, then 200 ms back.
    anim_clock 2900
    shake_drawn 3 72 "still held" || fail G-SHAKE-GROW "the cursor shrank before its 2 s hold"
    anim_clock 3100
    sleep 0.3
    anim_clock 3400
    shake_drawn 1 24 "shrunk" || fail G-SHAKE-GROW "the cursor did not shrink back after the hold"
    "$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/shake-shrunk.png" 24 1 1 181,29,91 ||
        fail G-SHAKE-GROW "the actual cursor did not return to the 24px image"
    pass G-SHAKE-GROW "a quick shake grows the cursor to 3x (72px of actual pixels) over 200 ms, holds 2 s and shrinks back to 24px"

    xdotool mousedown 1
    shake_pointer
    xdotool mouseup 1
    anim_clock 3800
    shake_drawn 1 24 "no shake while dragging" ||
        fail G-SHAKE-DRAG "shaking with a button held enlarged the cursor"
    jq -e '.cursor.shake.shakes == 1' "$CSTATE" >/dev/null ||
        fail G-SHAKE-DRAG "a drag counted as a shake"
    pass G-SHAKE-DRAG "shaking with a button held does not enlarge the cursor"

    tuna_gsettings_set org.gnome.desktop.interface enable-animations false
    sleep 1
    anim_clock 5000
    shake_pointer
    cstate '.cursor.shake.shakes == 2' "reduced-motion shake" ||
        fail G-SHAKE-REDUCED "the shake was not detected with animations off"
    shake_drawn 3 72 "jumped to 3x" ||
        fail G-SHAKE-REDUCED "with animations off the cursor did not jump to 3x at once"
    tuna_gsettings_reset org.gnome.desktop.interface enable-animations
    pass G-SHAKE-REDUCED "with animations off the cursor jumps to 3x with no in-between size"

    real_clock
    tuna_gsettings_reset org.tuna.shell.pointer shake-to-find
    cstate '.cursor.shake.enabled == false and .cursor.shake.magnification == 1' "shake to find off" ||
        fail G-SHAKE-REDUCED "turning shake to find off left the cursor enlarged"
    tuna_gsettings_reset org.gnome.desktop.interface cursor-theme
    tuna_gsettings_reset org.gnome.desktop.interface cursor-size
}
