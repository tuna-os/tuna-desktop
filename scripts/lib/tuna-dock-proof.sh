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
#   G-DOCK-CLICK      with two windows of the app, click-action
#                     cycle-windows moves the focus to the other window and
#                     back; minimize minimizes both, and a click then raises
#                     one
#   G-DOCK-PREVIEWS   click-action previews with two windows opens the
#                     window-preview menu above the dock: a live image in
#                     each frame, named items and close buttons; Escape, a
#                     click outside and a second click on the icon close it,
#                     a click on an item focuses its window, dock-position
#                     LEFT opens it to the right, and a close button closes
#                     its window and leaves the other listed
#   G-DOCK-SCROLL     scroll-action switch-workspace: scrolling over the
#                     dock moves one workspace down and back up
#   G-DOCK-INDICATOR  running-indicator-style DOTS draws one mark per window
#   G-DOCK-GROUP      two windows of an app whose desktop file only names
#                     them in StartupWMClass, in other letter case (Rio's
#                     Flatpak), share its icon, as do two windows with one
#                     app id that no desktop file claims
#   G-DOCK-BADGE      an app's Unity LauncherEntry Update badges its dock
#                     icon with its count and progress, named to screen
#                     readers; the app leaving the bus clears them
#   G-DOCK-ANIMATION  with animations on the dock fades out over
#                     animation-time (0.4 s) as a window dodges it and back
#                     in; with them off it hides at once
#   G-DOCK-PLACES     show-trash puts Trash on the dock, live; show-apps-at-top
#                     puts Show Apps before the apps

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
# the package installs it, and a desktop entry for the test app, so its
# windows group under one dock item.
dock_setup() {
    printf '[Desktop Entry]\nName=Tuna Dock Delta\nExec=%s %s/scripts/lib/tuna-test-window.py Delta\nType=Application\n' \
        "$PY" "$ROOT" >"$XDG_DATA_HOME/applications/tuna-test-delta.desktop"
    printf '[Desktop Entry]\nName=Tuna Dock Grouped\nExec=true\nType=Application\nStartupWMClass=Tuna-Test-Grouped\n' \
        >"$XDG_DATA_HOME/applications/org.tuna.test.Grouped.desktop"
    mkdir -p "$ARTIFACTS/schemas"
    cp "$ROOT/share/glib-2.0/schemas/org.tuna.shell.gschema.xml" "$ARTIFACTS/schemas/"
    glib-compile-schemas --strict "$ARTIFACTS/schemas" ||
        fail G-DOCK-OFF "org.tuna.shell.gschema.xml does not compile"
    GSETTINGS_SCHEMA_DIR="$ARTIFACTS/schemas${GSETTINGS_SCHEMA_DIR:+:$GSETTINGS_SCHEMA_DIR}"
    export GSETTINGS_SCHEMA_DIR
    gsettings reset-recursively org.tuna.shell.dock
    # Each change lands at once: the frames show the settled dock.
    tuna_gsettings_set org.gnome.desktop.interface enable-animations false
}

# dock_point NAME: the centre of the dock's button named NAME on screen,
# from a fresh accessibility dump.
dock_point() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dock-point.json" 20 >/dev/null 2>&1 ||
        return 1
    jq -er --arg name "$1" --argjson ox "$(jq "$DOCK_LAYER | .rect[0]" "$CSTATE")" \
        --argjson oy "$(jq "$DOCK_LAYER | .rect[1]" "$CSTATE")" '
        [.[] | select(.showing and (.role == "push button" or .role == "toggle button")
            and .name == $name and .bounds != null and .bounds[2] > 0)]
        | first | .bounds | "\((.[0] + $ox + .[2] / 2) | floor) \((.[1] + $oy + .[3] / 2) | floor)"' \
        "$ARTIFACTS/a11y-dock-point.json"
}

# dock_click NAME [BUTTON]: click the dock's button named NAME.
dock_click() {
    dock_at="$(dock_point "$1")" || return 1
    dock_x=${dock_at% *}
    dock_y=${dock_at#* }
    xdotool mousemove --window "$WID" "$dock_x" "$dock_y"
    sleep 0.3
    xdotool click "${2:-1}"
}

# dock_menu_frame N: the Nth window-preview frame's [x, y, w, h].
dock_menu_frame() { jq -c ".switcher_thumbnail_frames[$1]" "$CSTATE"; }

# dock_menu_click N PLACE: click the Nth preview's item (its image) or its
# close button: 24 px, beside the title under the frame, at the frame's end.
dock_menu_click() {
    dock_at="$(dock_menu_frame "$1" | jq -r --arg place "$2" '
        if $place == "close" then "\(.[0] + .[2] - 12) \(.[1] + .[3] + 18)"
        else "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)" end')"
    xdotool mousemove --window "$WID" "${dock_at% *}" "${dock_at#* }"
    sleep 0.3
    xdotool click 1
}

# dock_menu_wait N WHAT: until the compositor draws N window previews.
dock_menu_wait() {
    cstate ".switcher_thumbnails == $1" "$2"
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
    tuna_gsettings_set org.tuna.shell.dock enabled true
    cstate "[$DOCK_LAYER] | length == 1" "dock mapped" ||
        fail G-DOCK-VISIBLE "enabling the dock mapped no dash surface"
    cstate "($DOCK_LAYER | .rect[1] + .rect[3]) == $HEIGHT and ($DOCK_LAYER | (.rect[0] * 2 + .rect[2] - $WIDTH) | fabs <= 1)" "dock flush with the bottom, centred" ||
        fail G-DOCK-VISIBLE "the dock is not flush with the bottom edge and centred: $(dock_rect)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dock.json" 20 ||
        fail G-DOCK-VISIBLE "accessibility dump failed"
    for dock_name in "Tuna Dock Delta" "Show Apps"; do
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
    # require-pressure-to-show (on by default) runs through the
    # compositor's barrier; nested, reaching the strip is the push.
    dock_has "$dock_mark" "tuna-compositor: dock pressure on" ||
        fail G-DOCK-INTELLIHIDE "the reveal did not come from the compositor's pressure barrier"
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
    tuna_gsettings_set org.tuna.shell.dock dock-fixed true
    xdotool key --clearmodifiers super+Up
    dock_top="$(jq "$DOCK_LAYER | .rect[1]" "$CSTATE")"
    cstate "($dock_window | .rect[1] + .rect[3]) == ($DOCK_LAYER | .rect[1]) and ($dock_window | .rect[1]) == 32" "maximized above the fixed dock" ||
        fail G-DOCK-STRUT "the maximized window does not end at the fixed dock's top: window $(jq -c "$dock_window | .rect" "$CSTATE"), dock $(dock_rect)"
    dock_has "$dock_mark" "tuna-shell-gtk: dock hidden" &&
        fail G-DOCK-STRUT "the fixed dock hid"
    dock_frame fixed
    xdotool key --clearmodifiers super+Down
    tuna_gsettings_set org.tuna.shell.dock dock-fixed false
    pass G-DOCK-STRUT "with dock-fixed the dock stays shown and the maximized window spans y 32 to the dock's top at y $dock_top"

    # Positions and panel mode.
    tuna_gsettings_set org.tuna.shell.dock dock-position LEFT
    cstate "($DOCK_LAYER | .rect[0]) == 0 and ($DOCK_LAYER | .rect[3] > .rect[2]) and ($DOCK_LAYER | .rect[1]) >= 32" "dock on the left" ||
        fail G-DOCK-POSITION "dock-position LEFT did not put a vertical dock on the left edge: $(dock_rect)"
    dock_frame left
    tuna_gsettings_set org.tuna.shell.dock dock-position RIGHT
    cstate "($DOCK_LAYER | .rect[0] + .rect[2]) == $WIDTH and ($DOCK_LAYER | .rect[3] > .rect[2])" "dock on the right" ||
        fail G-DOCK-POSITION "dock-position RIGHT did not put a vertical dock on the right edge: $(dock_rect)"
    dock_frame right
    tuna_gsettings_set org.tuna.shell.dock dock-position LEFT
    tuna_gsettings_set org.tuna.shell.dock extend-height true
    cstate "($DOCK_LAYER | .rect[0]) == 0 and ($DOCK_LAYER | .rect[1]) == 32 and ($DOCK_LAYER | .rect[3]) == $HEIGHT - 32" "panel mode spans the edge" ||
        fail G-DOCK-POSITION "extend-height did not span the left edge below the bar: $(dock_rect)"
    dock_frame panel-mode
    tuna_gsettings_set org.tuna.shell.dock extend-height false
    tuna_gsettings_set org.tuna.shell.dock dock-position BOTTOM
    cstate "($DOCK_LAYER | .rect[1] + .rect[3]) == $HEIGHT" "back at the bottom" ||
        fail G-DOCK-POSITION "dock-position BOTTOM did not bring the dock back: $(dock_rect)"
    pass G-DOCK-POSITION "LEFT and RIGHT dock vertically on their edges below the bar, and extend-height spans the left edge from y 32 to the bottom"

    tuna_gsettings_set org.tuna.shell.dock dash-max-icon-size 32
    cstate "($DOCK_LAYER | .rect[1] + .rect[3]) == $HEIGHT" "32 px dock placed" || fail G-DOCK-ICON-SIZE "the dock left the bottom edge"
    sleep 1
    dock_small="$(jq "$DOCK_LAYER | .rect[3]" "$CSTATE")"
    dock_frame icons-32
    tuna_gsettings_set org.tuna.shell.dock dash-max-icon-size 64
    cstate "($DOCK_LAYER | .rect[3]) == $((dock_small + 32))" "64 px dock 32 px thicker" ||
        fail G-DOCK-ICON-SIZE "64 px icons did not make the dock 32 px thicker than 32 px ones ($dock_small): $(dock_rect)"
    dock_frame icons-64
    tuna_gsettings_reset org.tuna.shell.dock dash-max-icon-size
    pass G-DOCK-ICON-SIZE "dash-max-icon-size 32 and 64 make the dock $dock_small and $((dock_small + 32)) px thick"

    # A second window of the app.
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" Delta '#3584e4' \
        >"$ARTIFACTS/window-dock-delta-2.log" 2>&1 &
    dock_pid2=$!
    cstate '[.windows[] | select(.app_id == "tuna-test-delta")] | length == 2' "two windows of the app" ||
        fail G-DOCK-CLICK "the second window never mapped"
    cstate "[$DOCK_LAYER] | length == 1" "dock shown" || fail G-DOCK-CLICK "the dock is not shown"
    dock_ids="$(jq -c '[.windows[] | select(.app_id == "tuna-test-delta") | .id] | sort' "$CSTATE")"
    dock_first="$(jq '.focused' "$CSTATE")"
    dock_other="$(jq --argjson f "$dock_first" "$dock_ids | map(select(. != \$f)) | first" -n)"
    dock_click "Tuna Dock Delta" || fail G-DOCK-CLICK "the app's dock item has no bounds"
    cstate ".focused == $dock_other" "cycled to the other window" ||
        fail G-DOCK-CLICK "click-action cycle-windows did not focus the app's other window"
    dock_click "Tuna Dock Delta" || fail G-DOCK-CLICK "the app's dock item has no bounds"
    cstate ".focused == $dock_first" "cycled back" ||
        fail G-DOCK-CLICK "a second click did not cycle back to the first window"
    tuna_gsettings_set org.tuna.shell.dock click-action minimize
    dock_click "Tuna Dock Delta" || fail G-DOCK-CLICK "the app's dock item has no bounds"
    cstate "(.minimized | sort) == $dock_ids" "both windows minimized" ||
        fail G-DOCK-CLICK "click-action minimize did not minimize both windows: $(jq -c .minimized "$CSTATE")"
    dock_frame minimized
    dock_click "Tuna Dock Delta" || fail G-DOCK-CLICK "the app's dock item has no bounds"
    cstate "(.minimized | length) < 2 and (.focused as \$f | $dock_ids | index(\$f) != null)" "a window raised" ||
        fail G-DOCK-CLICK "a click on the minimized app did not raise a window"
    tuna_gsettings_reset org.tuna.shell.dock click-action
    pass G-DOCK-CLICK "cycle-windows moves the focus from window $dock_first to $dock_other and back; minimize minimizes both and the next click raises one"

    # previews: the menu of the app's two windows.
    tuna_gsettings_set org.tuna.shell.dock click-action previews
    dock_click "Tuna Dock Delta" || fail G-DOCK-PREVIEWS "the app's dock item has no bounds"
    dock_menu_wait 2 "two window previews" ||
        fail G-DOCK-PREVIEWS "click-action previews drew no two window images"
    cstate "($DOCK_LAYER | .rect[1]) as \$top | all(.switcher_thumbnail_frames[]; .[2] == 250 and .[3] == 150 and .[1] + .[3] < \$top) and all(.switcher_thumbnail_alphas[]; . == 1)" "previews above the dock" ||
        fail G-DOCK-PREVIEWS "the previews are not opaque 250x150 frames above the dock: $(jq -c .switcher_thumbnail_frames "$CSTATE")"
    dock_frame previews
    # The windows' own colours, drawn live in the frames.
    "$PY" - "$ARTIFACTS/dock-previews.png" "$ARTIFACTS/dock-previews.json" <<'PY' ||
import json, sys
from PIL import Image
image = Image.open(sys.argv[1]).convert("RGB")
frames = json.load(open(sys.argv[2]))["switcher_thumbnail_windows"]
wanted = [(0xC0, 0x61, 0xCB), (0x35, 0x84, 0xE4)]
def shows(frame, color):
    x, y, w, h = frame
    near = sum(all(abs(a - b) <= 24 for a, b in zip(image.getpixel((px, py)), color))
               for px in range(x, x + w, 2) for py in range(y, y + h, 2))
    return near >= 40
sys.exit(0 if all(shows(f, c) for f, c in zip(frames, wanted)) and len(frames) == 2 else 1)
PY
        fail G-DOCK-PREVIEWS "the frames do not show the two windows' colours"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dock-previews.json" 20 ||
        fail G-DOCK-PREVIEWS "accessibility dump failed"
    jq -e '([.[] | select(.showing and .role == "menu item" and .name == "Delta")] | length == 2)
        and ([.[] | select(.showing and .name == "Close Delta")] | length == 2)' "$ARTIFACTS/a11y-dock-previews.json" >/dev/null ||
        fail G-DOCK-PREVIEWS "the menu does not name two windows and their close buttons to screen readers"
    xdotool key Escape
    dock_menu_wait 0 "Escape closed the previews" || fail G-DOCK-PREVIEWS "Escape did not close the menu"
    { dock_click "Tuna Dock Delta" && dock_menu_wait 2 "previews again"; } ||
        fail G-DOCK-PREVIEWS "the menu did not open again after Escape"
    xdotool mousemove --window "$WID" 20 $((HEIGHT / 3))
    xdotool click 1
    dock_menu_wait 0 "a click outside closed the previews" ||
        fail G-DOCK-PREVIEWS "a click outside did not close the menu"
    { dock_click "Tuna Dock Delta" && dock_menu_wait 2 "previews to toggle"; } ||
        fail G-DOCK-PREVIEWS "the menu did not open to toggle"
    xdotool click 1
    dock_menu_wait 0 "a second click on the icon closed the previews" ||
        fail G-DOCK-PREVIEWS "a second click on the icon did not close the menu"
    sleep 1
    # Items run in creation order: pick the window without the focus.
    dock_first="$(jq '.focused' "$CSTATE")"
    dock_index="$(jq -n --argjson f "$dock_first" "$dock_ids | map(. != \$f) | index(true)")"
    dock_other="$(jq -n --argjson i "$dock_index" "${dock_ids}[\$i]")"
    { dock_click "Tuna Dock Delta" && dock_menu_wait 2 "previews to pick from"; } ||
        fail G-DOCK-PREVIEWS "the menu did not open to pick a window"
    dock_menu_click "$dock_index" item
    cstate ".focused == $dock_other and .switcher_thumbnails == 0" "picked the other window" ||
        fail G-DOCK-PREVIEWS "clicking window $dock_other's preview did not focus it and close the menu"
    # On the left the menu opens to the right, one item under the other.
    tuna_gsettings_set org.tuna.shell.dock dock-position LEFT
    cstate "($DOCK_LAYER | .rect[0]) == 0 and ($DOCK_LAYER | .rect[3] > .rect[2])" "dock on the left" ||
        fail G-DOCK-PREVIEWS "the dock did not move left"
    sleep 1
    { dock_click "Tuna Dock Delta" && dock_menu_wait 2 "previews beside a left dock"; } ||
        fail G-DOCK-PREVIEWS "the menu did not open on a left dock"
    cstate "($DOCK_LAYER | .rect[2]) as \$right | all(.switcher_thumbnail_frames[]; .[0] > \$right) and .switcher_thumbnail_frames[0][1] < .switcher_thumbnail_frames[1][1]" "previews right of the dock" ||
        fail G-DOCK-PREVIEWS "the previews are not in a column right of the left dock: $(jq -c .switcher_thumbnail_frames "$CSTATE")"
    dock_frame previews-left
    xdotool key Escape
    dock_menu_wait 0 "closed on the left" || fail G-DOCK-PREVIEWS "Escape did not close the left dock's menu"
    tuna_gsettings_reset org.tuna.shell.dock dock-position
    cstate "($DOCK_LAYER | .rect[1] + .rect[3]) == $HEIGHT" "back at the bottom" ||
        fail G-DOCK-PREVIEWS "the dock did not come back to the bottom"
    sleep 1
    # The close button closes its window; the menu keeps the other. A third
    # window, so the gates after this one still have two; dock-fixed, as it
    # may map over the dock.
    tuna_gsettings_set org.tuna.shell.dock dock-fixed true
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" Delta '#e5a50a' \
        >"$ARTIFACTS/window-dock-delta-3.log" 2>&1 &
    dock_pid3=$!
    cstate '[.windows[] | select(.app_id == "tuna-test-delta")] | length == 3' "three windows of the app" ||
        fail G-DOCK-PREVIEWS "the third window never mapped"
    { dock_click "Tuna Dock Delta" && dock_menu_wait 3 "three previews"; } ||
        fail G-DOCK-PREVIEWS "the menu did not list the third window"
    dock_menu_click 2 close
    cstate "([.windows[] | select(.app_id == \"tuna-test-delta\") | .id] | sort) == $dock_ids and .switcher_thumbnails == 2" "closed the third window" ||
        fail G-DOCK-PREVIEWS "the third preview's close button did not close its window and leave the other two listed"
    xdotool key Escape
    dock_menu_wait 0 "previews closed" || fail G-DOCK-PREVIEWS "Escape did not close the menu at last"
    kill "$dock_pid3" 2>/dev/null || true
    tuna_gsettings_reset org.tuna.shell.dock dock-fixed
    tuna_gsettings_reset org.tuna.shell.dock click-action
    pass G-DOCK-PREVIEWS "click-action previews opens a menu above the dock with a live image, title and close button for each window; Escape, a click outside and a second click close it, a click on a preview focuses window $dock_other, a left dock opens it to the right, and a close button closes its window"

    tuna_gsettings_set org.tuna.shell.dock scroll-action switch-workspace
    dock_workspace="$(jq .active_workspace "$CSTATE")"
    dock_at="$(dock_point "Show Apps")" || fail G-DOCK-SCROLL "Show Apps has no bounds"
    dock_x=${dock_at% *}
    dock_y=${dock_at#* }
    xdotool mousemove --window "$WID" "$dock_x" "$dock_y"
    sleep 0.3
    xdotool click 5
    cstate ".active_workspace == $((dock_workspace + 1))" "scrolled a workspace down" ||
        fail G-DOCK-SCROLL "scrolling down over the dock did not switch to the next workspace"
    dock_frame scrolled
    xdotool click 4
    cstate ".active_workspace == $dock_workspace" "scrolled back up" ||
        fail G-DOCK-SCROLL "scrolling up over the dock did not switch back"
    tuna_gsettings_reset org.tuna.shell.dock scroll-action
    pass G-DOCK-SCROLL "scroll-action switch-workspace: scrolling over the dock goes from workspace $dock_workspace to $((dock_workspace + 1)) and back"

    dock_mark="$(dock_mark)"
    tuna_gsettings_set org.tuna.shell.dock running-indicator-style DOTS
    dock_wait "$dock_mark" "dock indicator app:tuna-test-delta style=Dots marks=2" ||
        fail G-DOCK-INDICATOR "DOTS did not draw two marks for the app's two windows"
    dock_frame dots
    tuna_gsettings_reset org.tuna.shell.dock running-indicator-style
    pass G-DOCK-INDICATOR "running-indicator-style DOTS draws two marks under the app with two windows"

    # Windows the desktop file's name does not claim, two of each app.
    dock_mark="$(dock_mark)"
    tuna_gsettings_set org.tuna.shell.dock running-indicator-style DOTS
    dock_group_pids=""
    for dock_name in Grouped Grouped Orphan Orphan; do
        WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "$dock_name" '#26a269' \
            >>"$ARTIFACTS/window-dock-group.log" 2>&1 &
        dock_group_pids="$dock_group_pids $!"
    done
    dock_group_fail() {
        # shellcheck disable=SC2086
        kill $dock_group_pids 2>/dev/null || true
        fail G-DOCK-GROUP "$1"
    }
    cstate '[.windows[] | select(.app_id == "tuna-test-grouped" or .app_id == "tuna-test-orphan")] | length == 4' "two windows of each app" ||
        dock_group_fail "the four test windows never mapped"
    dock_wait "$dock_mark" "dock indicator app:org.tuna.test.Grouped style=Dots marks=2" ||
        dock_group_fail "two windows named by StartupWMClass did not share their app's icon"
    dock_wait "$dock_mark" "dock indicator windows:tuna-test-orphan style=Dots marks=2" ||
        dock_group_fail "two windows of an app without a desktop file did not share an icon"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dock-group.json" 20 ||
        dock_group_fail "accessibility dump failed"
    for dock_name in "Tuna Dock Grouped" tuna-test-orphan; do
        [ "$(jq --arg name "$dock_name" '[.[] | select(.showing and .role == "push button" and .name == $name)] | length' \
            "$ARTIFACTS/a11y-dock-group.json")" = 1 ] ||
            dock_group_fail "the dock does not have exactly one $dock_name item"
    done
    dock_frame group
    # shellcheck disable=SC2086
    kill $dock_group_pids 2>/dev/null || true
    cstate '[.windows[] | select(.app_id == "tuna-test-grouped" or .app_id == "tuna-test-orphan")] | length == 0' "group windows gone" ||
        fail G-DOCK-GROUP "the group test windows did not close"
    tuna_gsettings_reset org.tuna.shell.dock running-indicator-style
    pass G-DOCK-GROUP "two windows named only by StartupWMClass, in other letter case, share their app's icon with two marks, as do two windows of an app without a desktop file"

    # Unity LauncherEntry (launcher_entry.rs): an app on the bus sends a
    # count and a progress; the dock badges its icon and names the count
    # to screen readers; the app leaving the bus clears both.
    dock_mark="$(dock_mark)"
    "$PY" "$ROOT/scripts/lib/tuna-launcher-entry.py" application://tuna-test-delta.desktop 7 0.5 &
    dock_badge_pid=$!
    dock_badge_fail() {
        kill "$dock_badge_pid" 2>/dev/null || true
        fail G-DOCK-BADGE "$1"
    }
    dock_wait "$dock_mark" 'dock launcher-entry tuna-test-delta badge=Some("7") progress=Some(0.5)' ||
        dock_badge_fail "the app's Update put no count 7 and progress 0.5 on its dock icon"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dock-badge.json" 20 ||
        dock_badge_fail "accessibility dump failed"
    showing "$ARTIFACTS/a11y-dock-badge.json" "Tuna Dock Delta, 7 unread notifications" ||
        dock_badge_fail "the dock item does not name its 7 unread notifications to screen readers"
    dock_frame badge
    dock_mark="$(dock_mark)"
    kill "$dock_badge_pid" 2>/dev/null || true
    dock_wait "$dock_mark" 'dock launcher-entry tuna-test-delta badge=None progress=None' ||
        fail G-DOCK-BADGE "the app leaving the bus left its badge and progress on the dock"
    pass G-DOCK-BADGE "a Unity LauncherEntry Update badges the dock icon with 7 and a half-full progress bar, named to screen readers; leaving the bus clears both"

    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dock-places.json" 20 ||
        fail G-DOCK-PLACES "accessibility dump failed"
    showing "$ARTIFACTS/a11y-dock-places.json" Trash ||
        fail G-DOCK-PLACES "show-trash (on by default) put no Trash on the dock"
    tuna_gsettings_set org.tuna.shell.dock show-trash false
    sleep 1
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dock-no-trash.json" 20 ||
        fail G-DOCK-PLACES "accessibility dump failed"
    showing "$ARTIFACTS/a11y-dock-no-trash.json" Trash &&
        fail G-DOCK-PLACES "show-trash false left Trash on the dock"
    tuna_gsettings_set org.tuna.shell.dock show-apps-at-top true
    sleep 1
    dock_apps_x="$(dock_point "Show Apps" | cut -d' ' -f1)"
    dock_app_x="$(dock_point "Tuna Dock Delta" | cut -d' ' -f1)"
    [ -n "$dock_apps_x" ] && [ -n "$dock_app_x" ] && [ "$dock_apps_x" -lt "$dock_app_x" ] ||
        fail G-DOCK-PLACES "show-apps-at-top did not put Show Apps ($dock_apps_x) before the app ($dock_app_x)"
    dock_frame apps-at-top
    tuna_gsettings_reset org.tuna.shell.dock show-apps-at-top
    tuna_gsettings_reset org.tuna.shell.dock show-trash
    kill "$dock_pid2" 2>/dev/null || true
    pass G-DOCK-PLACES "Trash shows by default and leaves with show-trash false; show-apps-at-top puts Show Apps (x $dock_apps_x) before the app (x $dock_app_x)"

    # animation-time: the fade over 400 ms, then none with animations off.
    tuna_gsettings_set org.gnome.desktop.interface enable-animations true
    tuna_gsettings_set org.tuna.shell.dock animation-time 0.4
    sleep 1
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT / 2))
    dock_mark="$(dock_mark)"
    xdotool key --clearmodifiers super+Up
    dock_wait "$dock_mark" "dock fade hide start from=1.00 ms=400" ||
        fail G-DOCK-ANIMATION "a dodging window did not start a 400 ms fade out"
    dock_wait "$dock_mark" "dock fade hide frame opacity=0\.[1-8]" ||
        fail G-DOCK-ANIMATION "the fade out drew no frame between 10% and 90%"
    dock_wait "$dock_mark" "dock fade hide settle" ||
        fail G-DOCK-ANIMATION "the fade out never settled"
    cstate "[$DOCK_LAYER] | length == 0" "dock unmapped after the fade" ||
        fail G-DOCK-ANIMATION "the dock stayed mapped after fading out"
    dock_mark="$(dock_mark)"
    xdotool key --clearmodifiers super+Down
    dock_wait "$dock_mark" "dock fade show start from=0.02 ms=400" ||
        fail G-DOCK-ANIMATION "restoring the window did not fade the dock in over 400 ms"
    dock_wait "$dock_mark" "dock fade show settle" ||
        fail G-DOCK-ANIMATION "the fade in never settled"
    tuna_gsettings_set org.gnome.desktop.interface enable-animations false
    sleep 1
    dock_mark="$(dock_mark)"
    xdotool key --clearmodifiers super+Up
    dock_wait "$dock_mark" "dock fade hide start from=1.00 ms=0" ||
        fail G-DOCK-ANIMATION "with animations off the dock did not hide at once"
    xdotool key --clearmodifiers super+Down
    tuna_gsettings_reset org.tuna.shell.dock animation-time
    pass G-DOCK-ANIMATION "with animations on the dock fades out and in over animation-time's 400 ms, drawing intermediate frames; with them off it hides at once"

    tuna_gsettings_set org.tuna.shell.dock enabled false
    cstate "([$DOCK_LAYER] | length == 0) and ([$DOCK_EDGE] | length == 0)" "dock gone" ||
        fail G-DOCK-OFF "disabling the dock left the dash outside the overview"
    kill "$dock_pid" 2>/dev/null || true
    pass G-DOCK-OFF "disabled live, the dash surface leaves the desktop again"
}
