#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --inhibit-portal-only run
# (#1532). Requires that harness's private buses, logind stub, GTK shell and
# helpers (pass, fail, cstate, hidden, $PY, $ROOT, $ARTIFACTS, $SOCKET_NAME,
# $XDG_CONFIG_HOME, $XDG_DATA_HOME, $TUNA_STUB_INHIBIT_LOG).
#
# GNOME 51 serves the Inhibit portal from xdg-desktop-portal-gtk
# (gnome-portals.conf; xdg-desktop-portal-gnome has no Inhibit). Started
# while org.gnome.SessionManager and org.gnome.ScreenSaver both have owners,
# as the session now guarantees (session_services.rs refresh_inhibit_portal),
# it hands an app's logout, user-switch and suspend inhibits to
# org.gnome.SessionManager.Inhibit, whose holder the end-session dialog
# lists and which gnome-session turns into a weak logind inhibitor. The real
# installed backend is driven exactly as the portal frontend drives it for
# an app with an id (a Flatpak's, or a host app's from its systemd scope);
# the frontend itself adds only the app-id lookup and permission check.

ip_owned() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner "$1" >/dev/null 2>&1
}

ip_manager() {
    ip_member="$1"
    shift
    gdbus call --session --dest org.gnome.SessionManager --object-path /org/gnome/SessionManager \
        --method "org.gnome.SessionManager.$ip_member" "$@" 2>&1
}

# InhibitedActions as a number.
ip_inhibited() {
    gdbus call --session --dest org.gnome.SessionManager --object-path /org/gnome/SessionManager \
        --method org.freedesktop.DBus.Properties.Get org.gnome.SessionManager InhibitedActions 2>/dev/null |
        sed -n 's/^(<uint32 \([0-9]*\)>,)$/\1/p'
}

# "app_id|reason|flags" for every held inhibitor.
ip_inhibitors() {
    for ip_path in $(ip_manager GetInhibitors | grep -o "/org/gnome/SessionManager/Inhibitor[0-9]*"); do
        ip_get() {
            gdbus call --session --dest org.gnome.SessionManager --object-path "$ip_path" \
                --method "org.gnome.SessionManager.Inhibitor.$1" 2>/dev/null | sed -n "s/^('\{0,1\}\(.*\)'\{0,1\},)$/\1/p" |
                sed 's/^uint32 //; s/'"'"'$//'
        }
        echo "$(ip_get GetAppId)|$(ip_get GetReason)|$(ip_get GetFlags)"
    done
}

ip_dump_until() {
    ip_end=$(($(date +%s) + $3))
    while :; do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-$1.json" 5 >/dev/null 2>&1 &&
            jq -e "$2" "$ARTIFACTS/a11y-$1.json" >/dev/null && return 0
        [ "$(date +%s)" -gt "$ip_end" ] && return 1
        sleep 0.5
    done
}

# Open the end-session dialog for METHOD (Logout or Shutdown), check it
# lists the app and its reason, then Cancel it.
ip_dialog() {
    ip_method="$1"
    ip_tag="$2"
    if [ "$ip_method" = Logout ]; then
        gdbus call --session --timeout 90 --dest org.gnome.SessionManager --object-path /org/gnome/SessionManager \
            --method org.gnome.SessionManager.Logout 0 >"$ARTIFACTS/inhibit-$ip_tag.reply" 2>&1 &
    else
        gdbus call --session --timeout 90 --dest org.gnome.SessionManager --object-path /org/gnome/SessionManager \
            --method "org.gnome.SessionManager.$ip_method" >"$ARTIFACTS/inhibit-$ip_tag.reply" 2>&1 &
    fi
    ip_call=$!
    ip_dump_until "inhibit-$ip_tag" 'any(.[]; .showing and .name == "Some applications are busy or have unsaved work")
        and any(.[]; .showing and .name == "Proof Downloader") and any(.[]; .showing and .name == "Downloading a proof")' 15 ||
        fail G-INHIBIT-PORTAL "the $ip_tag dialog does not list the app holding the portal's inhibit"
    scrot "$ARTIFACTS/inhibit-$ip_tag-dialog.png" >/dev/null 2>&1 || true
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-inhibit-$ip_tag-cancel.json" 20 \
        --press "Cancel" || fail G-INHIBIT-PORTAL "could not press Cancel on the $ip_tag dialog"
    ip_dump_until "inhibit-$ip_tag-closed" '(any(.[]; .showing and .name == "Some applications are busy or have unsaved work") | not)' 10 ||
        fail G-INHIBIT-PORTAL "the $ip_tag dialog stayed open after Cancel"
    wait "$ip_call" 2>/dev/null || true
}

inhibit_portal_proof() {
    IP_BACKEND=/usr/libexec/xdg-desktop-portal-gtk
    [ -x "$IP_BACKEND" ] || IP_BACKEND=/usr/lib/xdg-desktop-portal-gtk
    [ -x "$IP_BACKEND" ] || fail G-INHIBIT-PORTAL "installed xdg-desktop-portal-gtk missing"
    for ip_name in org.gnome.SessionManager org.gnome.ScreenSaver; do
        ip_end=$(($(date +%s) + 20))
        until ip_owned "$ip_name" || [ "$(date +%s)" -gt "$ip_end" ]; do sleep 0.3; done
        ip_owned "$ip_name" || fail G-INHIBIT-PORTAL "$ip_name never had an owner"
    done
    printf '[Desktop Entry]\nName=Proof Downloader\nExec=true\nIcon=folder-download\nType=Application\n' \
        >"$XDG_DATA_HOME/applications/org.tuna.ProofDownloader.desktop"
    XDG_CURRENT_DESKTOP=GNOME WAYLAND_DISPLAY="$SOCKET_NAME" GDK_BACKEND=wayland GTK_A11Y=none \
        G_MESSAGES_DEBUG=all "$IP_BACKEND" --replace >"$ARTIFACTS/inhibit-portal-gtk.log" 2>&1 &
    IP_BACKEND_PID=$!
    ip_end=$(($(date +%s) + 30))
    until { ip_owned org.freedesktop.impl.portal.desktop.gtk &&
        grep -q 'providing org.freedesktop.impl.portal.Inhibit' "$ARTIFACTS/inhibit-portal-gtk.log"; } ||
        [ "$(date +%s)" -gt "$ip_end" ]; do sleep 0.3; done
    if ! { kill -0 "$IP_BACKEND_PID" 2>/dev/null && ip_owned org.freedesktop.impl.portal.desktop.gtk &&
        grep -q 'providing org.freedesktop.impl.portal.Inhibit' "$ARTIFACTS/inhibit-portal-gtk.log"; }; then
        fail G-INHIBIT-PORTAL "xdg-desktop-portal-gtk never served the Inhibit portal: $(tail -3 "$ARTIFACTS/inhibit-portal-gtk.log")"
    fi
    grep -q 'Using org.gnome.SessionManager for inhibit' "$ARTIFACTS/inhibit-portal-gtk.log" ||
        fail G-INHIBIT-PORTAL "xdg-desktop-portal-gtk did not choose org.gnome.SessionManager: $(grep -i inhibit "$ARTIFACTS/inhibit-portal-gtk.log" | head -3)"
    [ "$(ip_inhibited)" = 0 ] || fail G-INHIBIT-PORTAL "something already inhibits: $(ip_inhibited)"
    ip_weak_before="$(grep -c "^inhibit " "$TUNA_STUB_INHIBIT_LOG" 2>/dev/null)" || ip_weak_before=0

    # Logout (1) and suspend (4), as a download or a call asks.
    IP_CONTROL="$ARTIFACTS/inhibit-portal-close"
    rm -f "$IP_CONTROL"
    "$PY" "$ROOT/scripts/lib/tuna-inhibit-portal-client.py" org.freedesktop.impl.portal.desktop.gtk \
        org.tuna.ProofDownloader 5 "Downloading a proof" "$IP_CONTROL" >"$ARTIFACTS/inhibit-portal-client.log" 2>&1 &
    IP_CLIENT_PID=$!
    ip_end=$(($(date +%s) + 10))
    until [ "$(ip_inhibited)" = 5 ] || [ "$(date +%s)" -gt "$ip_end" ]; do sleep 0.2; done
    [ "$(ip_inhibited)" = 5 ] ||
        fail G-INHIBIT-PORTAL "the portal's logout and suspend inhibit did not reach the session manager (InhibitedActions $(ip_inhibited)): $(cat "$ARTIFACTS/inhibit-portal-client.log"; grep -i 'inhibit\|backend' "$ARTIFACTS/inhibit-portal-gtk.log" | tail -3)"
    ip_inhibitors >"$ARTIFACTS/inhibit-portal-inhibitors.txt"
    grep -qx 'org.tuna.ProofDownloader|Downloading a proof|5' "$ARTIFACTS/inhibit-portal-inhibitors.txt" ||
        fail G-INHIBIT-PORTAL "GetInhibitors does not hold the app's inhibitor: $(cat "$ARTIFACTS/inhibit-portal-inhibitors.txt")"
    [ "$(ip_manager IsInhibited 4)" = "(true,)" ] || fail G-INHIBIT-PORTAL "IsInhibited(suspend) is not true"
    [ "$(ip_manager IsInhibited 1)" = "(true,)" ] || fail G-INHIBIT-PORTAL "IsInhibited(logout) is not true"
    # gnome-session's weak logind inhibitor on shutdown and sleep.
    ip_end=$(($(date +%s) + 10))
    until [ "$(grep -c '^inhibit .* what=shutdown:sleep .*why=user session inhibited mode=block-weak$' "$TUNA_STUB_INHIBIT_LOG" 2>/dev/null)" -gt 0 ] ||
        [ "$(date +%s)" -gt "$ip_end" ]; do sleep 0.2; done
    ip_weak="$(grep '^inhibit .* what=shutdown:sleep ' "$TUNA_STUB_INHIBIT_LOG" 2>/dev/null | tail -1)"
    [ -n "$ip_weak" ] ||
        fail G-INHIBIT-PORTAL "logind was not asked for a weak shutdown:sleep inhibitor: $(cat "$TUNA_STUB_INHIBIT_LOG" 2>/dev/null)"
    case "$ip_weak" in *" who=$(id -un) "*) ;; *) fail G-INHIBIT-PORTAL "the weak inhibitor is not the user's: $ip_weak" ;; esac
    ip_serial="$(echo "$ip_weak" | awk '{print $2}')"
    [ "$ip_serial" -gt "$ip_weak_before" ] || fail G-INHIBIT-PORTAL "no new weak inhibitor"
    grep -q "^release $ip_serial " "$TUNA_STUB_INHIBIT_LOG" &&
        fail G-INHIBIT-PORTAL "the weak inhibitor was released while the app still inhibits"
    pass G-INHIBIT-PORTAL-HOLD "the Inhibit portal's logout and suspend inhibit reaches org.gnome.SessionManager (InhibitedActions 5, the app's inhibitor listed) and holds gnome-session's weak logind shutdown:sleep inhibitor"

    # The logout and power-off dialogs list it.
    ip_dialog Logout logout
    ip_dialog Shutdown poweroff
    [ "$(ip_inhibited)" = 5 ] || fail G-INHIBIT-PORTAL "cancelling the dialogs released the inhibit"
    pass G-INHIBIT-PORTAL-DIALOG "the logout and power-off dialogs list the app holding the portal's inhibit, with its reason"

    # The app closes its request: everything goes.
    : >"$IP_CONTROL"
    ip_end=$(($(date +%s) + 10))
    until [ "$(ip_inhibited)" = 0 ] || [ "$(date +%s)" -gt "$ip_end" ]; do sleep 0.2; done
    [ "$(ip_inhibited)" = 0 ] || fail G-INHIBIT-PORTAL "closing the portal request left InhibitedActions $(ip_inhibited)"
    grep -q '^closed$' "$ARTIFACTS/inhibit-portal-client.log" || fail G-INHIBIT-PORTAL "the client never closed its request"
    kill -0 "$IP_CLIENT_PID" 2>/dev/null || fail G-INHIBIT-PORTAL "the client left the bus: its departure, not the Close, released the inhibit"
    [ -z "$(ip_inhibitors)" ] || fail G-INHIBIT-PORTAL "an inhibitor stayed after Close: $(ip_inhibitors)"
    ip_end=$(($(date +%s) + 10))
    until grep -q "^release $ip_serial " "$TUNA_STUB_INHIBIT_LOG" || [ "$(date +%s)" -gt "$ip_end" ]; do sleep 0.2; done
    grep -q "^release $ip_serial " "$TUNA_STUB_INHIBIT_LOG" ||
        fail G-INHIBIT-PORTAL "the weak logind inhibitor was not released"
    kill "$IP_CLIENT_PID" "$IP_BACKEND_PID" 2>/dev/null || true
    pass G-INHIBIT-PORTAL "an app's logout and suspend inhibit through the Inhibit portal holds, shows in the logout and power-off dialogs, takes logind's weak inhibitor and is released when the app closes its request"
}
