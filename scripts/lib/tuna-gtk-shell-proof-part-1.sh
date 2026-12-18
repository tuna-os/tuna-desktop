# Sourced by tuna-gtk-shell-proof, in place, as its first part:
# the sections that follow the switcher/fade gates (grid-cancel,
# folder drag-and-drop, the dash and the wallpaper gates). Not a
# standalone script: it runs in the parent script's shell, with
# its variables, functions and traps.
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

# The app grid's animations trace their start and settle
# (TUNA_GRID_TRACE): log_mark, then log_wait for a line after it.
log_mark() { wc -c <"$LOG"; }
log_wait() {
    anim_end=$(($(date +%s) + ${3:-6}))
    while :; do
        tail -c +"$(($1 + 1))" "$LOG" | grep -q -- "$2" && return 0
        [ "$(date +%s)" -gt "$anim_end" ] && return 1
        sleep 0.2
    done
}
log_has() { tail -c +"$(($1 + 1))" "$LOG" | grep -q -- "$2"; }
settle_ms() {
    tail -c +"$(($1 + 1))" "$LOG" | grep -o "grid-anim $2 settle ms=[0-9]*" | tail -1 | sed 's/.*ms=//'
}
# Set the motion policy and wait for the shell to apply it (it tells
# the compositor after its own animations switch).
motion_policy() {
    case "$1" in
    Full)
        tuna_gsettings_set org.gnome.desktop.interface enable-animations true
        tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'no-preference'
        ;;
    Off)
        tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'no-preference'
        tuna_gsettings_set org.gnome.desktop.interface enable-animations false
        ;;
    FadesOnly)
        tuna_gsettings_set org.gnome.desktop.interface enable-animations true
        tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
        ;;
    esac
    case "$1" in
    Full) want=full ;;
    Off) want=off ;;
    FadesOnly) want='fade-only' ;;
    esac
    cstate ".motion_policy == \"$want\"" "motion policy $want" || fail G-FOLDER-ZOOM "motion policy $want never arrived"
}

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
    motion_policy Off
    page_mark="$(log_mark)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-prev-off.json" 20 \
        --press "Previous Page" || fail G-GRID-PAGE-ANIM "could not press Previous Page"
    log_wait "$page_mark" "grid-anim page-switch instant motion=off" ||
        fail G-GRID-PAGE-ANIM "with animations off the page switch still animated"
    log_has "$page_mark" "grid-anim page-switch start" &&
        fail G-GRID-PAGE-ANIM "with animations off a page slide started"
    grid_samples "$page_mark" off --instant --to 0 ||
        fail G-GRID-PAGE-ANIM "with animations off the pages or dots passed through between pages ($ARTIFACTS/grid-anim-samples-off.txt)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-grid-page1-off.json" 20 ||
        fail G-GRID-PAGE-ANIM "accessibility dump failed"
    showing "$ARTIFACTS/a11y-grid-page1-off.json" "Previous Page" &&
        fail G-GRID-PAGE-ANIM "with animations off the Previous Page arrow lingered"
    motion_policy Full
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
# the state instead of sleeping. a11y_until dumps into $1 until the jq
# filter $2 holds; a11y_settled until the jq expression $2 is non-empty
# and unchanged across two dumps in a row. Both give up after ${3:-10} s.
a11y_until() {
    a11y_end=$(($(date +%s) + ${3:-10}))
    until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$1" 20 >/dev/null &&
        jq -e "$2" "$1" >/dev/null 2>&1; do
        [ "$(date +%s)" -lt "$a11y_end" ] || return 1
        sleep 0.1
    done
}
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
provider_reload_search() {
    xdotool key Super_L
    cstate '.overview_open' "overview" || fail G-SEARCH-PROVIDER-RELOAD "overview did not reopen"
    sleep 1
    xdotool type --delay 40 "report"
    sleep 1.5
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/$1.json" 20 ||
        fail G-SEARCH-PROVIDER-RELOAD "accessibility dump failed"
    xdotool key Escape
    if ! cstate '.overview_open | not' "closed" 3; then
        xdotool key Escape
        cstate '.overview_open | not' "closed" || fail G-SEARCH-PROVIDER-RELOAD "overview would not close"
    fi
}
tuna_gsettings_set org.gnome.desktop.search-providers disabled "['tuna-probe.desktop']"
sleep 1
provider_reload_search a11y-provider-off
hidden "$ARTIFACTS/a11y-provider-off.json" "Quarterly Report.odt" ||
    fail G-SEARCH-PROVIDER-RELOAD "the provider still answered after it was switched off"
tuna_gsettings_reset org.gnome.desktop.search-providers disabled
sleep 1
provider_reload_search a11y-provider-on
showing "$ARTIFACTS/a11y-provider-on.json" "Quarterly Report.odt" ||
    fail G-SEARCH-PROVIDER-RELOAD "the provider did not come back when switched on"
pass G-SEARCH-PROVIDER-RELOAD "search providers follow org.gnome.desktop.search-providers without a restart"

xdotool key Super_L
cstate '.overview_open' "overview" || fail G-OV-APPGRID "overview did not reopen"
sleep 1
grid_fade_mark="$(log_mark)"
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
pass G-OV-APPGRID "Show Apps eases the window picker into the app grid, the workspace strip above it"
# GNOME's animateSwitch: the grid fades in over 400 ms after 100 ms.
log_wait "$grid_fade_mark" "grid-anim grid-fade-in settle" || fail G-GRID-FADE "the grid's fade-in never settled"
log_has "$grid_fade_mark" "grid-anim grid-fade-in start ms=500 motion=full" ||
    fail G-GRID-FADE "the grid did not fade in over 400 ms after 100 ms"
grid_fade_ms="$(settle_ms "$grid_fade_mark" grid-fade-in)"
[ "${grid_fade_ms:-0}" -ge 490 ] || fail G-GRID-FADE "the grid fade settled after ${grid_fade_ms:-?} ms, not 500"
pass G-GRID-FADE "Show Apps fades the grid in over GNOME's 400 ms after a 100 ms delay"
scrot "$ARTIFACTS/11-app-grid.png" >/dev/null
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

# A click on the shade beside the dialog closes it (Escape may reach
# the overview first when the dialog has not taken keyboard focus yet).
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
folder_shade_click
log_wait "$folder_mark" "grid-anim folder-zoom-out settle" ||
    fail G-FOLDER-ZOOM "closing did not zoom back into the folder icon"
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
pass G-FOLDER-ZOOM "the folder dialog zooms from and back to its icon over 200 ms; off it jumps, Reduced Motion only fades"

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
# delays. Test windows are window-backed dash items.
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
    dash_key="window:$(jq -r --arg a "$dash_app" '[.windows[] | select(.app_id == $a) | .id] | max' "$CSTATE")"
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
log_wait "$dash_mark" "dash item $delta_key show start from=0.0000,0.0000 ms=200 motion=full clock=manual" ||
    fail G-DASH-MOTION "a new running app did not start GNOME's 200 ms zoom in on the frozen clock"
dash_after 100
log_wait "$dash_mark" "dash item $delta_key frame scale=0.7500 opacity=0.7500" ||
    fail G-DASH-MOTION "100 ms in, the new item was not at ease-out-quad 75% size and opacity"
scrot "$ARTIFACTS/dash-add-100ms.png" >/dev/null
dash_after 100
log_wait "$dash_mark" "dash item $delta_key settle scale=1.0000 opacity=1.0000" ||
    fail G-DASH-MOTION "the new item did not settle 200 ms in"
# Its hover label, above it.
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dash-motion.json" 20 ||
    fail G-DASH-MOTION "accessibility dump failed"
cstate '.layers | any(.namespace == "tuna-shell-dash")' "dash layer" || fail G-DASH-MOTION "dash layer missing"
dash_ox="$(jq '.layers[] | select(.namespace == "tuna-shell-dash") | .rect[0]' "$CSTATE")"
dash_oy="$(jq '.layers[] | select(.namespace == "tuna-shell-dash") | .rect[1]' "$CSTATE")"
dash_point="$(frame_point "$ARTIFACTS/a11y-dash-motion.json" Dash tuna-test-delta "$dash_ox" "$dash_oy")" ||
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
jq -e 'any(.[]; .showing and .role == "label" and .name == "tuna-test-delta")' \
    "$ARTIFACTS/a11y-dash-label.json" >/dev/null ||
    fail G-DASH-MOTION "the hovered item's label did not show"
[ "$(jq '[.[] | select(.showing and .role != "label" and .name == "tuna-test-delta")] | length' "$ARTIFACTS/a11y-dash-label.json")" = 1 ] ||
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
dash_after 100
log_wait "$dash_mark" "dash item $delta_key settle scale=0.0000 opacity=0.0000" ||
    fail G-DASH-MOTION "the closed app's item did not leave in 200 ms"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dash-removed.json" 20 ||
    fail G-DASH-MOTION "accessibility dump failed"
showing "$ARTIFACTS/a11y-dash-removed.json" tuna-test-delta &&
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
pass G-DASH-MOTION "dash items zoom and fade in and out over 200 ms ease-out-quad, a leaving item reverses from where it stands, hover labels fade 150/100 ms after 300 ms; Reduced Motion only fades, off is instant"

# GNOME 51's dash dims to opacity 128/255 and back over 125 ms
# ease-out-quad while a window preview is dragged (`_onWindowDragBegin`/
# `_onWindowDragEnd`, dash.js; wire 0.67 `OverviewWindowDrag`, #499).
motion_policy Full
xdotool key Super_L
cstate '.overview_open and .overview_progress == 1' "overview for drag fade" ||
    fail G-DASH-DRAG-FADE "the overview did not open"
sleep 0.5
dash_window Zeta '#3584e4'
zeta_pid=$dash_pid
cstate '.previews | any(.app_id == "tuna-test-zeta")' "Zeta preview" ||
    fail G-DASH-DRAG-FADE "no preview for Zeta"
drag_px="$(jq -r '[.previews[] | select(.app_id == "tuna-test-zeta")][0].rect | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
drag_x="${drag_px% *}"
drag_y="${drag_px#* }"
cstate '.layers | any(.namespace == "tuna-shell-dash")' "dash layer for drag" ||
    fail G-DASH-DRAG-FADE "dash layer missing"
dash_rect="$(jq -r '[.layers[] | select(.namespace == "tuna-shell-dash")][0].rect | "\(.[0] + 6) \(.[1] + .[3] / 2 | floor)"' "$CSTATE")"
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
sleep 0.3
scrot "$ARTIFACTS/dash-drag-dimmed.png" >/dev/null
dash_dim_px="$(px "$ARTIFACTS/dash-drag-dimmed.png" "$dash_rect_x" "$dash_rect_y")"
[ "$dash_dim_px" != "$dash_before_px" ] ||
    { xdotool mouseup 1 || true; real_clock; fail G-DASH-DRAG-FADE "the dash pixels did not dim on screen ($dash_before_px -> $dash_dim_px)"; }
drag_mark="$(log_mark)"
xdotool mouseup 1
log_wait "$drag_mark" "dash drag-fade restore start from=0.5020 ms=125 motion=full clock=manual" ||
    { real_clock; fail G-DASH-DRAG-FADE "releasing the drag did not start the 125 ms restore"; }
dash_after 62
log_wait "$drag_mark" "dash drag-fade frame opacity=0.8735" ||
    { real_clock; fail G-DASH-DRAG-FADE "62 ms into restore, the dash was not on its ease-out-quad curve"; }
dash_after 63
log_wait "$drag_mark" "dash drag-fade settle opacity=1.0000" ||
    { real_clock; fail G-DASH-DRAG-FADE "125 ms into restore, the dash did not return to full opacity"; }
# Wait out the compositor's 250 ms snap-back on the frozen clock so the
# preview sits back in its resting rect for the policy checks.
dash_after 250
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
dash_windows=$(($(jq '.windows | length' "$CSTATE") - 1))
dash_close "$zeta_pid"
xdotool key Escape
cstate '.overview_open | not' "drag-fade overview closed" ||
    fail G-DASH-DRAG-FADE "the overview would not close"
pass G-DASH-DRAG-FADE "a window preview drag dims the dash to 128/255 and restores it over 125 ms ease-out-quad on the proof clock ($dash_before_px -> $dash_dim_px); Reduced Motion keeps the fade, animations off is instant"

# Notifications (#56). Close whatever the grid left open first (#97).
xdotool key Escape
if ! cstate '.overview_open | not' "closed" 3; then
    xdotool key Super_L
    cstate '.overview_open | not' "closed" || fail G-NOTIFY-BANNER "overview would not close"
fi
sleep 1
notify() {
    gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify \
        -- "Tuna Desktop Proof" 0 "" "$1" "$2" "[]" "{}" -1 >>"$ARTIFACTS/notify.log" 2>&1
}
notify_hinted() {
    gdbus call --session --dest org.freedesktop.Notifications \
        --object-path /org/freedesktop/Notifications \
        --method org.freedesktop.Notifications.Notify \
        -- "Tuna Desktop Proof" 0 "" "$1" "$2" "[]" "{'desktop-entry': <'$POLICY_APP'>}" -1 >>"$ARTIFACTS/notify.log" 2>&1
}
open_calendar() {
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
    sleep 2
}
# Two quiet seconds first: the banner arrives while the user is away.
sleep 2
notify "Proof Banner" "Sent over D-Bus" || fail G-NOTIFY-BANNER "Notify call failed"
sleep 1
scrot "$ARTIFACTS/12-banner.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-banner.json" 20 ||
    fail G-NOTIFY-BANNER "accessibility dump failed"
showing "$ARTIFACTS/a11y-banner.json" "Proof Banner" ||
    fail G-NOTIFY-BANNER "no banner showing for the notification"
pass G-NOTIFY-BANNER "a D-Bus notification shows a banner"

# GNOME's message tray: a banner that arrives while the user is away
# waits for them (org.gnome.Mutter.IdleMonitor), then goes 2 s after
# their next input.
sleep 6
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-away.json" 20 ||
    fail G-NOTIFY-EXPIRE "accessibility dump failed"
showing "$ARTIFACTS/a11y-away.json" "Proof Banner" ||
    fail G-NOTIFY-EXPIRE "the banner left while the user was away"
xdotool mousemove --window "$WID" $((WIDTH / 3)) $((HEIGHT / 2))
sleep 3.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-expired.json" 20 ||
    fail G-NOTIFY-EXPIRE "accessibility dump failed"
if showing "$ARTIFACTS/a11y-expired.json" "Proof Banner"; then
    fail G-NOTIFY-EXPIRE "banner still showing 2 s after the user came back"
fi
pass G-NOTIFY-EXPIRE "the banner waits for an away user and goes 2 s after their input"

open_calendar
scrot "$ARTIFACTS/13-notification-list.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-list.json" 20 ||
    fail G-NOTIFY-LIST "accessibility dump failed"
showing "$ARTIFACTS/a11y-list.json" "Proof Banner" ||
    fail G-NOTIFY-LIST "the calendar does not list the notification"
if showing "$ARTIFACTS/a11y-list.json" "No Notifications"; then
    fail G-NOTIFY-LIST "the empty state shows next to a notification"
fi
pass G-NOTIFY-LIST "the calendar lists the notification"

"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cleared.json" 20 --press "Clear" ||
    fail G-NOTIFY-CLEAR "could not press Clear"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cleared.json" 20 ||
    fail G-NOTIFY-CLEAR "accessibility dump failed"
showing "$ARTIFACTS/a11y-cleared.json" "No Notifications" ||
    fail G-NOTIFY-CLEAR "Clear did not empty the list"
pass G-NOTIFY-CLEAR "Clear empties the list"

xdotool key Escape
sleep 1
# libnotify asks GetServerInformation before every Notify; the spec
# makes it mandatory and gnome-shell answers spec 1.2 (#843).
server_info="$(gdbus call --session --dest org.freedesktop.Notifications \
    --object-path /org/freedesktop/Notifications \
    --method org.freedesktop.Notifications.GetServerInformation 2>&1)" ||
    fail G-NOTIFY-SEND "GetServerInformation failed: $server_info"
echo "GetServerInformation: $server_info" >>"$ARTIFACTS/notify.log"
case "$server_info" in
    *"'1.2')") ;;
    *) fail G-NOTIFY-SEND "GetServerInformation answered $server_info, not spec 1.2" ;;
esac
notify-send -a "Tuna Desktop Proof" "Proof notify-send" "Sent with libnotify" >>"$ARTIFACTS/notify.log" 2>&1 ||
    fail G-NOTIFY-SEND "notify-send failed: $(tail -1 "$ARTIFACTS/notify.log")"
sleep 1
scrot "$ARTIFACTS/13b-notify-send.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notify-send.json" 20 ||
    fail G-NOTIFY-SEND "accessibility dump failed"
showing "$ARTIFACTS/a11y-notify-send.json" "Proof notify-send" ||
    fail G-NOTIFY-SEND "no banner for the notify-send notification"
pass G-NOTIFY-SEND "notify-send (libnotify) gets server information and shows its banner"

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
    fail G-NOTIFY-BLOCKED "accessibility dump failed"
with_menu="$(title_count "$ARTIFACTS/a11y-banner-blocked.json")"
[ "$with_menu" -ge 1 ] || fail G-NOTIFY-BLOCKED "the date menu does not list the notification"
[ "$with_menu" = "$banner_alone" ] ||
    fail G-NOTIFY-BLOCKED "the banner stays drawn over the open date menu ($with_menu showing, $banner_alone from the banner alone)"
pass G-NOTIFY-BLOCKED "the banner hides while the date menu is open; the notification shows only in its list"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-blocked-cleared.json" 20 --press "Clear" ||
    fail G-NOTIFY-BLOCKED "could not press Clear"
sleep 1

xdotool key Escape
sleep 1
# Do Not Disturb from the quick-settings tile (the calendar's switch
# shares the same store).
xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd.json" 20 --press "Do Not Disturb" ||
    fail G-NOTIFY-DND "could not press Do Not Disturb"
xdotool key Escape
sleep 1
notify "Quiet Note" "Held back by Do Not Disturb" || fail G-NOTIFY-DND "Notify call failed"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-banner.json" 20 ||
    fail G-NOTIFY-DND "accessibility dump failed"
if showing "$ARTIFACTS/a11y-dnd-banner.json" "Quiet Note"; then
    fail G-NOTIFY-DND "a banner showed with Do Not Disturb on"
fi
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-list.json" 20 ||
    fail G-NOTIFY-DND "accessibility dump failed"
showing "$ARTIFACTS/a11y-dnd-list.json" "Quiet Note" ||
    fail G-NOTIFY-DND "the held-back notification is missing from the list"
pass G-NOTIFY-DND "Do Not Disturb holds banners back but keeps the list"
scrot "$ARTIFACTS/14-dnd-list.png" >/dev/null

# GNOME 51 groups an app's notifications: collapsed, the newest card
# shows in full with the older ones peeking out under it; pressing the
# group expands it under a header with a Collapse button.
notify "Quiet Two" "A second note from the same app" || fail G-NOTIFY-GROUP "Notify call failed"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-group.json" 20 ||
    fail G-NOTIFY-GROUP "accessibility dump failed"
scrot "$ARTIFACTS/14b-notification-group.png" >/dev/null
jq -e 'any(.[]; .name == "Tuna Desktop Proof" and (.role == "push button" or .role == "button") and .showing)' \
    "$ARTIFACTS/a11y-group.json" >/dev/null ||
    fail G-NOTIFY-GROUP "no collapsed group named for the app"
showing "$ARTIFACTS/a11y-group.json" "Quiet Two" ||
    fail G-NOTIFY-GROUP "the collapsed group does not show its newest card"
if showing "$ARTIFACTS/a11y-group.json" "Quiet Note"; then
    fail G-NOTIFY-GROUP "the older card shows in full in a collapsed group"
fi
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-group-open.json" 20 \
    --press "Tuna Desktop Proof" || fail G-NOTIFY-GROUP "could not press the group"
scrot "$ARTIFACTS/14c-notification-group-expanded.png" >/dev/null
for name in "Quiet Two" "Quiet Note" "Collapse"; do
    showing "$ARTIFACTS/a11y-group-open.json" "$name" ||
        fail G-NOTIFY-GROUP "the expanded group does not show \"$name\""
done
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-group-cleared.json" 20 \
    --press "Clear" || fail G-NOTIFY-GROUP "could not press Clear"
showing "$ARTIFACTS/a11y-group-cleared.json" "No Notifications" ||
    fail G-NOTIFY-GROUP "Clear did not empty the grouped list"
pass G-NOTIFY-GROUP "an app's notifications group, collapsed, and expand on press"
xdotool key Escape
# The next click belongs to the panel, after the calendar's popup grab
# has actually closed and returned pointer focus.
for _ in $(seq 1 20); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-group-closed.json" 20 || fail G-NOTIFY-GROUP "post-Escape calendar dump failed"
    showing "$ARTIFACTS/a11y-group-closed.json" "No Notifications" || break
    sleep 0.1
done
if showing "$ARTIFACTS/a11y-group-closed.json" "No Notifications"; then fail G-NOTIFY-GROUP "Escape did not close the calendar before opening quick settings"; fi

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
notify_hinted "Policy First" "Filed while the app is enabled" || fail G-NOTIFY-POLICY "Notify call failed"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-first.json" 20 ||
    fail G-NOTIFY-POLICY "accessibility dump failed"
showing "$ARTIFACTS/a11y-policy-first.json" "Policy First" ||
    fail G-NOTIFY-POLICY "no banner for a notification from an enabled app"
gsettings get org.gnome.desktop.notifications application-children | grep -q "$POLICY_APP" ||
    fail G-NOTIFY-POLICY "the first notification did not register the app in application-children"
tuna_gsettings_set "org.gnome.desktop.notifications.application:/org/gnome/desktop/notifications/application/$POLICY_APP/" enable false
sleep 1
notify_hinted "Policy Held" "Hidden while the app is disabled" || fail G-NOTIFY-POLICY "Notify call failed"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-held.json" 20 ||
    fail G-NOTIFY-POLICY "accessibility dump failed"
if showing "$ARTIFACTS/a11y-policy-held.json" "Policy Held"; then
    fail G-NOTIFY-POLICY "a disabled app's notification showed a banner"
fi
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-list.json" 20 ||
    fail G-NOTIFY-POLICY "accessibility dump failed"
# GNOME takes the disabled app's whole source out of the tray
# (`_onSourceEnableChanged`): what it filed while enabled hides too.
for policy_title in "Policy First" "Policy Held"; do
    if showing "$ARTIFACTS/a11y-policy-list.json" "$policy_title"; then
        fail G-NOTIFY-POLICY "the disabled app's \"$policy_title\" is in the list"
    fi
done
# Enabled again, its source comes back with both notifications.
tuna_gsettings_set "org.gnome.desktop.notifications.application:/org/gnome/desktop/notifications/application/$POLICY_APP/" enable true
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-restored.json" 20 ||
    fail G-NOTIFY-POLICY "accessibility dump failed"
# The two come back as one collapsed group showing the newest; pressing
# the group (named for the app) shows both.
showing "$ARTIFACTS/a11y-policy-restored.json" "Policy Held" ||
    fail G-NOTIFY-POLICY "re-enabling the app did not bring \"Policy Held\" back to the list"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-restored-open.json" 20 \
    --press "Tuna Proof Notes" || fail G-NOTIFY-POLICY "could not press the restored group"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-restored-open.json" 20 ||
    fail G-NOTIFY-POLICY "accessibility dump failed"
for policy_title in "Policy First" "Policy Held"; do
    showing "$ARTIFACTS/a11y-policy-restored-open.json" "$policy_title" ||
        fail G-NOTIFY-POLICY "re-enabling the app did not bring \"$policy_title\" back to the list"
done
pass G-NOTIFY-POLICY "first notify registers the app; disabling it hides its banners and list entries, re-enabling brings them back"
# Leave the list empty and the settings as found for the next gates.
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-policy-cleared.json" 20 \
    --press "Clear" || fail G-NOTIFY-POLICY "could not press Clear"
showing "$ARTIFACTS/a11y-policy-cleared.json" "No Notifications" ||
    fail G-NOTIFY-POLICY "Clear did not empty the policy list"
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
open_qs() {
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
    sleep 2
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
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-external-cleared.json" 20 --press "Clear" ||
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

# NMSectionItem use-submenu changes live when a second adapter arrives.
gdbus call --address "$DBUS_SYSTEM_BUS_ADDRESS" --dest org.freedesktop.NetworkManager \
    --object-path /org/freedesktop/NetworkManager --method org.tuna.Proof.Network.SecondWired true >/dev/null
sleep 1
open_qs
qs_press "Wired Menu" wired-several || fail G-NM-WIRED "could not open wired menu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wired-several.json" 20 || fail G-NM-WIRED "dump failed"
showing "$ARTIFACTS/a11y-wired-several.json" "Wired (enp1s0)" || fail G-NM-WIRED "first adapter has no submenu"
showing "$ARTIFACTS/a11y-wired-several.json" "Wired (enp2s0)" || fail G-NM-WIRED "second adapter has no submenu"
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
# from the CUPS stub; a row opens the queue window with GNOME's rows
# (model, location, address, status, ink), the stopped printer's error
# banner and Restart, the active job with Cancel, and the Test Page,
# Clean Print Heads, Use Printer by Default, Clear All and Remove
# Printer actions. The stub's call log proves live discovery and that
# Cancel and Test Page reach the server.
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
qs_press "OfficeJet Pro (Default) — Ready — 1 Job" printers-window ||
    fail G-QS-PRINTERS "could not open the queue window"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-printers-window.json" 20 ||
    fail G-QS-PRINTERS "queue window dump failed"
scrot "$ARTIFACTS/15d-printers-window.png" >/dev/null
for name in "Printers" "OfficeJet Pro (Default)" "LabelPrinter" "HP OfficeJet Pro 9020" \
    "Front Office" "usb://HP/OfficeJet%20Pro?serial=CN123" \
    "Black 80%, Cyan 60%, Magenta 55%, Yellow 40%" "Restart" \
    "Quarterly Report — proof-user — Printing" "Test Page" "Clean Print Heads" \
    "Use Printer by Default" "Clear All" "Remove Printer" "No Active Printer Jobs" \
    "Add Printer…" "Refresh"; do
    showing "$ARTIFACTS/a11y-qs-printers-window.json" "$name" ||
        fail G-QS-PRINTERS "no '$name' in the queue window"
done
# The stopped printer's banner carries GNOME's restart advice.
jq -e 'any(.[]; .showing and (.name | contains("Out of paper")))' \
    "$ARTIFACTS/a11y-qs-printers-window.json" >/dev/null ||
    fail G-QS-PRINTERS "no Out of paper banner on the stopped printer"
qs_press "Cancel" printers-cancel || fail G-QS-PRINTERS "could not press Cancel"
for _ in $(seq 1 20); do grep -qE "^[0-9.]+ Cancel-Job id=42$" "$TUNA_STUB_CUPS_LOG" 2>/dev/null && break; sleep 0.5; done
grep -qE "^[0-9.]+ Cancel-Job id=42$" "$TUNA_STUB_CUPS_LOG" ||
    fail G-QS-PRINTERS "Cancel did not reach CUPS as Cancel-Job 42"
qs_press "Test Page" printers-test || fail G-QS-PRINTERS "could not press Test Page"
for _ in $(seq 1 20); do grep -qE "^[0-9.]+ Print-Job " "$TUNA_STUB_CUPS_LOG" 2>/dev/null && break; sleep 0.5; done
grep -qE "^[0-9.]+ Print-Job " "$TUNA_STUB_CUPS_LOG" ||
    fail G-QS-PRINTERS "Test Page did not reach CUPS as Print-Job"
qs_press "Close" printers-close || fail G-QS-PRINTERS "could not close the queue window"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-qs-printers-closed.json" 20 ||
    fail G-QS-PRINTERS "post-close dump failed"
if showing "$ARTIFACTS/a11y-qs-printers-closed.json" "Quarterly Report — proof-user — Printing"; then
    fail G-QS-PRINTERS "the queue window is still open after Close"
fi
pass G-QS-PRINTERS "the Printers menu lists the print server's printers, and the queue window shows jobs and drives Cancel and Test Page"
sleep 1
xdotool key Escape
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
    mru_releases="$(grep -c 'modifier super keycode=[0-9]* pressed=false' "$LOG")"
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
