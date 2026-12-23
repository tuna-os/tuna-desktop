#!/bin/sh
# Sourced by tuna-gtk-shell-proof, also used by its focused X11 frames run
# (--x11-frames-only). Requires that harness's private bus, nested window,
# GTK shell, AT-SPI and assertion helpers. P-WM-10 (#1034).
#
# X11 windows get their title bars as in Mutter 51: the compositor runs a
# frames client (tuna-x11-frames, a GTK4 X11 program) that makes one frame
# window with a header bar per decorated window, and the window manager
# reparents the window into it. The gates read both sides: the X server
# (xprop, xwininfo on the session's own display), the compositor's state
# file, the frames client's accessible tree and the output's pixels, and
# they drive the header bar with the real pointer.

# The session's own X server (Xwayland), set by x11_frames_proof.
X11F_DISPLAY=""

# jq: the nodes of the frames client's frame titled $t (its header bar's
# label and buttons), from a tuna-a11y-dump of tuna-x11-frames. A quoted
# heredoc holds the program literally, so no shellcheck directive is needed.
X11F_JQ=$(cat <<'JQEOF'
def frame($t): . as $all
    | ([range(0; length) | select($all[.].role == "frame" and $all[.].name == $t and $all[.].showing)][0]) as $i
    | if $i == null then null
      else [label $out | $all[$i + 1:][] | if .depth <= $all[$i].depth then break $out else . end] end;
  def buttons: map(select(.showing and (.role == "push button" or .role == "button")));
JQEOF
)

# Run a command as a client of the session's own X server. Clients kept
# running take DISPLAY themselves: `$!` must be the client, not a shell.
x11f() { DISPLAY="$X11F_DISPLAY" "$@"; }

# Retry "$@" for up to $1 seconds.
x11f_until() {
    x11f_deadline=$(($(date +%s) + $1))
    shift
    while :; do
        "$@" && return 0
        [ "$(date +%s)" -ge "$x11f_deadline" ] && return 1
        sleep 0.2
    done
}

# One field (jq expression $2) of compositor window $1.
x11f_win() { jq -r ".windows[] | select(.id == $1) | $2" "$CSTATE"; }

# The id of the one X11 window mapped since the id list $1 was taken.
x11f_new_id() {
    x11f_new="[.windows[] | select(.x11_window_id != null and (.id as \$i | $1 | index(\$i) == null))]"
    cstate "$x11f_new | length == 1" "$2" 20 || return 1
    jq -r "${x11f_new}[0].id" "$CSTATE"
}

# "X Y W H" of X11 window $1 in root coordinates, as the X server has it.
x11f_geometry() {
    x11f xwininfo -id "$1" 2>/dev/null | awk '
        /Absolute upper-left X:/ { x = $NF }
        /Absolute upper-left Y:/ { y = $NF }
        /^ *Width:/ { w = $NF }
        /^ *Height:/ { h = $NF }
        END { print x, y, w, h }'
}

# The four cardinals of property $2 on X11 window $1 as "a,b,c,d"; empty
# when the window has no such property.
x11f_cardinals() {
    x11f xprop -id "$1" "$2" 2>/dev/null | sed -n "s/^$2(CARDINAL) = //p" | tr -d ' '
}

# The X11 window id (decimal) that window $1's parent names in
# _MUTTER_FRAME_FOR; empty when the parent is no frames-client frame.
x11f_frame_for() {
    x11f_target="$(x11f xprop -id "$1" _MUTTER_FRAME_FOR 2>/dev/null | sed -n 's/.*window id # \(0x[0-9a-f]*\).*/\1/p')"
    [ -n "$x11f_target" ] && printf '%d\n' "$x11f_target"
}

# The parent window (hex) of X11 window $1.
x11f_parent() {
    x11f xwininfo -id "$1" -tree 2>/dev/null | sed -n 's/^ *Parent window id: \(0x[0-9a-f]*\).*/\1/p'
}

# Whether X11 window $1 is where the compositor's window $2 says it is:
# $3 picks the rectangle ("x11_buffer_rect" for the window carrying the
# surface; "client" for the application's own window inside the borders).
x11f_placed() {
    if [ "$3" = client ]; then
        x11f_want="$(x11f_win "$2" '"\(.rect[0] + .x11_frame_extents[0]) \(.rect[1] + .x11_frame_extents[2]) \(.rect[2] - .x11_frame_extents[0] - .x11_frame_extents[1]) \(.rect[3] - .x11_frame_extents[2] - .x11_frame_extents[3])"')"
    else
        x11f_want="$(x11f_win "$2" ".$3 | map(tostring) | join(\" \")")"
    fi
    [ -n "$x11f_want" ] && [ "$(x11f_geometry "$1")" = "$x11f_want" ]
}

# Whether _NET_WM_STATE of X11 window $1 lists atom $2.
x11f_state_has() { x11f xprop -id "$1" _NET_WM_STATE 2>/dev/null | grep -q "$2"; }
x11f_state_lacks() { ! x11f_state_has "$1" "$2"; }

# The state (Normal, Iconic, Withdrawn) in WM_STATE of X11 window $1.
x11f_wm_state() { x11f xprop -id "$1" WM_STATE 2>/dev/null | sed -n 's/.*window state: //p'; }
x11f_wm_state_is() { [ "$(x11f_wm_state "$1")" = "$2" ]; }

# Dump the frames client's accessible tree to $1 until jq filter $2 holds.
x11f_a11y() {
    x11f_a11y_end=$(($(date +%s) + 20))
    while :; do
        if "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-x11-frames "$1" 10 >/dev/null 2>&1 &&
            jq -e "$X11F_JQ $2" "$1" >/dev/null 2>&1; then
            return 0
        fi
        [ "$(date +%s)" -gt "$x11f_a11y_end" ] && return 1
        sleep 0.3
    done
}

# "X Y" of the centre of the showing button named $3 in the frame titled
# $2 of dump $1, in output coordinates: the frame's accessible bounds
# start at the window's rectangle ($4 $5).
x11f_button() {
    jq -r --arg t "$2" --arg n "$3" --argjson x "$4" --argjson y "$5" "$X11F_JQ"'
        frame($t) | buttons | map(select(.name == $n))[0].bounds
        | "\(($x + .[0] + .[2] / 2) | floor) \(($y + .[1] + .[3] / 2) | floor)"' "$1"
}

# Raw RGB of the $4 x $5 block at $2,$3 of PNG $1.
x11f_block() {
    ffmpeg -loglevel error -i "$1" -vf "crop=$4:$5:$2:$3" -f rawvideo -pix_fmt rgb24 -
}

# Whether the pixel at $2,$3 of PNG $1 is the probe's own background
# (xclock -bg '#c061cb').
x11f_magenta() {
    read -r x11f_r x11f_g x11f_b <<EOF
$(px "$1" "$2" "$3")
EOF
    [ "${x11f_r:-0}" -ge 150 ] && [ "${x11f_g:-255}" -le 130 ] && [ "${x11f_b:-0}" -ge 150 ]
}

# Press button 1 at $1,$2, move to $3,$4 in steps and release: enough
# distinct samples for GTK to recognize the drag before the last one.
x11f_drag() {
    xdotool mousemove --window "$WID" "$1" "$2"
    sleep 0.3
    xdotool mousedown 1
    sleep 0.1
    for x11f_step in 1 2 3 4 5 6 7 8; do
        xdotool mousemove --window "$WID" $(($1 + ($3 - $1) * x11f_step / 8)) $(($2 + ($4 - $2) * x11f_step / 8))
        sleep 0.05
    done
    sleep 0.2
    xdotool mouseup 1
}

# The frames client's records since log offset $1 that name a failure:
# an X error is fatal to a GDK program, and a critical is a bug.
x11f_log_errors() {
    tail -c +"$(($1 + 1))" "$LOG" |
        grep -E 'tuna-x11-frames.*(CRITICAL|ERROR)|X Window System error|tuna-compositor: x11 frames: offer refused' || true
}

# The frames client's launcher, and the file that holds its start.
X11F_LAUNCH=""
X11F_HOLD=""

# Have the compositor about to start run its frames client through a
# launcher (the supervisor's TUNA_X11_FRAMES), so that a gate can hold the
# client's next start. The supervisor starts a new frames client half a
# second after one died; what G-X11-FRAME-RECOVERY reads in between would
# otherwise have to be caught in that half second.
#
# The launcher becomes the frames client the supervisor itself would have
# run (crates/compositor/src/x11_frames.rs `resolve`: tuna-x11-frames
# beside the compositor's executable, otherwise on PATH). It is the same
# process: the pid the supervisor started, named tuna-x11-frames from then
# on. Until then it carries its own name, so a held start is not taken
# for a running frames client (pgrep -x tuna-x11-frames); to the
# supervisor it is a client that started and has not exited, which costs
# no restart. Without the hold file it starts the client at once.
x11f_launcher() {
    X11F_LAUNCH="$ARTIFACTS/x11f-launch"
    X11F_HOLD="$X11F_LAUNCH.hold"
    rm -f "$X11F_HOLD"
    cat >"$X11F_LAUNCH" <<'EOF'
#!/bin/sh
# Written by scripts/lib/tuna-x11-frames-proof.sh (x11f_launcher): the
# compositor's frames client, not started while "$0.hold" exists. The
# wait ends with the compositor, and after a minute whatever became of
# the proof that asked for it.
held=0
while [ -e "$0.hold" ] && [ "$held" -lt 600 ]; do
    kill -0 "$PPID" 2>/dev/null || exit 1
    sleep 0.1
    held=$((held + 1))
done
compositor="$(readlink "/proc/$PPID/exe" 2>/dev/null || true)"
if [ -f "${compositor%/*}/tuna-x11-frames" ]; then
    exec "${compositor%/*}/tuna-x11-frames" "$@"
fi
exec tuna-x11-frames "$@"
EOF
    chmod +x "$X11F_LAUNCH"
    TUNA_X11_FRAMES="$X11F_LAUNCH"
    export TUNA_X11_FRAMES
}

x11_frames_proof() {
for x11f_tool in Xwayland xclock xeyes xev xprop xwininfo; do
    command -v "$x11f_tool" >/dev/null 2>&1 ||
        fail G-X11-FRAME "the X11 frame gates need $x11f_tool"
done
cstate '.x11_display != null' "xwayland" 30 || fail G-X11-FRAME "XWayland never came up"
X11F_DISPLAY="$(jq -r '.x11_display' "$CSTATE")"
# The display may only be reserved: its first client starts Xwayland, and
# the window manager holds the XSETTINGS selection for a moment while it
# comes up. gsd-xsettings, started below, exits when it finds an owner, so
# another client brings the display up first.
DISPLAY="$X11F_DISPLAY" timeout 30 xprop -root >/dev/null 2>&1 || true
cstate '.x11_ready' "X11 window manager" 30 || fail G-X11-FRAME "the X11 window manager never started"
x11f_mark="$(wc -c <"$LOG")"
# The header bars read button-layout and the title-bar click actions as
# XSETTINGS (Gtk/DecorationLayout, Gtk/Titlebar*Click). Like Mutter, the
# window manager never owns that selection (G-XSETTINGS-SOUNDS checks it
# is free); gnome-settings-daemon's xsettings plugin does, started with
# Xwayland in a GNOME session. Run the distribution one on this display.
x11f_gsd_xsettings=""
for x11f_candidate in /usr/libexec/gsd-xsettings /usr/lib/gsd-xsettings; do
    if [ -x "$x11f_candidate" ]; then x11f_gsd_xsettings="$x11f_candidate"; break; fi
done
[ -n "$x11f_gsd_xsettings" ] || fail G-X11-FRAME "the X11 frame gates need gsd-xsettings"
DISPLAY="$X11F_DISPLAY" "$x11f_gsd_xsettings" >"$ARTIFACTS/gsd-xsettings-x11-frames.log" 2>&1 &
GSD_XSETTINGS_PID=$!
# The header bar's buttons are GNOME's button-layout; the journey sets
# it, whatever the host's default is.
x11f_layout="$(gsettings get org.gnome.desktop.wm.preferences button-layout)"
tuna_gsettings_set org.gnome.desktop.wm.preferences button-layout 'appmenu:close'

# G-X11-FRAME: a plain X11 window (xclock sets no Motif hints) asks the
# window manager for its decoration. Mutter's handshake, read from the X
# server: _MUTTER_NEEDS_FRAME on the client, a frames-client window
# naming it in _MUTTER_FRAME_FOR as its parent, the borders that frame
# reports published as the client's _NET_FRAME_EXTENTS.
x11f_before="$(jq -c '[.windows[] | .id]' "$CSTATE")"
DISPLAY="$X11F_DISPLAY" xclock -geometry 600x200 -bg '#c061cb' -title 'Tuna Frame Probe' >/dev/null 2>&1 &
x11f_probe_pid=$!
x11f_probe="$(x11f_new_id "$x11f_before" "frame probe mapped")" ||
    fail G-X11-FRAME "the X11 probe never mapped"
cstate ".windows[] | select(.id == $x11f_probe) | .x11_framed and .x11_frame_extents[2] > 0" "probe framed" ||
    fail G-X11-FRAME "the X11 probe got no frame"
x11f_frames_pid="$(pgrep -P "$COMPOSITOR_PID" -x tuna-x11-frames || true)"
[ "$(printf '%s\n' "$x11f_frames_pid" | grep -c .)" = 1 ] ||
    fail G-X11-FRAME "expected one frames client owned by the compositor, found '$x11f_frames_pid'"
x11f_client="$(x11f_win "$x11f_probe" .x11_window_id)"
x11f_top="$(x11f_win "$x11f_probe" '.x11_frame_extents[2]')"
x11f_extents="$(x11f_win "$x11f_probe" '.x11_frame_extents | map(tostring) | join(",")')"
[ "$(x11f_cardinals "$x11f_client" _MUTTER_NEEDS_FRAME)" = 1 ] ||
    fail G-X11-FRAME "the client does not carry _MUTTER_NEEDS_FRAME"
x11f_frame="$(x11f_parent "$x11f_client")"
[ "$(x11f_frame_for "$x11f_frame")" = "$x11f_client" ] ||
    fail G-X11-FRAME "the client's parent $x11f_frame does not name it in _MUTTER_FRAME_FOR"
x11f xprop -id "$x11f_frame" _NET_WM_PID | grep -q " = $x11f_frames_pid\$" ||
    fail G-X11-FRAME "the frame window is not the frames client's"
[ "$(x11f_cardinals "$x11f_frame" _MUTTER_FRAME_EXTENTS)" = "$x11f_extents" ] ||
    fail G-X11-FRAME "the frame reports $(x11f_cardinals "$x11f_frame" _MUTTER_FRAME_EXTENTS), the window manager read $x11f_extents"
[ "$(x11f_cardinals "$x11f_client" _NET_FRAME_EXTENTS)" = "$x11f_extents" ] ||
    fail G-X11-FRAME "_NET_FRAME_EXTENTS is '$(x11f_cardinals "$x11f_client" _NET_FRAME_EXTENTS)', not $x11f_extents"
# The window is the client plus its title bar, and nothing else: the
# application keeps the size it asked for, right under the header, and
# the frame's shadow (GDK's _GTK_FRAME_EXTENTS on the frame window) lies
# outside the window's rectangle.
cstate ".windows[] | select(.id == $x11f_probe) | .rect[2] == 600 and .rect[3] == 200 + $x11f_top" "probe size" 5 ||
    fail G-X11-FRAME "the framed window is not the 600x200 client plus a $x11f_top px title bar"
x11f_shadow="$(x11f_cardinals "$x11f_frame" _GTK_FRAME_EXTENTS)"
[ -n "$x11f_shadow" ] || fail G-X11-FRAME "the frame window reports no invisible border"
cstate ".windows[] | select(.id == $x11f_probe) | [$x11f_shadow] as [\$l, \$r, \$t, \$b]
    | .x11_buffer_rect == [.rect[0] - \$l, .rect[1] - \$t, .rect[2] + \$l + \$r, .rect[3] + \$t + \$b]" "shadow outside the window" 5 ||
    fail G-X11-FRAME "the frame's shadow ($x11f_shadow) is counted as part of the window"
x11f_until 5 x11f_placed "$x11f_frame" "$x11f_probe" x11_buffer_rect ||
    fail G-X11-FRAME "the frame window is at '$(x11f_geometry "$x11f_frame")', not where the compositor has it"
x11f_until 5 x11f_placed "$x11f_client" "$x11f_probe" client ||
    fail G-X11-FRAME "the client window is at '$(x11f_geometry "$x11f_client")', not under the title bar"
# The header bar is GTK's own: the title and the buttons a screen reader
# finds are what is drawn.
kill -0 "$GSD_XSETTINGS_PID" 2>/dev/null ||
    fail G-X11-FRAME "gsd-xsettings exited: $(tail -3 "$ARTIFACTS/gsd-xsettings-x11-frames.log")"
x11f_a11y "$ARTIFACTS/a11y-x11-frame.json" 'frame("Tuna Frame Probe") | any(.[]; .role == "label" and .name == "Tuna Frame Probe" and .showing) and (buttons | map(.name) == ["Close"])' ||
    fail G-X11-FRAME "the frame's header bar does not show the window title and a lone Close button"
tuna_gsettings_set org.gnome.desktop.wm.preferences button-layout 'close:minimize,maximize'
x11f_a11y "$ARTIFACTS/a11y-x11-frame-layout.json" 'frame("Tuna Frame Probe") | buttons | sort_by(.bounds[0]) | map(.name) == ["Close", "Minimize", "Maximize"]' ||
    fail G-X11-FRAME "button-layout 'close:minimize,maximize' did not reach the header bar"
tuna_gsettings_set org.gnome.desktop.wm.preferences button-layout 'appmenu:close'
x11f_a11y "$ARTIFACTS/a11y-x11-frame.json" 'frame("Tuna Frame Probe") | buttons | map(.name) == ["Close"]' ||
    fail G-X11-FRAME "button-layout 'appmenu:close' did not come back"
x11f xprop -id "$x11f_client" -f _NET_WM_NAME 8u -set _NET_WM_NAME 'Tuna Frame Renamed'
x11f_a11y "$ARTIFACTS/a11y-x11-frame-renamed.json" 'frame("Tuna Frame Renamed") | any(.[]; .role == "label" and .name == "Tuna Frame Renamed" and .showing)' ||
    fail G-X11-FRAME "the title bar did not follow _NET_WM_NAME"
# Pixels: the header band is drawn above the client, the client starts on
# the row after it and ends on the window's last row and column.
sleep 1
scrot -o "$ARTIFACTS/20-x11-frame.png" >/dev/null
read -r x11f_x x11f_y x11f_w x11f_h <<EOF
$(x11f_win "$x11f_probe" '.rect | map(tostring) | join(" ")')
EOF
x11f_magenta "$ARTIFACTS/20-x11-frame.png" $((x11f_x + 5)) $((x11f_y + x11f_top)) ||
    fail G-X11-FRAME "the client's first row is not right under the $x11f_top px header"
if x11f_magenta "$ARTIFACTS/20-x11-frame.png" $((x11f_x + 5)) $((x11f_y + x11f_top - 1)) ||
    x11f_magenta "$ARTIFACTS/20-x11-frame.png" $((x11f_x + 5)) $((x11f_y + 5)); then
    fail G-X11-FRAME "no header band is drawn above the client"
fi
x11f_magenta "$ARTIFACTS/20-x11-frame.png" $((x11f_x + x11f_w - 1)) $((x11f_y + x11f_h - 1)) ||
    fail G-X11-FRAME "the client does not reach the window's bottom right corner"
if x11f_magenta "$ARTIFACTS/20-x11-frame.png" $((x11f_x + x11f_w + 1)) $((x11f_y + x11f_h / 2)) ||
    x11f_magenta "$ARTIFACTS/20-x11-frame.png" $((x11f_x + x11f_w / 2)) $((x11f_y + x11f_h + 1)); then
    fail G-X11-FRAME "the client is drawn outside the window"
fi
# Focus: the window manager mirrors _NET_WM_STATE onto the frame window,
# and GTK draws the header bar focused or backdrop from it. Another X11
# window takes the focus; a block of the header bar clear of that
# window and its shadow (the Close button, else the bar's other end)
# must be drawn differently.
cstate ".focused == $x11f_probe" "probe focused" 5 || fail G-X11-FRAME "the mapped probe is not focused"
x11f_until 5 x11f_state_has "$x11f_frame" _NET_WM_STATE_FOCUSED ||
    fail G-X11-FRAME "the focused window's frame is not marked _NET_WM_STATE_FOCUSED"
# The button's centre takes two words; read them as two variables.
read -r x11f_btn_x x11f_btn_y <<EOF
$(x11f_button "$ARTIFACTS/a11y-x11-frame-renamed.json" "Tuna Frame Renamed" Close "$x11f_x" "$x11f_y")
EOF
x11f_close_x=$((x11f_btn_x - 12)) x11f_close_y=$((x11f_btn_y - 12))
x11f_before="$(jq -c '[.windows[] | .id]' "$CSTATE")"
DISPLAY="$X11F_DISPLAY" xeyes >/dev/null 2>&1 &
x11f_other_pid=$!
x11f_other="$(x11f_new_id "$x11f_before" "second X11 window mapped")" ||
    fail G-X11-FRAME "a second X11 window never mapped"
cstate ".focused == $x11f_other and (.windows[] | select(.id == $x11f_other) | .x11_framed)" "second window focused" ||
    fail G-X11-FRAME "the second X11 window was not framed and focused"
x11f_until 5 x11f_state_lacks "$x11f_frame" _NET_WM_STATE_FOCUSED ||
    fail G-X11-FRAME "the unfocused window's frame is still marked _NET_WM_STATE_FOCUSED"
# Whether a 24 px block at $1,$2 is outside the second window's surface.
x11f_clear_of_other() {
    jq -e ".windows[] | select(.id == $x11f_other) | .x11_buffer_rect
        | ($1 + 24 <= .[0]) or ($1 >= .[0] + .[2]) or ($2 + 24 <= .[1]) or ($2 >= .[1] + .[3])" "$CSTATE" >/dev/null
}
if x11f_clear_of_other "$x11f_close_x" "$x11f_close_y"; then
    x11f_block_x="$x11f_close_x" x11f_block_y="$x11f_close_y"
elif x11f_clear_of_other $((x11f_x + 6)) $((x11f_y + 6)); then
    x11f_block_x=$((x11f_x + 6)) x11f_block_y=$((x11f_y + 6))
else
    fail G-X11-FRAME "the second window covers both ends of the probe's header bar; the backdrop frame cannot be read"
fi
x11f_block "$ARTIFACTS/20-x11-frame.png" "$x11f_block_x" "$x11f_block_y" 24 24 >"$ARTIFACTS/x11-frame-close-focused.rgb"
sleep 1
scrot -o "$ARTIFACTS/20-x11-frame-backdrop.png" >/dev/null
x11f_block "$ARTIFACTS/20-x11-frame-backdrop.png" "$x11f_block_x" "$x11f_block_y" 24 24 >"$ARTIFACTS/x11-frame-close-backdrop.rgb"
if cmp -s "$ARTIFACTS/x11-frame-close-focused.rgb" "$ARTIFACTS/x11-frame-close-backdrop.rgb"; then
    fail G-X11-FRAME "the header bar is drawn the same focused and in the backdrop"
fi
x11f_magenta "$ARTIFACTS/20-x11-frame-backdrop.png" $((x11f_x + 5)) $((x11f_y + x11f_top)) ||
    fail G-X11-FRAME "the backdrop window lost its client content"
pass G-X11-FRAME "an X11 window is reparented into a tuna-x11-frames frame: _NET_FRAME_EXTENTS $x11f_extents, title and button-layout in a header bar drawn above the client, focused and backdrop"

# G-X11-FRAME-ACTIONS: the header bar asks the window manager through
# GDK's X11 requests on the frame window (_NET_WM_MOVERESIZE,
# _NET_WM_STATE, _GTK_SHOW_WINDOW_MENU); the close button asks the
# client (WM_DELETE_WINDOW). All from the real pointer.
x11f_grab_x=$((x11f_x + 40)) x11f_grab_y=$((x11f_y + x11f_top / 2))
x11f_drag "$x11f_grab_x" "$x11f_grab_y" 100 $((80 + x11f_top / 2))
x11f_x=60 x11f_y=80
cstate ".focused == $x11f_probe and .interactive_move_window == null and (.windows[] | select(.id == $x11f_probe) | .rect == [$x11f_x, $x11f_y, $x11f_w, $x11f_h])" "title bar drag" 10 ||
    fail G-X11-FRAME-ACTIONS "dragging the title bar did not move the window with the pointer to $x11f_x,$x11f_y"
# The X11 windows follow: clients place menus by root coordinates.
x11f_until 5 x11f_placed "$x11f_frame" "$x11f_probe" x11_buffer_rect ||
    fail G-X11-FRAME-ACTIONS "the frame window stayed at '$(x11f_geometry "$x11f_frame")' after the move"
x11f_until 5 x11f_placed "$x11f_client" "$x11f_probe" client ||
    fail G-X11-FRAME-ACTIONS "the client window stayed at '$(x11f_geometry "$x11f_client")' after the move"
x11f_until 5 x11f_state_has "$x11f_frame" _NET_WM_STATE_FOCUSED ||
    fail G-X11-FRAME-ACTIONS "pressing the title bar did not focus the frame again"
# Double click: GNOME's action-double-click-titlebar, toggle-maximize.
x11f_grab_x=$((x11f_x + 40)) x11f_grab_y=$((x11f_y + x11f_top / 2))
xdotool mousemove --window "$WID" "$x11f_grab_x" "$x11f_grab_y"
sleep 0.3
xdotool click --repeat 2 --delay 80 1
cstate ".windows[] | select(.id == $x11f_probe) | .rect[0] == 0 and .rect[1] >= 32 and .rect[2] == $WIDTH and .x11_framed and .x11_frame_extents[2] > 0 and .x11_buffer_rect == .rect" "maximized" 10 ||
    fail G-X11-FRAME-ACTIONS "a double click on the title bar did not maximize the framed window (without shadow)"
x11f_until 5 x11f_state_has "$x11f_client" _NET_WM_STATE_MAXIMIZED_VERT ||
    fail G-X11-FRAME-ACTIONS "the maximized client is not marked _NET_WM_STATE_MAXIMIZED_VERT"
x11f_until 5 x11f_placed "$x11f_client" "$x11f_probe" client ||
    fail G-X11-FRAME-ACTIONS "the maximized client is at '$(x11f_geometry "$x11f_client")', not under the title bar"
sleep 1
scrot -o "$ARTIFACTS/20-x11-frame-maximized.png" >/dev/null
x11f_max_y="$(x11f_win "$x11f_probe" '.rect[1]')"
x11f_max_top="$(x11f_win "$x11f_probe" '.x11_frame_extents[2]')"
if ! x11f_magenta "$ARTIFACTS/20-x11-frame-maximized.png" 5 $((x11f_max_y + x11f_max_top)) ||
    ! x11f_magenta "$ARTIFACTS/20-x11-frame-maximized.png" $((WIDTH - 1)) $((HEIGHT - 1)); then
    fail G-X11-FRAME-ACTIONS "the maximized client does not fill the work area under its title bar"
fi
xdotool mousemove --window "$WID" 40 $((x11f_max_y + x11f_max_top / 2))
sleep 0.3
xdotool click --repeat 2 --delay 80 1
cstate ".windows[] | select(.id == $x11f_probe) | .rect == [$x11f_x, $x11f_y, $x11f_w, $x11f_h] and .x11_buffer_rect != .rect" "restored" 10 ||
    fail G-X11-FRAME-ACTIONS "a second double click did not restore the window to $x11f_x,$x11f_y ${x11f_w}x$x11f_h"
x11f_until 5 x11f_state_lacks "$x11f_client" _NET_WM_STATE_MAXIMIZED_VERT ||
    fail G-X11-FRAME-ACTIONS "the restored client is still marked maximized"
x11f_until 5 x11f_placed "$x11f_client" "$x11f_probe" client ||
    fail G-X11-FRAME-ACTIONS "the restored client is at '$(x11f_geometry "$x11f_client")'"
# The resize handle in the frame's shadow, right of the window.
sleep 0.5
x11f_drag $((x11f_x + x11f_w + 3)) $((x11f_y + x11f_h / 2)) $((x11f_x + x11f_w + 53)) $((x11f_y + x11f_h / 2))
x11f_w=$((x11f_w + 50))
cstate ".windows[] | select(.id == $x11f_probe) | .rect == [$x11f_x, $x11f_y, $x11f_w, $x11f_h]" "edge resize" 10 ||
    fail G-X11-FRAME-ACTIONS "dragging the right edge did not widen the window by 50 px"
x11f_until 5 x11f_placed "$x11f_client" "$x11f_probe" client ||
    fail G-X11-FRAME-ACTIONS "the client was not resized with its frame: '$(x11f_geometry "$x11f_client")'"
# Secondary click: GNOME's action-right-click-titlebar, the window menu.
# The compositor says when the shell's menu surface is there; its tree
# is read once it has settled, never while it is torn down.
sleep 0.5
xdotool mousemove --window "$WID" $((x11f_x + 40)) $((x11f_y + x11f_top / 2)) click 3
cstate '.layers | any(.namespace == "tuna-window-menu")' "window menu" 10 ||
    fail G-X11-FRAME-ACTIONS "a right click on the title bar opened no window menu"
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-x11-frame-menu.json" 20 ||
    fail G-X11-FRAME-ACTIONS "accessibility dump failed"
showing "$ARTIFACTS/a11y-x11-frame-menu.json" "Hide" ||
    fail G-X11-FRAME-ACTIONS "the right click's menu is not the window menu"
scrot -o "$ARTIFACTS/20-x11-frame-menu.png" >/dev/null
xdotool key Escape
cstate '.layers | any(.namespace == "tuna-window-menu") | not' "window menu closed" 10 ||
    fail G-X11-FRAME-ACTIONS "Escape did not close the window menu"
sleep 1
# Minimize: the header bar's button asks with WM_CHANGE_STATE, and the
# window manager tells the client its window is hidden as Mutter does
# (meta_window_x11_set_wm_state, meta_window_x11_set_net_wm_state):
# WM_STATE IconicState and _NET_WM_STATE_HIDDEN, on the frame too. Both
# go when the switcher activates the window again (#1078).
[ "$(x11f_wm_state "$x11f_client")" = Normal ] ||
    fail G-X11-FRAME-ACTIONS "a shown window's WM_STATE is '$(x11f_wm_state "$x11f_client")', not Normal"
x11f_state_lacks "$x11f_client" _NET_WM_STATE_HIDDEN ||
    fail G-X11-FRAME-ACTIONS "a shown window is marked _NET_WM_STATE_HIDDEN"
tuna_gsettings_set org.gnome.desktop.wm.preferences button-layout 'appmenu:minimize,close'
x11f_a11y "$ARTIFACTS/a11y-x11-frame-minimize.json" 'frame("Tuna Frame Renamed") | buttons | map(.name) | sort == ["Close", "Minimize"]' ||
    fail G-X11-FRAME-ACTIONS "button-layout 'appmenu:minimize,close' gave the header bar no Minimize button"
read -r x11f_btn_x x11f_btn_y <<EOF
$(x11f_button "$ARTIFACTS/a11y-x11-frame-minimize.json" "Tuna Frame Renamed" Minimize "$x11f_x" "$x11f_y")
EOF
xdotool mousemove --window "$WID" "$x11f_btn_x" "$x11f_btn_y"
sleep 0.3
xdotool click 1
cstate "(.minimized | index($x11f_probe) != null) and .focused != $x11f_probe" "probe minimized" 10 ||
    fail G-X11-FRAME-ACTIONS "the Minimize button did not hide the window"
x11f_until 5 x11f_wm_state_is "$x11f_client" Iconic ||
    fail G-X11-FRAME-ACTIONS "the minimized window's WM_STATE is '$(x11f_wm_state "$x11f_client")', not Iconic"
x11f_until 5 x11f_state_has "$x11f_client" _NET_WM_STATE_HIDDEN ||
    fail G-X11-FRAME-ACTIONS "the minimized window is not marked _NET_WM_STATE_HIDDEN"
x11f_until 5 x11f_state_has "$x11f_frame" _NET_WM_STATE_HIDDEN ||
    fail G-X11-FRAME-ACTIONS "the minimized window's frame is not marked _NET_WM_STATE_HIDDEN"
# Still managed, in its frame: hidden, not withdrawn.
[ "$(x11f_frame_for "$(x11f_parent "$x11f_client")")" = "$x11f_client" ] ||
    fail G-X11-FRAME-ACTIONS "the minimized window left its frame"
sleep 1
xdotool keydown Alt_L
xdotool key Tab
sleep 0.5
xdotool keyup Alt_L
cstate ".focused == $x11f_probe and (.minimized | index($x11f_probe) == null)" "probe restored" 10 ||
    fail G-X11-FRAME-ACTIONS "the switcher did not bring the minimized window back"
x11f_until 5 x11f_wm_state_is "$x11f_client" Normal ||
    fail G-X11-FRAME-ACTIONS "the restored window's WM_STATE is '$(x11f_wm_state "$x11f_client")', not Normal"
x11f_until 5 x11f_state_lacks "$x11f_client" _NET_WM_STATE_HIDDEN ||
    fail G-X11-FRAME-ACTIONS "the restored window is still marked _NET_WM_STATE_HIDDEN"
x11f_until 5 x11f_state_lacks "$x11f_frame" _NET_WM_STATE_HIDDEN ||
    fail G-X11-FRAME-ACTIONS "the restored window's frame is still marked _NET_WM_STATE_HIDDEN"
x11f_until 5 x11f_state_has "$x11f_frame" _NET_WM_STATE_FOCUSED ||
    fail G-X11-FRAME-ACTIONS "the restored window's frame is not marked _NET_WM_STATE_FOCUSED"
cstate ".windows[] | select(.id == $x11f_probe) | .rect == [$x11f_x, $x11f_y, $x11f_w, $x11f_h]" "restored in place" 5 ||
    fail G-X11-FRAME-ACTIONS "the restored window is not where it was minimized"
tuna_gsettings_set org.gnome.desktop.wm.preferences button-layout 'appmenu:close'
sleep 1
# Close: the button the header bar draws, found where GTK reports it.
x11f_a11y "$ARTIFACTS/a11y-x11-frame-close.json" 'frame("Tuna Frame Renamed") | buttons | map(.name) == ["Close"]' ||
    fail G-X11-FRAME-ACTIONS "the frame lost its Close button"
read -r x11f_btn_x x11f_btn_y <<EOF
$(x11f_button "$ARTIFACTS/a11y-x11-frame-close.json" "Tuna Frame Renamed" Close "$x11f_x" "$x11f_y")
EOF
xdotool mousemove --window "$WID" "$x11f_btn_x" "$x11f_btn_y"
sleep 0.3
xdotool click 1
cstate "all(.windows[]; .id != $x11f_probe)" "probe closed" 10 ||
    fail G-X11-FRAME-ACTIONS "the Close button did not close the window"
x11f_close_end=$(($(date +%s) + 10))
while kill -0 "$x11f_probe_pid" 2>/dev/null; do
    [ "$(date +%s)" -le "$x11f_close_end" ] ||
        fail G-X11-FRAME-ACTIONS "the client did not exit on WM_DELETE_WINDOW"
    sleep 0.2
done
pass G-X11-FRAME-ACTIONS "the frame's title bar moves the window with the pointer, maximizes and restores on double click, resizes from its edge, opens the window menu; its Minimize button hides the window with WM_STATE Iconic and _NET_WM_STATE_HIDDEN on client and frame until it is activated again, and its Close button closes the client"

# G-X11-FRAME-CSD: a window that draws its own decoration (GTK sets
# _MOTIF_WM_HINTS decorations to 0) keeps it, and its popover, an
# override-redirect window, is no window manager's business.
# The closed probe's exit animation must not be in the baseline frame.
sleep 1
scrot -o "$ARTIFACTS/20-x11-frame-csd-before.png" >/dev/null
x11f_before="$(jq -c '[.windows[] | .id]' "$CSTATE")"
DISPLAY="$X11F_DISPLAY" GDK_BACKEND=x11 TUNA_TEST_POPOVER=1 "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
    "Framecheck" "#1c71d8" >"$ARTIFACTS/window-x11-csd.log" 2>&1 &
x11f_csd_pid=$!
x11f_csd="$(x11f_new_id "$x11f_before" "client-decorated X11 window mapped")" ||
    fail G-X11-FRAME-CSD "the client-decorated X11 window never mapped"
x11f_csd_client="$(x11f_win "$x11f_csd" .x11_window_id)"
# Its popover opens 1.5 s after the window: by then a frame would have
# come. The frames client never heard of either window.
# shellcheck disable=SC2329 # run by x11f_until
x11f_popover() {
    x11f_or=""
    for x11f_child in $(x11f xwininfo -root -children 2>/dev/null | sed -n 's/^ *\(0x[0-9a-f]*\) .*/\1/p'); do
        x11f_info="$(x11f xwininfo -id "$x11f_child" 2>/dev/null)" || continue
        printf '%s\n' "$x11f_info" | grep -q 'Override Redirect State: yes' || continue
        printf '%s\n' "$x11f_info" | grep -q 'Map State: IsViewable' || continue
        x11f xprop -id "$x11f_child" WM_CLASS 2>/dev/null | grep -q '"tuna-test-framecheck"' || continue
        x11f_or="$x11f_child"
        return 0
    done
    return 1
}
x11f_until 15 x11f_popover || fail G-X11-FRAME-CSD "the client's override-redirect popover never mapped"
sleep 1
cstate ".windows[] | select(.id == $x11f_csd) | .x11_framed == false and .x11_frame_extents == [0, 0, 0, 0]" "no frame" 5 ||
    fail G-X11-FRAME-CSD "a client-decorated X11 window was framed"
[ -z "$(x11f_cardinals "$x11f_csd_client" _MUTTER_NEEDS_FRAME)" ] ||
    fail G-X11-FRAME-CSD "the client-decorated window was offered to the frames client"
[ -z "$(x11f_cardinals "$x11f_or" _MUTTER_NEEDS_FRAME)" ] ||
    fail G-X11-FRAME-CSD "the override-redirect window was offered to the frames client"
[ "$(x11f_parent "$x11f_or")" = "$(x11f xwininfo -root | sed -n 's/^xwininfo: Window id: \(0x[0-9a-f]*\).*/\1/p')" ] ||
    fail G-X11-FRAME-CSD "the override-redirect window was reparented"
jq -e --argjson xid "$(printf '%d' "$x11f_or")" 'all(.windows[]; .x11_window_id != $xid)' "$CSTATE" >/dev/null ||
    fail G-X11-FRAME-CSD "the override-redirect window became a managed window"
for x11f_child in "$(x11f_parent "$x11f_csd_client")" $(x11f xwininfo -root -children 2>/dev/null | sed -n 's/^ *\(0x[0-9a-f]*\) .*/\1/p'); do
    x11f_named="$(x11f_frame_for "$x11f_child" || true)"
    if [ "$x11f_named" = "$x11f_csd_client" ] || [ "$x11f_named" = "$(printf '%d' "$x11f_or")" ]; then
        fail G-X11-FRAME-CSD "frame window $x11f_child was made for an undecorated window"
    fi
done
x11f_a11y "$ARTIFACTS/a11y-x11-frame-csd.json" '(frame("Framecheck") == null) and any(.[]; .role == "frame" and .showing)' ||
    fail G-X11-FRAME-CSD "the frames client drew a header bar for the client-decorated window"
# The window's rectangle is what the client draws as its window: its own
# shadow (_GTK_FRAME_EXTENTS) is outside it and stays see-through.
x11f_shadow="$(x11f_cardinals "$x11f_csd_client" _GTK_FRAME_EXTENTS)"
[ -n "$x11f_shadow" ] || fail G-X11-FRAME-CSD "the client-decorated window reports no shadow"
cstate ".windows[] | select(.id == $x11f_csd) | [$x11f_shadow] as [\$l, \$r, \$t, \$b]
    | .x11_buffer_rect == [.rect[0] - \$l, .rect[1] - \$t, .rect[2] + \$l + \$r, .rect[3] + \$t + \$b]" "client shadow outside the window" 5 ||
    fail G-X11-FRAME-CSD "the client's own shadow ($x11f_shadow) is counted as part of the window"
scrot -o "$ARTIFACTS/20-x11-frame-csd.png" >/dev/null
read -r x11f_bx x11f_by <<EOF
$(x11f_win "$x11f_csd" '.x11_buffer_rect | "\(.[0] + 2) \(.[1] + 2)"')
EOF
[ "$(px "$ARTIFACTS/20-x11-frame-csd.png" "$x11f_bx" "$x11f_by")" = "$(px "$ARTIFACTS/20-x11-frame-csd-before.png" "$x11f_bx" "$x11f_by")" ] ||
    fail G-X11-FRAME-CSD "the corner of the client's shadow is opaque: $(px "$ARTIFACTS/20-x11-frame-csd.png" "$x11f_bx" "$x11f_by")"
kill "$x11f_csd_pid" 2>/dev/null || true
cstate "all(.windows[]; .id != $x11f_csd)" "client-decorated window closed" 10 ||
    fail G-X11-FRAME-CSD "the client-decorated window stayed after its client exited"
pass G-X11-FRAME-CSD "a client-decorated X11 window and its override-redirect popover get no frame; the client's own shadow stays outside the window"

# G-X11-FRAME-RECOVERY: the frames client dies. The X server hands its
# clients back (the save set); the window manager keeps them mapped,
# bare, where they were, and the supervisor's next frames client frames
# them again. xev prints the events it receives: the pointer reaches the
# client bare and framed.
x11f_before="$(jq -c '[.windows[] | .id]' "$CSTATE")"
DISPLAY="$X11F_DISPLAY" xev -geometry 300x200 >"$ARTIFACTS/x11-frame-xev.log" 2>&1 &
x11f_xev_pid=$!
x11f_xev="$(x11f_new_id "$x11f_before" "recovery probe mapped")" ||
    fail G-X11-FRAME-RECOVERY "the recovery probe never mapped"
cstate ".focused == $x11f_xev and all(.windows[] | select(.id == $x11f_xev or .id == $x11f_other); .x11_framed and .x11_frame_extents[2] > 0)" "both framed" ||
    fail G-X11-FRAME-RECOVERY "the two X11 windows were not framed before the frames client died"
x11f_xev_client="$(x11f_win "$x11f_xev" .x11_window_id)"
x11f_xev_rect="$(x11f_win "$x11f_xev" '.rect | map(tostring) | join(",")')"
x11f_other_rect="$(x11f_win "$x11f_other" '.rect | map(tostring) | join(",")')"
x11f_top="$(x11f_win "$x11f_xev" '.x11_frame_extents[2]')"
x11f_extents="$(x11f_win "$x11f_xev" '.x11_frame_extents | map(tostring) | join(",")')"
read -r x11f_x x11f_y x11f_w x11f_h <<EOF
$(x11f_win "$x11f_xev" '.rect | map(tostring) | join(" ")')
EOF
# A point of the client both framed and bare (the window keeps its
# origin and loses the title bar's height).
x11f_click_x=$((x11f_x + x11f_w / 2)) x11f_click_y=$((x11f_y + x11f_top + (x11f_h - 2 * x11f_top) / 2))
xdotool mousemove --window "$WID" "$x11f_click_x" "$x11f_click_y"
sleep 0.5
x11f_presses() { grep -c '^ButtonPress event' "$ARTIFACTS/x11-frame-xev.log" || true; }
# shellcheck disable=SC2329 # run by x11f_until
x11f_pressed() { [ "$(x11f_presses)" -gt "$1" ]; }
DISPLAY="$X11F_DISPLAY" xprop -spy -id "$x11f_xev_client" _NET_FRAME_EXTENTS >"$ARTIFACTS/x11-frame-extents-spy.log" 2>&1 &
x11f_spy_pid=$!
sleep 0.5
x11f_recovery_mark="$(wc -c <"$LOG")"
# The supervisor's next frames client stays held until the bare windows
# are read and clicked: nothing frames them before that.
: >"$X11F_HOLD"
x11f_held="$(date +%s)"
kill -KILL "$x11f_frames_pid"
# The frame's X11 window carried the Wayland surface and took it along:
# each window has none until Xwayland made one for its bare wrapper (a
# few frames; the compositor reports it as surface_rect), and a press
# has nowhere to go before that. The click below is made once, on a
# window seen bare with its surface.
x11f_bare=""
x11f_bare_end=$(($(date +%s) + 10))
while [ "$(date +%s)" -le "$x11f_bare_end" ]; do
    if snapshot_state "$CSTATE" "$ARTIFACTS/x11-frame-bare.json" 2>/dev/null &&
        jq -e "[.windows[] | select(.id == $x11f_xev or .id == $x11f_other)] | length == 2 and all(.[]; .x11_framed == false and .surface_rect != null)" "$ARTIFACTS/x11-frame-bare.json" >/dev/null 2>&1; then
        x11f_bare=1
        break
    fi
    sleep 0.05
done
[ -n "$x11f_bare" ] || fail G-X11-FRAME-RECOVERY "the windows were never seen bare, each with its surface again, after the frames client was killed"
x11f_count="$(x11f_presses)"
xdotool click 1
scrot -o "$ARTIFACTS/20-x11-frame-bare.png" >/dev/null
jq -e ".windows[] | select(.id == $x11f_xev) | .rect == [$x11f_x, $x11f_y, $x11f_w, $x11f_h - $x11f_top] and .x11_frame_extents == [0, 0, 0, 0] and .x11_buffer_rect == .rect" "$ARTIFACTS/x11-frame-bare.json" >/dev/null ||
    fail G-X11-FRAME-RECOVERY "the bare window did not keep its origin and client size: $(jq -c ".windows[] | select(.id == $x11f_xev)" "$ARTIFACTS/x11-frame-bare.json")"
x11f_until 5 x11f_pressed "$x11f_count" ||
    fail G-X11-FRAME-RECOVERY "a click on the window after its frame went never reached the client"
# The press went to a bare window: both still are.
jq -e "[.windows[] | select(.id == $x11f_xev or .id == $x11f_other)] | length == 2 and all(.[]; .x11_framed == false)" "$CSTATE" >/dev/null ||
    fail G-X11-FRAME-RECOVERY "the windows did not stay bare while the next frames client was held: $(jq -c "[.windows[] | select(.id == $x11f_xev or .id == $x11f_other) | {id, x11_framed}]" "$CSTATE")"
# The hold ends with the press. It cannot last: the window manager
# offers its bare windows to a frames client for ten seconds from the
# supervisor's start of it (OFFER_WINDOW_MS), which was the launcher's.
rm -f "$X11F_HOLD"
x11f_held=$(($(date +%s) - x11f_held))
# The supervisor's next frames client, and the same windows framed again
# at the same rectangles.
# shellcheck disable=SC2329 # run by x11f_until
x11f_restarted() {
    x11f_new_frames_pid="$(pgrep -P "$COMPOSITOR_PID" -x tuna-x11-frames || true)"
    [ -n "$x11f_new_frames_pid" ] && [ "$x11f_new_frames_pid" != "$x11f_frames_pid" ]
}
x11f_until 15 x11f_restarted || fail G-X11-FRAME-RECOVERY "the frames client was not restarted"
cstate "[.windows[] | select(.id == $x11f_xev or .id == $x11f_other)] | length == 2 and all(.[]; .x11_framed and .x11_frame_extents[2] > 0)" "framed again" 15 ||
    fail G-X11-FRAME-RECOVERY "the windows were not framed again by the restarted frames client (its start was held for up to $x11f_held s of the 10 s it is offered windows)"
cstate "(.windows[] | select(.id == $x11f_xev) | .rect == [$x11f_xev_rect]) and (.windows[] | select(.id == $x11f_other) | .rect == [$x11f_other_rect])" "same rectangles" 5 ||
    fail G-X11-FRAME-RECOVERY "the reframed windows did not come back to their rectangles"
x11f_frame="$(x11f_parent "$x11f_xev_client")"
[ "$(x11f_frame_for "$x11f_frame")" = "$x11f_xev_client" ] ||
    fail G-X11-FRAME-RECOVERY "the client's new parent does not name it in _MUTTER_FRAME_FOR"
x11f xprop -id "$x11f_frame" _NET_WM_PID | grep -q " = $x11f_new_frames_pid\$" ||
    fail G-X11-FRAME-RECOVERY "the new frame is not the restarted frames client's"
x11f_until 5 x11f_placed "$x11f_xev_client" "$x11f_xev" client ||
    fail G-X11-FRAME-RECOVERY "the reframed client is at '$(x11f_geometry "$x11f_xev_client")', not under its title bar"
# The client saw its borders go and come back; it was never withdrawn.
# shellcheck disable=SC2329 # run by x11f_until
x11f_spied() {
    grep -n '_NET_FRAME_EXTENTS(CARDINAL) = ' "$ARTIFACTS/x11-frame-extents-spy.log" | tr -d ' ' |
        awk -F= -v want="$x11f_extents" '
            $2 == "0,0,0,0" && !bare { bare = NR }
            bare && NR > bare && $2 == want { again = 1 }
            END { exit !(bare && again) }'
}
x11f_until 5 x11f_spied ||
    fail G-X11-FRAME-RECOVERY "_NET_FRAME_EXTENTS did not go to 0,0,0,0 and back to $x11f_extents: $(tr '\n' ' ' <"$ARTIFACTS/x11-frame-extents-spy.log")"
kill "$x11f_spy_pid" 2>/dev/null || true
if tail -c +"$((x11f_recovery_mark + 1))" "$LOG" | grep -Eq "tuna-compositor: window ($x11f_xev|$x11f_other) unmapped"; then
    fail G-X11-FRAME-RECOVERY "a window was unmapped when the frames client died"
fi
x11f_a11y "$ARTIFACTS/a11y-x11-frame-recovered.json" 'frame("Event Tester") | buttons | map(.name) == ["Close"]' ||
    fail G-X11-FRAME-RECOVERY "the restarted frames client shows no header bar for the window"
sleep 0.5
x11f_count="$(x11f_presses)"
xdotool mousemove --window "$WID" "$x11f_click_x" "$x11f_click_y" click 1
x11f_until 5 x11f_pressed "$x11f_count" ||
    fail G-X11-FRAME-RECOVERY "a click on the reframed window never reached the client"
scrot -o "$ARTIFACTS/20-x11-frame-recovered.png" >/dev/null
pass G-X11-FRAME-RECOVERY "killing tuna-x11-frames leaves X11 windows mapped bare where they were and taking the pointer; the restarted client frames them again"

# G-SCROLL-X11: a framed X11 window in the scroll-mode strip is a column
# that, like a native one, is told nothing about its edges (#1497): the
# window manager keeps _GTK_EDGE_CONSTRAINTS on the frame at 170 (Mutter's
# update_gtk_edge_constraints: per edge from the top, a tiled bit then a
# resizable bit; 170 is every edge free), so GTK keeps the frame's rounded
# corners and shadow, and PaperWM's selection shows in the gap around the
# column (compared with focus-indicator 'none' in the same settled frame).
x11f_edges() {
    x11f xprop -id "$1" _GTK_EDGE_CONSTRAINTS 2>/dev/null | sed -n 's/^_GTK_EDGE_CONSTRAINTS(CARDINAL) = //p'
}
# Wait up to 5 s for frame $1's _GTK_EDGE_CONSTRAINTS to be $2.
x11f_wait_edges() {
    x11f_edges_end=$(($(date +%s) + 5))
    until [ "$(x11f_edges "$1")" = "$2" ]; do
        [ "$(date +%s)" -lt "$x11f_edges_end" ] || return 1
        sleep 0.2
    done
}
# |a - b|.
x11f_abs() { if [ "$1" -gt "$2" ]; then echo $(($1 - $2)); else echo $(($2 - $1)); fi; }
# Summed |RGB| difference of pixel $3,$4 between PNGs $1 and $2.
x11f_delta() {
    read -r x11f_r1 x11f_g1 x11f_b1 x11f_r2 x11f_g2 x11f_b2 <<PIXELS
$(px "$1" "$3" "$4") $(px "$2" "$3" "$4")
PIXELS
    echo $(($(x11f_abs "${x11f_r1:-0}" "${x11f_r2:-0}") + $(x11f_abs "${x11f_g1:-0}" "${x11f_g2:-0}") + $(x11f_abs "${x11f_b1:-0}" "${x11f_b2:-0}")))
}
# Whether PaperWM's selection shows 5 px left of and above the focused
# column; x11f_ring_px holds the deltas read.
x11f_wait_ring() {
    # Set before any early return, so the failure names what stopped it
    # rather than `set -u` aborting the proof on an unset variable.
    x11f_ring_px="not read: the indicator never settled"
    x11f_ring_png="$ARTIFACTS/24j-scroll-x11.png"
    x11f_none_png="$ARTIFACTS/24j-scroll-x11-none.png"
    read -r x11f_rx x11f_ry x11f_rw x11f_rh <<RECT
$(jq -r '.focused_rect | map(tostring) | join(" ")' "$CSTATE")
RECT
    cstate '.focus_indicator == "paperwm" and .selection_rect == .focused_rect' "X11 selection" 5 || return 1
    sleep 0.5
    scrot -o "$x11f_ring_png" >/dev/null
    tuna_gsettings_set org.tuna.shell.strip focus-indicator none
    cstate '.focus_indicator == "none"' "X11 no indicator" 5 || return 1
    sleep 0.5
    scrot -o "$x11f_none_png" >/dev/null
    tuna_gsettings_set org.tuna.shell.strip focus-indicator paperwm
    cstate '.focus_indicator == "paperwm"' "X11 selection back" 5 || return 1
    x11f_left="$(x11f_delta "$x11f_ring_png" "$x11f_none_png" $((x11f_rx - 5)) $((x11f_ry + x11f_rh / 2)))"
    x11f_top="$(x11f_delta "$x11f_ring_png" "$x11f_none_png" $((x11f_rx + x11f_rw / 2)) $((x11f_ry - 5)))"
    x11f_ring_px="left $x11f_left, top $x11f_top"
    [ "$x11f_left" -ge 24 ] && [ "$x11f_top" -ge 24 ]
}
cstate ".focused == $x11f_xev" "recovery probe focused" 5 ||
    fail G-SCROLL-X11 "the clicked X11 window is not focused"
x11f_wait_edges "$x11f_frame" 170 ||
    fail G-SCROLL-X11 "a floating window's frame has _GTK_EDGE_CONSTRAINTS '$(x11f_edges "$x11f_frame")', not 170 (every edge free and resizable)"
xdotool key super+shift+t
cstate ".session_mode == \"scroll\" and .focused == $x11f_xev and ((.strip_view - .strip_offset) | fabs) < 0.1
    and (.focused_rect as \$f | .windows[] | select(.id == $x11f_xev) | .x11_framed and .rect == \$f)" "X11 column settled" 10 ||
    fail G-SCROLL-X11 "Super+Shift+T did not make the framed X11 window the focused, settled column: $(jq -c '{session_mode, focused, focused_rect}' "$CSTATE")"
x11f_wait_edges "$x11f_frame" 170 ||
    fail G-SCROLL-X11 "the column's frame has _GTK_EDGE_CONSTRAINTS '$(x11f_edges "$x11f_frame")', not 170 (every edge free, as floating)"
# The pointer, left where the recovery click was, may now sit in the gap
# beside the moved column: rest it inside the column while the selection
# is read.
xdotool mousemove --window "$WID" \
    "$(jq -r '.focused_rect | .[0] + .[2] / 2 | floor' "$CSTATE")" \
    "$(jq -r '.focused_rect | .[1] + .[3] / 2 | floor' "$CSTATE")"
x11f_wait_ring ||
    fail G-SCROLL-X11 "no PaperWM selection around the framed X11 column (deltas $x11f_ring_px)"
# Windowed fullscreen (#2029) reaches an X11 column as _NET_WM_STATE, on
# the frame as well, without moving it.
x11f_column="$(jq -c .focused_rect "$CSTATE")"
xdotool key super+ctrl+shift+f
x11f_until 5 x11f_state_has "$x11f_frame" _NET_WM_STATE_FULLSCREEN ||
    fail G-SCROLL-X11 "Super+Ctrl+Shift+F did not mark the X11 column _NET_WM_STATE_FULLSCREEN"
cstate ".focused_windowed_fullscreen and .focused_rect == $x11f_column" "X11 windowed fullscreen" 5 ||
    fail G-SCROLL-X11 "windowed fullscreen moved the X11 column from $x11f_column to $(jq -c .focused_rect "$CSTATE")"
xdotool key super+ctrl+shift+f
x11f_until 5 x11f_state_lacks "$x11f_frame" _NET_WM_STATE_FULLSCREEN ||
    fail G-SCROLL-X11 "a second Super+Ctrl+Shift+F left the X11 column _NET_WM_STATE_FULLSCREEN"
cstate "(.focused_windowed_fullscreen | not) and .focused == $x11f_xev and .focused_rect == $x11f_column" "X11 windowed fullscreen off" 5 ||
    fail G-SCROLL-X11 "leaving windowed fullscreen did not keep the X11 column at $x11f_column: $(jq -c '{focused_windowed_fullscreen, focused, focused_rect}' "$CSTATE")"
xdotool key super+shift+t
cstate ".session_mode == \"gnome\" and (.windows[] | select(.id == $x11f_xev) | .rect == [$x11f_xev_rect])" "X11 window floating again" 10 ||
    fail G-SCROLL-X11 "Super+Shift+T did not return the X11 window to its floating rectangle"
# Back where the recovery click left it, for the gates after these.
xdotool mousemove --window "$WID" "$x11f_click_x" "$x11f_click_y"
x11f_wait_edges "$x11f_frame" 170 ||
    fail G-SCROLL-X11 "the floating window's frame kept _GTK_EDGE_CONSTRAINTS '$(x11f_edges "$x11f_frame")'"
pass G-SCROLL-X11 "a framed X11 window in the strip keeps every edge free (_GTK_EDGE_CONSTRAINTS 170 on its frame, rounded with its shadow) and PaperWM's selection shows around it; Super+Ctrl+Shift+F marks it _NET_WM_STATE_FULLSCREEN and back in place; floating again it is 170"

# Leave the session as it was found.
kill "$x11f_xev_pid" "$x11f_other_pid" 2>/dev/null || true
cstate "all(.windows[]; .id != $x11f_xev and .id != $x11f_other)" "probes closed" 10 ||
    fail G-X11-FRAME-RECOVERY "the probes stayed after their clients exited"
tuna_gsettings_set org.gnome.desktop.wm.preferences button-layout "$x11f_layout"
kill "$GSD_XSETTINGS_PID" 2>/dev/null || true
wait "$GSD_XSETTINGS_PID" 2>/dev/null || true
GSD_XSETTINGS_PID=""
x11f_errors="$(x11f_log_errors "$x11f_mark")"
[ -z "$x11f_errors" ] || fail G-X11-FRAME "the frames client logged a failure: $x11f_errors"
}
