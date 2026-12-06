# Sourced by tuna-gtk-shell-proof: the --dock-only slice, Tuna's built-in
# Dash to Dock (crates/shell-gtk/src/dock.rs, org.tuna.shell.dock at the
# extension's dconf path). Every step changes a key live, as a user would
# with dconf or a settings app, and saves a frame of it:
#   G-DOCK-OFF        GNOME 51's default: no dash surface outside the
#                     overview; disabled live, it goes again
#   G-DOCK-VISIBLE    enabled live, the dash stays outside the overview
#                     as a dock flush with the bottom edge, centred, with
#                     the running app and Show Apps
#   G-DOCK-INTELLIHIDE  the focused app's maximized window over it hides
#                     it; the pointer at the bottom edge reveals it after
#                     show-delay and leaving hides it; restoring the window
#                     shows it again
#   G-DOCK-STRUT      dock-fixed: the dock stays over the maximized window,
#                     whose frame now ends at the dock's top edge (the
#                     work area shrank as Mutter's struts do)
#   G-DOCK-POSITION   dock-position LEFT and RIGHT put a vertical dock on
#                     that edge below the top bar; extend-height (panel
#                     mode) spans the edge
#   G-DOCK-ICON-SIZE  dash-max-icon-size 32 and 64 change the dock's
#                     thickness by the 32 px between them

DOCK_LAYER='.layers[] | select(.namespace == "tuna-shell-dash")'
DOCK_EDGE='.layers[] | select(.namespace == "tuna-shell-dock-edge")'

# The shell logs each change of the dock's visibility ("tuna-shell-gtk:
# dock shown|hidden"): dock_mark, then dock_wait for a line after it.
dock_mark() { wc -c <"$LOG"; }
dock_wait() {
    dock_end=$(($(date +%s) + ${3:-10}))
    while [ "$(date +%s)" -le "$dock_end" ]; do
        tail -c +"$(($1 + 1))" "$LOG" | grep -q -- "$2" && return 0
        sleep 0.2
    done
    return 1
}
dock_has() { tail -c +"$(($1 + 1))" "$LOG" | grep -q -- "$2"; }

# Before the shell starts: Tuna's schema beside the proof's fixtures, as
# the package installs it.
dock_setup() {
    mkdir -p "$ARTIFACTS/schemas"
    cp "$ROOT/share/glib-2.0/schemas/org.tuna.shell.gschema.xml" "$ARTIFACTS/schemas/"
    glib-compile-schemas --strict "$ARTIFACTS/schemas" ||
        fail G-DOCK-OFF "org.tuna.shell.gschema.xml does not compile"
    GSETTINGS_SCHEMA_DIR="$ARTIFACTS/schemas${GSETTINGS_SCHEMA_DIR:+:$GSETTINGS_SCHEMA_DIR}"
    export GSETTINGS_SCHEMA_DIR
    gsettings reset-recursively org.tuna.shell.dock
    # Each change lands at once: the frames show the settled dock.
    gsettings set org.gnome.desktop.interface enable-animations false
}

# dock_rect: the dock surface's [x, y, width, height] now.
dock_rect() { jq -c "[$DOCK_LAYER | .rect] | first" "$CSTATE"; }

dock_frame() {
    sleep 1
    scrot -o "$ARTIFACTS/dock-$1.png" >/dev/null
    snapshot_state "$CSTATE" "$ARTIFACTS/dock-$1.json"
}

# dock_drawn STEP: the share of the dock surface's pixels in frame STEP
# drawn in the dash's #38383b background (a shown dock covers most of
# its surface, a hidden one none of it), as a percentage.
dock_drawn() {
    "$PY" - "$ARTIFACTS/dock-$1.png" "$(jq -c "$DOCK_LAYER | .rect" "$ARTIFACTS/dock-$1.json")" <<'PY'
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
x, y, w, h = json.loads(sys.argv[2])
pixels = [image.getpixel((px, py)) for px in range(x, x + w) for py in range(y, y + h)]
dash = sum(1 for (r, g, b) in pixels if abs(r - 0x38) <= 6 and abs(g - 0x38) <= 6 and abs(b - 0x3b) <= 6)
print(round(100 * dash / max(1, len(pixels))))
PY
}

dock_gates() {
    cstate "[$DOCK_LAYER] | length == 0" "no dash outside the overview" ||
        fail G-DOCK-OFF "GNOME 51's default showed the dash outside the overview"
    dock_frame off
    pass G-DOCK-OFF "with org.tuna.shell.dock unset no dash surface is mapped outside the overview"

    # One app window, floating clear of the bottom edge.
    dock_count="$(jq '.windows | length' "$CSTATE")"
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" Delta '#c061cb' \
        >"$ARTIFACTS/window-dock-delta.log" 2>&1 &
    dock_pid=$!
    cstate "(.windows | length) == $((dock_count + 1)) and any(.windows[]; .app_id == \"tuna-test-delta\")" "dock test window" ||
        fail G-DOCK-VISIBLE "the test window never mapped"
    dock_window='.windows[] | select(.app_id == "tuna-test-delta")'

    dock_mark="$(dock_mark)"
    gsettings set org.tuna.shell.dock enabled true
    cstate "[$DOCK_LAYER] | length == 1" "dock mapped" ||
        fail G-DOCK-VISIBLE "enabling the dock mapped no dash surface"
    cstate "($DOCK_LAYER | .rect[1] + .rect[3]) == $HEIGHT and ($DOCK_LAYER | (.rect[0] * 2 + .rect[2] - $WIDTH) | fabs <= 1)" "dock flush with the bottom, centred" ||
        fail G-DOCK-VISIBLE "the dock is not flush with the bottom edge and centred: $(dock_rect)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dock.json" 20 ||
        fail G-DOCK-VISIBLE "accessibility dump failed"
    for dock_name in tuna-test-delta "Show Apps"; do
        showing "$ARTIFACTS/a11y-dock.json" "$dock_name" ||
            fail G-DOCK-VISIBLE "the dock does not show $dock_name to screen readers"
    done
    jq -e '.overview_open | not' "$CSTATE" >/dev/null ||
        fail G-DOCK-VISIBLE "the overview opened"
    dock_frame bottom
    pass G-DOCK-VISIBLE "enabled live, the dash stays out of the overview as a dock at $(dock_rect), flush with the bottom edge and centred, naming the running app and Show Apps"

    # Intellihide (FOCUS_APPLICATION_WINDOWS): maximize the focused app.
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    dock_mark="$(dock_mark)"
    xdotool key --clearmodifiers super+Up
    cstate "($dock_window | .maximized) or (($dock_window | .rect[1] + .rect[3]) >= $HEIGHT - 1)" "window maximized" ||
        fail G-DOCK-INTELLIHIDE "Super+Up did not maximize the test window"
    dock_wait "$dock_mark" "tuna-shell-gtk: dock hidden" ||
        fail G-DOCK-INTELLIHIDE "the focused app's maximized window did not hide the dock"
    # Hidden: the dock is unmapped and a 1 px strip along the bottom edge,
    # as wide as the dock was, waits for the pointer.
    cstate "([$DOCK_LAYER] | length == 0) and ([$DOCK_EDGE] | length == 1) and ($DOCK_EDGE | .rect[1] == $HEIGHT - 1 and .rect[3] == 1)" "dock hidden behind its edge strip" ||
        fail G-DOCK-INTELLIHIDE "the hidden dock did not leave just its 1 px edge strip"
    dock_frame dodged
    dock_mark="$(dock_mark)"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT - 1))
    dock_wait "$dock_mark" "tuna-shell-gtk: dock shown" ||
        fail G-DOCK-INTELLIHIDE "the pointer at the bottom edge did not reveal the dock"
    dock_frame revealed
    dock_shown_share="$(dock_drawn revealed)"
    [ "$dock_shown_share" -ge 40 ] ||
        fail G-DOCK-INTELLIHIDE "the revealed dock is not drawn ($dock_shown_share% of its surface in the dash's colour)"
    dock_mark="$(dock_mark)"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    dock_wait "$dock_mark" "tuna-shell-gtk: dock hidden" ||
        fail G-DOCK-INTELLIHIDE "leaving the revealed dock did not hide it again"
    dock_mark="$(dock_mark)"
    xdotool key --clearmodifiers super+Down
    dock_wait "$dock_mark" "tuna-shell-gtk: dock shown" ||
        fail G-DOCK-INTELLIHIDE "restoring the window did not show the dock"
    dock_frame restored
    pass G-DOCK-INTELLIHIDE "the focused app's maximized window hides the dock behind a 1 px edge strip, the bottom edge reveals it ($dock_shown_share%) and leaving hides it, and restoring the window shows it"

    # dock-fixed: a strut the maximized window keeps clear of.
    dock_mark="$(dock_mark)"
    gsettings set org.tuna.shell.dock dock-fixed true
    xdotool key --clearmodifiers super+Up
    dock_top="$(jq "$DOCK_LAYER | .rect[1]" "$CSTATE")"
    cstate "($dock_window | .rect[1] + .rect[3]) == ($DOCK_LAYER | .rect[1]) and ($dock_window | .rect[1]) == 32" "maximized above the fixed dock" ||
        fail G-DOCK-STRUT "the maximized window does not end at the fixed dock's top: window $(jq -c "$dock_window | .rect" "$CSTATE"), dock $(dock_rect)"
    dock_has "$dock_mark" "tuna-shell-gtk: dock hidden" &&
        fail G-DOCK-STRUT "the fixed dock hid"
    dock_frame fixed
    xdotool key --clearmodifiers super+Down
    gsettings set org.tuna.shell.dock dock-fixed false
    pass G-DOCK-STRUT "with dock-fixed the dock stays shown and the maximized window spans y 32 to the dock's top at y $dock_top"

    # Positions and panel mode.
    gsettings set org.tuna.shell.dock dock-position LEFT
    cstate "($DOCK_LAYER | .rect[0]) == 0 and ($DOCK_LAYER | .rect[3] > .rect[2]) and ($DOCK_LAYER | .rect[1]) >= 32" "dock on the left" ||
        fail G-DOCK-POSITION "dock-position LEFT did not put a vertical dock on the left edge: $(dock_rect)"
    dock_frame left
    gsettings set org.tuna.shell.dock dock-position RIGHT
    cstate "($DOCK_LAYER | .rect[0] + .rect[2]) == $WIDTH and ($DOCK_LAYER | .rect[3] > .rect[2])" "dock on the right" ||
        fail G-DOCK-POSITION "dock-position RIGHT did not put a vertical dock on the right edge: $(dock_rect)"
    dock_frame right
    gsettings set org.tuna.shell.dock dock-position LEFT
    gsettings set org.tuna.shell.dock extend-height true
    cstate "($DOCK_LAYER | .rect[0]) == 0 and ($DOCK_LAYER | .rect[1]) == 32 and ($DOCK_LAYER | .rect[3]) == $HEIGHT - 32" "panel mode spans the edge" ||
        fail G-DOCK-POSITION "extend-height did not span the left edge below the bar: $(dock_rect)"
    dock_frame panel-mode
    gsettings set org.tuna.shell.dock extend-height false
    gsettings set org.tuna.shell.dock dock-position BOTTOM
    cstate "($DOCK_LAYER | .rect[1] + .rect[3]) == $HEIGHT" "back at the bottom" ||
        fail G-DOCK-POSITION "dock-position BOTTOM did not bring the dock back: $(dock_rect)"
    pass G-DOCK-POSITION "LEFT and RIGHT dock vertically on their edges below the bar, and extend-height spans the left edge from y 32 to the bottom"

    gsettings set org.tuna.shell.dock dash-max-icon-size 32
    cstate "($DOCK_LAYER | .rect[1] + .rect[3]) == $HEIGHT" "32 px dock placed" || fail G-DOCK-ICON-SIZE "the dock left the bottom edge"
    sleep 1
    dock_small="$(jq "$DOCK_LAYER | .rect[3]" "$CSTATE")"
    dock_frame icons-32
    gsettings set org.tuna.shell.dock dash-max-icon-size 64
    cstate "($DOCK_LAYER | .rect[3]) == $((dock_small + 32))" "64 px dock 32 px thicker" ||
        fail G-DOCK-ICON-SIZE "64 px icons did not make the dock 32 px thicker than 32 px ones ($dock_small): $(dock_rect)"
    dock_frame icons-64
    gsettings reset org.tuna.shell.dock dash-max-icon-size
    pass G-DOCK-ICON-SIZE "dash-max-icon-size 32 and 64 make the dock $dock_small and $((dock_small + 32)) px thick"

    gsettings set org.tuna.shell.dock enabled false
    cstate "([$DOCK_LAYER] | length == 0) and ([$DOCK_EDGE] | length == 0)" "dock gone" ||
        fail G-DOCK-OFF "disabling the dock left the dash outside the overview"
    kill "$dock_pid" 2>/dev/null || true
    pass G-DOCK-OFF "disabled live, the dash surface leaves the desktop again"
}
