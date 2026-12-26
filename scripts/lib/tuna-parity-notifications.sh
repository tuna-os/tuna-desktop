# shellcheck shell=sh
# The --notifications-only path of scripts/tuna-parity-capture (P-NT-03,
# #3278): the states of tests/gnome-reference/notifications.js, in its order,
# from the same two apps and settings keys.
#
# Sourced, after tuna-settings.sh and tuna-parity-close-dialog.sh, whose
# failure report it uses. The caller sets ROOT, OUT, WORK, PY, WID, PIDS,
# TUNA_COMPOSITOR_STATE and park(), and runs it on a private session.
# For each state writes OUT/<state>.png and OUT/<state>.json: the banner
# layer's rectangle (null on the lock screen) and the shell's accessible tree,
# whose bounds are relative to that layer. No frame is kept unless the state
# holds before and after it.
# Tested by scripts/lib/tuna-notifications-capture-tests.py with a fake session.

NOTIFY_SCHEMA=org.gnome.desktop.notifications
# Bounds in seconds: one state's wait, and the banner's slide in.
NOTIFY_WAIT="${NOTIFY_WAIT:-30}"
NOTIFY_SETTLE="${NOTIFY_SETTLE:-1.5}"
NOTIFY_SENT=0
NOTIFY_CLIENTS=""
# Over the accessible tree: what shows.
# shellcheck disable=SC2016 # jq variables
NOTIFY_JQ='def shows($t): any(.[]; .showing and (((.name // "") + " " + (.description // "")) | contains($t)));
def named($n): any(.[]; .showing and .name == $n);'

notify_app_schema() {
    printf '%s.application:/org/gnome/desktop/notifications/application/tuna-capture-%s/' "$NOTIFY_SCHEMA" "$1"
}

notify_holds() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$WORK/notify-a11y.json" 10 >/dev/null 2>&1 &&
        jq -e "$NOTIFY_JQ $1" "$WORK/notify-a11y.json" >/dev/null 2>&1
}

# notify_wait <jq filter> <what>
notify_wait() {
    CLOSE_DIALOG_STEP="waiting: $2"
    notify_end=$(($(date +%s) + NOTIFY_WAIT))
    while ! notify_holds "$1"; do
        [ "$(date +%s)" -lt "$notify_end" ] ||
            close_dialog_fail "$2 (client: $(tail -n 3 "$OUT/notify-client.log" | tr '\n' ' '))"
        sleep 0.3
    done
}

# The banner layer's rectangle, or null.
notify_layer() {
    jq -c '[.layers[]? | select(.namespace == "tuna-shell-banners") | .rect][0]' "$TUNA_COMPOSITOR_STATE"
}

# notify_send mail|chat normal|critical: the client stays on the bus and
# prints the notification's id.
notify_send() {
    NOTIFY_SENT=$((NOTIFY_SENT + 1))
    notify_id="$WORK/notify-$NOTIFY_SENT.id"
    : >"$notify_id"
    "$PY" "$ROOT/scripts/lib/tuna-notify-capture-client.py" send "$1" "$2" \
        >"$notify_id" 2>>"$OUT/notify-client.log" &
    PIDS="$PIDS $!"
    NOTIFY_CLIENTS="$NOTIFY_CLIENTS $!:$notify_id"
}

# GNOME drops a notification with its sender; Tuna Desktop keeps it, so close
# each before its sender goes.
notify_quit() {
    for notify_client in $NOTIFY_CLIENTS; do
        notify_id="$(cat "${notify_client#*:}")"
        [ -n "$notify_id" ] || close_dialog_fail "a notification client reported no id"
        gdbus call --session --dest org.freedesktop.Notifications \
            --object-path /org/freedesktop/Notifications \
            --method org.freedesktop.Notifications.CloseNotification "$notify_id" >/dev/null ||
            close_dialog_fail "CloseNotification $notify_id failed"
        kill "${notify_client%%:*}" 2>/dev/null || true
    done
    NOTIFY_CLIENTS=""
}

# Whether the frame's surface is still the one the state is about.
# notify_surface banner|lock
notify_surface() {
    case "$1" in
        banner) [ "$(notify_layer)" != null ] ;;
        lock) jq -e .locked "$TUNA_COMPOSITOR_STATE" >/dev/null ;;
    esac
}

# notify_frame <state> <jq filter> <what> banner|lock
notify_frame() {
    notify_wait "$2" "$3"
    sleep "$NOTIFY_SETTLE"
    notify_wait "$2" "$3"
    CLOSE_DIALOG_STEP="taking $1"
    scrot -o "$OUT/$1.png" >/dev/null
    notify_rect=null
    [ "$4" = lock ] || notify_rect="$(notify_layer)"
    if ! notify_holds "$2" || ! notify_surface "$4"; then
        rm -f "${OUT:?}/${1:?}.png"
        close_dialog_fail "$3: the state did not hold while $1 was taken"
    fi
    jq -n --argjson layer "$notify_rect" --slurpfile nodes "$WORK/notify-a11y.json" \
        '{banner_layer: $layer, nodes: $nodes[0]}' >"$OUT/$1.json"
    echo "tuna-parity-capture: $1"
}

# notify_banner <state> <app> <urgency> <expanded: true|false> <what>
notify_banner() {
    notify_send "$2" "$3"
    notify_banner_end=$(($(date +%s) + NOTIFY_WAIT))
    while ! notify_surface banner; do
        [ "$(date +%s)" -lt "$notify_banner_end" ] || close_dialog_fail "no $2 $3 banner"
        sleep 0.3
    done
    notify_frame "$1" "shows(\"$2 $3 summary\") and (named(\"Reply\") == $4)" "$5" banner
    notify_quit
    notify_wait "shows(\"$2 $3 summary\") | not" "the $2 $3 banner did not leave"
}

# shellcheck disable=SC2034 # CLOSE_DIALOG_STEP is read by the sourced failure report
notify_capture() {
    # An earlier run's files would pass for this one's.
    rm -f "${OUT:?}"/2[67]*-notify-*.png "${OUT:?}"/2[67]*-notify-*.json
    : >"$OUT/notify-client.log"
    close_dialog_close_overview
    park
    close_dialog_check_welcome
    tuna_gsettings_set "$NOTIFY_SCHEMA" show-banners true
    tuna_gsettings_set "$NOTIFY_SCHEMA" show-in-lock-screen true
    tuna_gsettings_set "$(notify_app_schema chat)" force-expanded true

    notify_banner 26-notify-collapsed mail normal false "the collapsed mail banner"
    notify_banner 26b-notify-force-expanded chat normal true "the force-expanded chat banner"
    notify_banner 26c-notify-critical mail critical true "the expanded critical mail banner"

    CLOSE_DIALOG_STEP="locking the screen"
    xdotool key super+l
    close_dialog_poll "$NOTIFY_WAIT" '.locked' || close_dialog_fail "Super+L did not lock"
    sleep "$NOTIFY_SETTLE"
    # One at a time: the lock screen lists them in arrival order.
    notify_send mail normal
    notify_wait 'named("Tuna Capture Mail")' "the mail normal notification was not listed"
    notify_send mail critical
    notify_wait 'named("2")' "the mail critical notification was not counted"
    notify_send chat normal
    notify_frame 27-notify-lock \
        'named("Tuna Capture Mail") and named("Tuna Capture Chat") and named("2") and (shows("summary") or shows("body:") | not)' \
        "the lock screen does not name both apps without details" lock

    tuna_gsettings_set "$(notify_app_schema mail)" details-in-lock-screen true
    tuna_gsettings_set "$(notify_app_schema chat)" details-in-lock-screen true
    notify_frame 27b-notify-lock-details \
        'shows("mail normal summary") and shows("mail critical summary") and shows("chat normal summary")' \
        "details on did not show both apps' notifications" lock

    tuna_gsettings_set "$(notify_app_schema chat)" show-in-lock-screen false
    notify_frame 27c-notify-lock-excluded \
        'shows("mail normal summary") and shows("mail critical summary") and (shows("Tuna Capture Chat") or shows("chat normal") | not)' \
        "the excluded app stayed on the lock screen" lock
    notify_quit
}
