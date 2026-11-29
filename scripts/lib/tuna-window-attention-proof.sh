#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --window-attention-only
# run (#1185, parity row P-WM-13). Requires that harness's private bus, GTK
# shell and helpers (pass, fail, cstate, showing, $PY, $ROOT, $ARTIFACTS,
# $CSTATE, $WID, $WIDTH, $SOCKET_NAME, $XDG_DATA_HOME).
#
#   G-WINDOW-ATTENTION  a real GTK window presenting itself while another
#                       app has focus (gtk_window_present: GTK mints an
#                       xdg-activation token with no focused surface, as
#                       Calendar does once g_application_activate has
#                       dropped the launcher's token) does not take focus;
#                       mutter's token_can_activate refuses it and the
#                       window demands attention, and gnome-shell's
#                       windowAttentionHandler.js posts the app's
#                       notification, "“<window title>” is ready".
#                       Activating the notification focuses the window and
#                       withdraws it; focusing the window directly (a
#                       click on it) withdraws it too.

WA_APP=org.tuna.AttentionProof
WA_NAME="Attention Proof"
WA_TITLE="Attention Window"
# gnome-shell's _('“%s” is ready'), its quotes as UTF-8 octets.
WA_BODY="$(printf '\342\200\234%s\342\200\235 is ready' "$WA_TITLE")"
WA_REQUESTS="$ARTIFACTS/window-attention-requests.json"
WA_GENERATION=0

# wa_window TITLE APP_ID [REQUESTS]: a real libadwaita window, started as
# a launcher with no activation token would start it.
wa_window() {
    env -u XDG_ACTIVATION_TOKEN -u DESKTOP_STARTUP_ID \
        WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_APP_ID="$2" TUNA_TEST_REQUESTS="${3:-}" \
        "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "$1" >>"$ARTIFACTS/window-attention-apps.log" 2>&1 &
    WA_LAST_PID=$!
    cstate ".focused_app_id == \"$2\"" "$1 mapped and focused" 20 ||
        fail G-WINDOW-ATTENTION "$1 did not map with focus"
}

# The attention window presents itself (gtk_window_present).
wa_present() {
    WA_GENERATION=$((WA_GENERATION + 1))
    printf '{"generation": %d, "request": "present"}\n' "$WA_GENERATION" >"$WA_REQUESTS.tmp"
    mv "$WA_REQUESTS.tmp" "$WA_REQUESTS"
    wa_end=$(($(date +%s) + 10))
    until [ "$(cat "$WA_REQUESTS.ack" 2>/dev/null)" = "$WA_GENERATION" ]; do
        [ "$(date +%s)" -le "$wa_end" ] || fail G-WINDOW-ATTENTION "the window never presented itself"
        sleep 0.2
    done
}

wa_flag() {
    cstate "[.windows[] | select(.app_id == \"$WA_APP\") | .demands_attention] == [$1]" "$2" 10
}

wa_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-attention-$1.json" 20 ||
        fail G-WINDOW-ATTENTION "accessibility dump failed ($1)"
}

# wa_listed NAME: the date menu's notification list shows the
# notification (Escape closes the menu again).
wa_listed() {
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
    sleep 1.5
    wa_dump "list-$1"
    showing "$ARTIFACTS/a11y-window-attention-list-$1.json" "$WA_BODY"
    wa_listed_status=$?
    xdotool key Escape
    sleep 1
    return $wa_listed_status
}

window_attention_proof() {
    mkdir -p "$XDG_DATA_HOME/applications"
    printf '[Desktop Entry]\nName=%s\nIcon=preferences-system-notifications\nExec=true\nType=Application\n' \
        "$WA_NAME" >"$XDG_DATA_HOME/applications/$WA_APP.desktop"
    sleep 1.5
    wa_window "$WA_TITLE" "$WA_APP" "$WA_REQUESTS"
    WA_PID=$WA_LAST_PID
    wa_window "Front Window" tuna-attention-front
    WA_FRONT_PID=$WA_LAST_PID

    # Refused: focus stays, the window behind demands attention, and the
    # banner names the app and the window.
    wa_present
    wa_flag true "the presenting window demands attention" ||
        fail G-WINDOW-ATTENTION "presenting without focus did not demand attention"
    cstate '.focused_app_id == "tuna-attention-front"' "focus kept" 2 ||
        fail G-WINDOW-ATTENTION "a window without the right to focus took it"
    sleep 1
    wa_dump banner
    showing "$ARTIFACTS/a11y-window-attention-banner.json" "$WA_BODY" ||
        fail G-WINDOW-ATTENTION "no \"$WA_BODY\" banner"
    showing "$ARTIFACTS/a11y-window-attention-banner.json" "$WA_NAME" ||
        fail G-WINDOW-ATTENTION "the banner is not titled with the app's name"
    scrot "$ARTIFACTS/window-attention.png" >/dev/null

    # Activating it focuses the window, which withdraws it.
    wa_at="$(jq -r --arg n "$WA_BODY" '[.[] | select(.name == $n and .showing and .bounds != null)][0] | "\(.bounds[0] + .bounds[2] / 2 | floor) \(.bounds[1] + .bounds[3] / 2 | floor)"' \
        "$ARTIFACTS/a11y-window-attention-banner.json")"
    wa_layer="$(jq -r '.layers[] | select(.namespace == "tuna-shell-banners") | "\(.rect[0]) \(.rect[1])"' "$CSTATE")"
    read -r wa_x wa_y wa_lx wa_ly <<EOF
$wa_at $wa_layer
EOF
    [ -n "$wa_ly" ] && [ "$wa_x" != null ] ||
        fail G-WINDOW-ATTENTION "the banner has no place on screen ($wa_at / $wa_layer)"
    xdotool mousemove --window "$WID" $((wa_x + wa_lx)) $((wa_y + wa_ly)) click 1
    cstate ".focused_app_id == \"$WA_APP\"" "the notification focused the window" 10 ||
        fail G-WINDOW-ATTENTION "activating the notification did not focus the window"
    wa_flag false "focus cleared the flag" ||
        fail G-WINDOW-ATTENTION "the window still demands attention with focus"
    if wa_listed activated; then
        fail G-WINDOW-ATTENTION "the notification stayed after it focused the window"
    fi

    # Again behind a new front window; a click on the window itself
    # focuses it, which withdraws the notification as well.
    kill "$WA_FRONT_PID"
    wait "$WA_FRONT_PID" 2>/dev/null || true
    wa_window "Front Window" tuna-attention-front
    WA_FRONT_PID=$WA_LAST_PID
    wa_present
    wa_flag true "the window demands attention again" ||
        fail G-WINDOW-ATTENTION "presenting without focus a second time did not demand attention"
    wa_listed again || fail G-WINDOW-ATTENTION "the date menu does not list \"$WA_BODY\""
    # A point of the window the front one does not cover, below the bar.
    wa_point="$(jq -r --arg app "$WA_APP" '
        ([.windows[] | select(.app_id == $app)][0].rect) as $b
        | ([.windows[] | select(.app_id == "tuna-attention-front")][0].rect) as $f
        | [[$b[0] + 40, $b[1] + 20], [$b[0] + $b[2] - 40, $b[1] + 20],
           [$b[0] + 40, $b[1] + $b[3] - 20], [$b[0] + $b[2] - 40, $b[1] + $b[3] - 20]]
        | map(select(.[1] > 40 and ((.[0] >= $f[0] and .[0] < $f[0] + $f[2] and .[1] >= $f[1] and .[1] < $f[1] + $f[3]) | not)))
        | first | select(. != null) | "\(.[0]) \(.[1])"' "$CSTATE")"
    [ -n "$wa_point" ] || fail G-WINDOW-ATTENTION "the front window covers the whole attention window"
    read -r wa_x wa_y <<EOF
$wa_point
EOF
    xdotool mousemove --window "$WID" "$wa_x" "$wa_y" click 1
    cstate ".focused_app_id == \"$WA_APP\"" "a click focused the window" 10 ||
        fail G-WINDOW-ATTENTION "a click on the window did not focus it"
    wa_flag false "focus cleared the flag again" ||
        fail G-WINDOW-ATTENTION "the clicked window still demands attention"
    if wa_listed clicked; then
        fail G-WINDOW-ATTENTION "the notification stayed after the window was focused directly"
    fi

    kill "$WA_FRONT_PID" "$WA_PID"
    wait "$WA_FRONT_PID" "$WA_PID" 2>/dev/null || true
    pass G-WINDOW-ATTENTION "a GTK window presenting itself without focus keeps focus where it was, demands attention, and gets \"$WA_BODY\" under \"$WA_NAME\"; activating it focuses the window and focusing the window, through it or directly, withdraws it"
}
