#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --gtk-notifications-only
# run (#1531, parity row P-NT-06). Requires that harness's private bus, GTK
# shell and helpers (pass, fail, cstate, showing, portal_start, $PY, $ROOT,
# $ARTIFACTS, $CSTATE, $WID, $SOCKET_NAME, $XDG_DATA_HOME, $XDG_CONFIG_HOME).
#
# GNOME Shell 51's GtkNotificationDaemon (js/ui/notificationDaemon.js):
#
#   G-GTK-NOTIFY-OWNER   the shell owns org.gtk.Notifications; without it
#                        xdg-desktop-portal-gnome 51 logs "proxy is for the
#                        well-known name org.gtk.Notifications without an
#                        owner" and every portal notification is lost.
#   G-GTK-NOTIFY-INVALID AddNotification for an app id with no .desktop file
#                        fails with org.gtk.Notifications.Error.InvalidApp.
#   G-GTK-NOTIFY-GAPP    a host GApplication's g_application_send_notification
#                        (GLib's backend for an owned org.gtk.Notifications)
#                        shows a banner under the app's .desktop name; a real
#                        pointer click on it activates the default action,
#                        app.open(42), through the app's
#                        org.freedesktop.Application with an activation token.
#   G-GTK-NOTIFY-PORTAL  a sandboxed app (bubblewrap with /.flatpak-info, as
#                        Flatpak runs it) sends through the installed
#                        xdg-desktop-portal Notification portal, whose GTK
#                        backend forwards app.-only notifications to
#                        org.gtk.Notifications; the banner shows, a real
#                        pointer click on its Reply button reaches the app as
#                        app.reply("thread-7") with an activation token.
#   G-GTK-NOTIFY-INVOKED what xdg-desktop-portal-gnome 51 forwards: a button
#                        naming no app. action is reported as ActionInvoked
#                        (app id, id, action, [target], activation-token), the
#                        backend's cue to emit the portal's ActionInvoked; and
#                        RemoveNotification takes a notification away.
#   G-GTK-NOTIFY-REPLY   a button with the purpose im.reply-with-text (#1981,
#                        P-EX-18, beyond GNOME) opens the banner's reply
#                        field; the text typed there is reported as
#                        ActionInvoked with [target, platform data, text], the
#                        portal's documented order. The client calls
#                        org.gtk.Notifications itself: xdg-desktop-portal
#                        drops the purpose with a stock backend, such as the
#                        one in the Ubuntu proof image.
#   G-GTK-NOTIFY-NO-OWNER-OPEN
#                        an app. action whose app owns no bus name and has no
#                        .service file fails with ServiceUnknown and falls back
#                        to opening the app without replaying arguments (#1855).

GN_GAPP=org.tuna.GtkNotifyProof
GN_PORTAL=org.tuna.PortalNotifyProof
GN_51=org.tuna.Portal51NotifyProof
GN_NO_OWNER=org.tuna.NoOwnerNotifyProof

gn_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-gtk-notify-$1.json" 20 ||
        fail "$2" "accessibility dump failed ($1)"
}

# gn_wait_banner GATE TAG TITLE: dump until a banner titled TITLE shows.
gn_wait_banner() {
    gn_end=$(($(date +%s) + 15))
    until gn_dump "$2" "$1" && showing "$ARTIFACTS/a11y-gtk-notify-$2.json" "$3"; do
        [ "$(date +%s)" -le "$gn_end" ] || fail "$1" "no banner titled \"$3\""
        sleep 0.5
    done
    # Let the 200 ms drop-in finish so coordinates and hover state settle.
    sleep 0.3
    gn_dump "$2" "$1"
    showing "$ARTIFACTS/a11y-gtk-notify-$2.json" "$3" || fail "$1" "no banner titled \"$3\""
}

# gn_point TAG NAME [ROLE]: screen coordinates of the showing node NAME in
# dump TAG, from its window-relative bounds and the banner layer's origin.
gn_point() {
    gn_at="$(jq -r --arg n "$2" --arg r "${3:-}" '[.[] | select(.name == $n and .showing and .bounds != null and ($r == "" or .role == $r))][0]
        | select(. != null) | "\(.bounds[0] + .bounds[2] / 2 | floor) \(.bounds[1] + .bounds[3] / 2 | floor)"' \
        "$ARTIFACTS/a11y-gtk-notify-$1.json")"
    gn_layer="$(jq -r '.layers[] | select(.namespace == "tuna-shell-banners") | "\(.rect[0]) \(.rect[1])"' "$CSTATE")"
    [ -n "$gn_at" ] && [ -n "$gn_layer" ] || return 1
    read -r gn_x gn_y gn_lx gn_ly <<EOF
$gn_at $gn_layer
EOF
    echo "$((gn_x + gn_lx)) $((gn_y + gn_ly))"
}

# gn_record_has GATE FILE JQ WHAT: wait for a RECORD line matching JQ.
gn_record_has() {
    gn_end=$(($(date +%s) + 10))
    until [ -s "$2" ] && jq -se "any(.[]; $3)" "$2" >/dev/null 2>&1; do
        [ "$(date +%s)" -le "$gn_end" ] || fail "$1" "$4: $(cat "$2" 2>/dev/null | tr '\n' ' ')"
        sleep 0.3
    done
}

# gn_expand GATE TAG TITLE BUTTON: put the pointer on the banner TITLE
# (dump TAG), which expands it as GNOME's hover does; when it arrived
# under the pointer mid-drop and stays collapsed, press its Expand button.
# Leaves dump TAG-expanded showing BUTTON.
gn_expand() {
    gn_at="$(gn_point "$2" "$3")" || fail "$1" "the banner has no place on screen"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }"
    sleep 1
    gn_dump "$2-expanded" "$1"
    if ! gn_point "$2-expanded" "$4" >/dev/null; then
        gn_at="$(gn_point "$2-expanded" Expand "push button")" || fail "$1" "the banner has no Expand button"
        xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
        sleep 1
        gn_dump "$2-expanded" "$1"
    fi
    gn_point "$2-expanded" "$4" >/dev/null || fail "$1" "the expanded banner shows no $4 button"
}

gn_desktop() {
    printf '[Desktop Entry]\nName=%s\nIcon=mail-send-receive\nExec=%s\nType=Application\n' \
        "$2" "${3:-true}" >"$XDG_DATA_HOME/applications/$1.desktop"
}

# gn_sandbox INFO CMD...: CMD in a new mount namespace whose root holds
# INFO as /.flatpak-info, as Flatpak's bubblewrap sets it up, so
# xdg-desktop-portal identifies the caller as that Flatpak app. Ubuntu
# 24.04 confines unprivileged user namespaces with AppArmor; Flatpak's own
# profile is the one that may create them.
gn_sandbox() {
    gn_info="$1"
    shift
    set -- --proc /proc --dev-bind /dev /dev --ro-bind-data 3 /.flatpak-info "$@"
    for gn_dir in /*; do
        case "$gn_dir" in /proc | /dev | /lost+found) continue ;; esac
        [ -d "$gn_dir" ] && set -- --dev-bind "$gn_dir" "$gn_dir" "$@"
    done
    # The app dies with bwrap, which replaces this (background) subshell.
    set -- --die-with-parent --tmpfs / "$@"
    if bwrap --ro-bind / / true 2>/dev/null; then
        exec bwrap "$@" 3<"$gn_info"
    elif command -v aa-exec >/dev/null && aa-exec -p flatpak -- bwrap --ro-bind / / true 2>/dev/null; then
        exec aa-exec -p flatpak -- bwrap "$@" 3<"$gn_info"
    else
        echo "tuna-gtk-notifications-proof: bubblewrap cannot create a sandbox here" >&2
        return 1
    fi
}

gtk_notifications_proof() {
    mkdir -p "$XDG_DATA_HOME/applications"
    gn_opened="$ARTIFACTS/gtk-notify-no-owner-opened.jsonl"
    gn_open_script="$ARTIFACTS/no-owner-open.sh"
    cat >"$gn_open_script" <<EOF
#!/bin/sh
printf '{"opened":true,"argc":%d}\n' "\$#" >>"$gn_opened"
EOF
    chmod +x "$gn_open_script"
    gn_desktop "$GN_GAPP" "Notify Proof"
    gn_desktop "$GN_PORTAL" "Portal Notify Proof"
    gn_desktop "$GN_51" "Portal 51 Proof"
    gn_desktop "$GN_NO_OWNER" "No Owner Notify Proof" "$gn_open_script"
    sleep 1

    # The name, as xdg-desktop-portal-gnome looks for it.
    gn_owner="$("$PY" "$ROOT/scripts/lib/tuna-gtk-notify-portal51.py" owner 2>&1)" ||
        fail G-GTK-NOTIFY-OWNER "org.gtk.Notifications has no owner: $gn_owner"
    gn_shell="$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner org.freedesktop.Notifications 2>&1)"
    case "$gn_shell" in
        *"'$gn_owner'"*) ;;
        *) fail G-GTK-NOTIFY-OWNER "org.gtk.Notifications is $gn_owner, not the shell's $gn_shell" ;;
    esac
    pass G-GTK-NOTIFY-OWNER "the shell owns org.gtk.Notifications ($gn_owner) beside org.freedesktop.Notifications"

    gn_invalid="$ARTIFACTS/gtk-notify-invalid.jsonl"
    "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-portal51.py" add org.tuna.NoSuchApp n1 "Lost" "$gn_invalid" ||
        fail G-GTK-NOTIFY-INVALID "the client failed"
    jq -e 'select(.error == "org.gtk.Notifications.Error.InvalidApp" and .message == "The app by ID \"org.tuna.NoSuchApp\" could not be found")' \
        "$gn_invalid" >/dev/null || fail G-GTK-NOTIFY-INVALID "an unknown app was not refused as GNOME does: $(cat "$gn_invalid")"
    pass G-GTK-NOTIFY-INVALID "an app id with no .desktop file is refused with org.gtk.Notifications.Error.InvalidApp"

    # A host GApplication: GLib picks org.gtk.Notifications.
    gn_record="$ARTIFACTS/gtk-notify-gapp.jsonl"
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-app.py" "$GN_GAPP" "$gn_record" "GApplication Proof" \
        >"$ARTIFACTS/gtk-notify-gapp.log" 2>&1 &
    gn_gapp_pid=$!
    gn_record_has G-GTK-NOTIFY-GAPP "$gn_record" '.sent == "GApplication Proof" and .sandboxed == false' "the app never sent"
    gn_wait_banner G-GTK-NOTIFY-GAPP gapp "GApplication Proof"
    showing "$ARTIFACTS/a11y-gtk-notify-gapp.json" "Notify Proof" ||
        fail G-GTK-NOTIFY-GAPP "the banner is not under the app's .desktop name"
    scrot "$ARTIFACTS/gtk-notify-gapp.png" >/dev/null
    gn_at="$(gn_point gapp "GApplication Proof")" || fail G-GTK-NOTIFY-GAPP "the banner has no place on screen"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
    gn_record_has G-GTK-NOTIFY-GAPP "$gn_record" '.action == "open" and .parameter == 42 and (.token // "") != ""' \
        "clicking the banner did not activate app.open(42) with a token"
    kill "$gn_gapp_pid" 2>/dev/null
    wait "$gn_gapp_pid" 2>/dev/null || true
    pass G-GTK-NOTIFY-GAPP "g_application_send_notification shows under the app's name; a pointer click activates app.open(42) with an activation token ($(jq -sc '[.[] | select(.action)]' "$gn_record"))"

    # A sandboxed app through the installed portal.
    # The GTK backend first, its debug log naming the route it takes.
    if ! gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner org.freedesktop.impl.portal.desktop.gtk 2>/dev/null | grep -q true; then
        G_MESSAGES_DEBUG=all WAYLAND_DISPLAY="$SOCKET_NAME" GDK_BACKEND=wayland \
            /usr/libexec/xdg-desktop-portal-gtk --replace >"$ARTIFACTS/portal-gtk.log" 2>&1 &
        PORTAL_PIDS="$PORTAL_PIDS $!"
        sleep 2
    fi
    portal_start
    printf '[Application]\nname=%s\n' "$GN_PORTAL" >"$ARTIFACTS/gtk-notify-flatpak-info"
    gn_record="$ARTIFACTS/gtk-notify-portal.jsonl"
    WAYLAND_DISPLAY="$SOCKET_NAME" gn_sandbox "$ARTIFACTS/gtk-notify-flatpak-info" \
        "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-app.py" "$GN_PORTAL" "$gn_record" "Portal Proof" \
        >"$ARTIFACTS/gtk-notify-portal.log" 2>&1 &
    gn_portal_pid=$!
    gn_record_has G-GTK-NOTIFY-PORTAL "$gn_record" '.sent == "Portal Proof" and .sandboxed == true' \
        "the sandboxed app never sent ($(tail -2 "$ARTIFACTS/gtk-notify-portal.log" | tr '\n' ' '))"
    gn_wait_banner G-GTK-NOTIFY-PORTAL portal "Portal Proof"
    showing "$ARTIFACTS/a11y-gtk-notify-portal.json" "Portal Notify Proof" ||
        fail G-GTK-NOTIFY-PORTAL "the portal banner is not under the app's .desktop name"
    # Expanded, the banner shows its buttons.
    gn_expand G-GTK-NOTIFY-PORTAL portal "Portal Proof" Reply
    scrot "$ARTIFACTS/gtk-notify-portal.png" >/dev/null
    gn_at="$(gn_point portal-expanded Reply)"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
    gn_record_has G-GTK-NOTIFY-PORTAL "$gn_record" '.action == "reply" and .parameter == "thread-7" and (.token // "") != ""' \
        "clicking Reply did not reach the sandboxed app as app.reply(\"thread-7\") with a token"
    kill "$gn_portal_pid" 2>/dev/null
    wait "$gn_portal_pid" 2>/dev/null || true
    gn_route=""
    if [ -s "$ARTIFACTS/portal-gtk.log" ]; then
        grep -q "add-notification from $GN_PORTAL using the gtk implementation" "$ARTIFACTS/portal-gtk.log" ||
            fail G-GTK-NOTIFY-PORTAL "the portal backend did not forward to org.gtk.Notifications"
        gn_route=" (the GTK backend logged: using the gtk implementation)"
    fi
    pass G-GTK-NOTIFY-PORTAL "a sandboxed app's portal notification$gn_route shows under its .desktop name; a pointer click on Reply reaches it as app.reply(\"thread-7\") with an activation token"

    # What xdg-desktop-portal-gnome 51 forwards: a non-app. button.
    gn_record="$ARTIFACTS/gtk-notify-51.jsonl"
    "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-portal51.py" add "$GN_51" portal-7 "Portal 51 Proof" "$gn_record" &
    gn_51_pid=$!
    gn_record_has G-GTK-NOTIFY-INVOKED "$gn_record" '.added == true' "AddNotification failed"
    gn_wait_banner G-GTK-NOTIFY-INVOKED p51 "Portal 51 Proof"
    gn_expand G-GTK-NOTIFY-INVOKED p51 "Portal 51 Proof" Snooze
    scrot "$ARTIFACTS/gtk-notify-portal51.png" >/dev/null
    gn_at="$(gn_point p51-expanded Snooze)"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
    gn_record_has G-GTK-NOTIFY-INVOKED "$gn_record" \
        ".app_id == \"$GN_51\" and .id == \"portal-7\" and .action == \"snooze\" and .parameter == [5] and (.platform_data[\"activation-token\"] // \"\") != \"\"" \
        "clicking Snooze emitted no ActionInvoked(app id, id, snooze, [5], activation-token)"
    kill "$gn_51_pid" 2>/dev/null
    wait "$gn_51_pid" 2>/dev/null || true
    # RemoveNotification takes it away (GNOME's SOURCE_CLOSED).
    "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-portal51.py" add "$GN_51" portal-8 "Portal 51 Removed" "$ARTIFACTS/gtk-notify-51-removed.jsonl" &
    gn_51_pid=$!
    gn_wait_banner G-GTK-NOTIFY-INVOKED p51-remove "Portal 51 Removed"
    "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-portal51.py" remove "$GN_51" portal-8 ||
        fail G-GTK-NOTIFY-INVOKED "RemoveNotification failed"
    kill "$gn_51_pid" 2>/dev/null
    wait "$gn_51_pid" 2>/dev/null || true
    sleep 1
    xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
    sleep 1.5
    gn_dump removed-list G-GTK-NOTIFY-INVOKED
    xdotool key Escape
    showing "$ARTIFACTS/a11y-gtk-notify-removed-list.json" "Portal 51 Removed" &&
        fail G-GTK-NOTIFY-INVOKED "RemoveNotification left the notification listed"
    pass G-GTK-NOTIFY-INVOKED "a non-app. button is reported as ActionInvoked ($(jq -sc '[.[] | select(.action)][0]' "$gn_record")), as xdg-desktop-portal-gnome 51 expects; RemoveNotification takes it away"

    # A reply button takes typed text (#1981). Urgent: the banner opens
    # expanded, its button showing, and never times out.
    gn_record="$ARTIFACTS/gtk-notify-reply.jsonl"
    "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-portal51.py" add-reply "$GN_51" portal-9 "Portal 51 Reply" "$gn_record" &
    gn_51_pid=$!
    gn_record_has G-GTK-NOTIFY-REPLY "$gn_record" '.added == true' "AddNotification failed"
    gn_wait_banner G-GTK-NOTIFY-REPLY reply "Portal 51 Reply"
    gn_expand G-GTK-NOTIFY-REPLY reply "Portal 51 Reply" Reply
    gn_at="$(gn_point reply-expanded Reply)"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
    sleep 1
    xdotool type --delay 40 "on my way"
    sleep 0.5
    scrot "$ARTIFACTS/gtk-notify-reply.png" >/dev/null
    jq -se 'any(.[]; .action)' "$gn_record" >/dev/null &&
        fail G-GTK-NOTIFY-REPLY "pressing Reply reported the action before any text was sent: $(cat "$gn_record")"
    xdotool key Return
    gn_record_has G-GTK-NOTIFY-REPLY "$gn_record" \
        ".app_id == \"$GN_51\" and .id == \"portal-9\" and .action == \"reply\" and (.parameter | length == 3 and .[0] == \"thread-7\" and (.[1] | type == \"object\" and (.[\"activation-token\"] // \"\") != \"\") and .[2] == \"on my way\")" \
        "the typed reply emitted no ActionInvoked(app id, id, reply, [thread-7, {activation-token}, on my way])"
    kill "$gn_51_pid" 2>/dev/null
    wait "$gn_51_pid" 2>/dev/null || true
    sleep 1
    gn_dump reply-sent G-GTK-NOTIFY-REPLY
    showing "$ARTIFACTS/a11y-gtk-notify-reply-sent.json" "Portal 51 Reply" &&
        fail G-GTK-NOTIFY-REPLY "the banner stays after its reply was sent"
    pass G-GTK-NOTIFY-REPLY "a reply typed for an im.reply-with-text button is reported as ActionInvoked with the target, platform data and text"

    # An app. action whose app owns no bus name and has no .service file
    # falls back to opening the app without replaying arguments (#1855).
    gn_record="$ARTIFACTS/gtk-notify-no-owner.jsonl"
    "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-portal51.py" add-app "$GN_NO_OWNER" no-owner-1 "No Owner Proof" "$gn_record" ||
        fail G-GTK-NOTIFY-NO-OWNER-OPEN "AddNotification failed"
    jq -e 'select(.added == true)' "$gn_record" >/dev/null ||
        fail G-GTK-NOTIFY-NO-OWNER-OPEN "AddNotification was refused: $(cat "$gn_record")"
    gn_wait_banner G-GTK-NOTIFY-NO-OWNER-OPEN noowner "No Owner Proof"
    gn_expand G-GTK-NOTIFY-NO-OWNER-OPEN noowner "No Owner Proof" Open
    gn_at="$(gn_point noowner-expanded Open)"
    xdotool mousemove --window "$WID" "${gn_at% *}" "${gn_at#* }" click 1
    gn_record_has G-GTK-NOTIFY-NO-OWNER-OPEN "$gn_opened" '.opened == true and .argc == 0' \
        "clicking Open on a bus-less app's notification did not open the app without replaying arguments"
    sleep 0.5
    [ "$(wc -l < "$gn_opened")" -eq 1 ] ||
        fail G-GTK-NOTIFY-NO-OWNER-OPEN "the fallback opened the app $(wc -l < "$gn_opened") times"
    "$PY" "$ROOT/scripts/lib/tuna-gtk-notify-portal51.py" remove "$GN_NO_OWNER" no-owner-1 ||
        fail G-GTK-NOTIFY-NO-OWNER-OPEN "RemoveNotification failed"
    pass G-GTK-NOTIFY-NO-OWNER-OPEN "clicking an app. action whose app owns no bus name opens the app once without replaying arguments"
}
