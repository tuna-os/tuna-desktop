#!/usr/bin/env bash
set -euo pipefail
if [ "$(id -u)" -eq 0 ]; then
    # Root prepares the bind-mounted evidence directory, then the complete
    # desktop/portal journey runs as the same ordinary user as Nautilus.
    chown -R --no-dereference tuna-proof:tuna-proof /out
    status=0
    env -u TUNA_PORTAL_BUS -u DBUS_SESSION_BUS_ADDRESS runuser -u tuna-proof -- "$0" || status=$?
    # Never traverse artifacts while a writer may still be running.
    if ! jq -e '.qualified_retirement == true' /out/process-retirement.json >/dev/null; then
        [ "$status" -eq 0 ] || exit "$status"
        exit 1
    fi
    finalization=0
    python3 /repo/scripts/lib/tuna-portal-artifact-finalize.py /out --proof-status "$status" || finalization=$?
    [ "$status" -eq 0 ] || exit "$status"
    exit "$finalization"
fi
if [ -z "${TUNA_PORTAL_BUS:-}" ]; then TUNA_PORTAL_BUS=1 exec dbus-run-session -- "$0"; fi
[ "$(id -u)" -eq 1000 ] || { echo 'ordinary fixture UID required' >&2; exit 1; }
id > /out/session-identity.txt
export DISPLAY=:99 XDG_RUNTIME_DIR=/out/runtime XDG_CONFIG_HOME=/out/config XDG_DATA_HOME="$HOME/.local/share" XDG_STATE_HOME=/out/state
export XDG_PICTURES_DIR=/out/pictures
export XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=memory LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=atspi
# Keep home files and their real home Trash on the same filesystem.
# /out is a separate bind mount used only for retained evidence.
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/xdg-desktop-portal" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
chmod 700 "$XDG_RUNTIME_DIR"
cp /repo/packaging/marlin/tuna-portals.conf "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
rpm -q xdg-desktop-portal-gnome xdg-desktop-portal nautilus pipewire gtk4 libadwaita > /out/runtime-versions.txt
[ "$(rpm -q --qf '%{VERSION}' xdg-desktop-portal-gnome | cut -d. -f1)" = 51 ] || { echo 'GNOME51 backend required' >&2; exit 1; }
cleanup() {
    local status=$? retirement=0 pid
    local -a children
    trap - EXIT
    mapfile -t children < <(jobs -p)
    python3 /repo/scripts/lib/tuna-portal-artifact-retire.py "$$" "${children[@]}" > /out/process-retirement.json || retirement=$?
    if [ "$retirement" -eq 0 ]; then
        if [ -n "${compositor_pid:-}" ]; then
            wait "$compositor_pid" || retirement=$?
        fi
        for pid in "${children[@]}"; do wait "$pid" || true; done
        if [ "$retirement" -ne 0 ]; then
            printf '{"qualified_retirement":false,"error":"compositor did not exit normally","compositor_status":%d}\n' "$retirement" > /out/process-retirement.json
        fi
    fi
    [ "$status" -eq 0 ] || exit "$status"
    exit "$retirement"
}
trap cleanup EXIT
Xvfb :99 -screen 0 1280x800x24 -ac -nolisten tcp >/out/xvfb.log 2>&1 &
sleep 1
pipewire >/out/pipewire.log 2>&1 &
sleep 1
wireplumber >/out/wireplumber.log 2>&1 &
export WAYLAND_DISPLAY=portal-proof GDK_BACKEND=wayland
dbus-update-activation-environment DISPLAY WAYLAND_DISPLAY GDK_BACKEND GTK_A11Y XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME
export TUNA_COMPOSITOR_STATE=/out/compositor-state.json
env -u WAYLAND_DISPLAY /candidate/usr/bin/tuna-compositor --backend winit --socket portal-proof --width 1280 --height 800 --shell-bin /candidate/usr/bin/tuna-shell-gtk >/out/compositor.log 2>&1 & compositor_pid=$!
end=$((SECONDS + 30))
until [ -S "$XDG_RUNTIME_DIR/portal-proof" ] && [ -s "$TUNA_COMPOSITOR_STATE" ]; do [ "$SECONDS" -lt "$end" ] || exit 1; sleep .1; done
[ "$(readlink "/proc/$compositor_pid/exe")" = /candidate/usr/bin/tuna-compositor ]
sha256sum "/proc/$compositor_pid/exe" > /out/running-compositor.sha256
export WAYLAND_DISPLAY=portal-proof GDK_BACKEND=wayland
python3 /repo/scripts/lib/tuna-test-window.py 'Portal Proof' '#18b967' >/out/window.log 2>&1 &
python3 /repo/scripts/lib/tuna-a11y-dump.py tuna-shell-gtk /out/a11y-shell.json 30
sleep 1
python3 /repo/scripts/lib/tuna-capture-security-client.py > /out/untrusted-denial.log
/usr/libexec/xdg-desktop-portal-gnome --replace >/out/backend.log 2>&1 & portal_backend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.impl.portal.desktop.gnome org.freedesktop.impl.portal.ScreenCast /out/backend-ready.json --pid "$portal_backend_pid"
/usr/libexec/xdg-desktop-portal-gtk >/out/gtk-backend.log 2>&1 &
/usr/libexec/xdg-desktop-portal --replace >/out/frontend.log 2>&1 & portal_frontend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.portal.Desktop org.freedesktop.portal.ScreenCast /out/frontend-ready.json --pid "$portal_frontend_pid"
[ "$(rpm -q --qf '%{VERSION}' nautilus | cut -d. -f1)" = 51 ] || { echo 'GNOME51 Nautilus required' >&2; exit 1; }
nautilus --gapplication-service >/out/nautilus.log 2>&1 &
# Parented cases additionally map/focus an independent ordinary Wayland app B
# after caller A, and verify actual input returns to A after Nautilus C closes.
for parent_mode in none x11 wayland; do
    for method in OpenFile SaveFile; do
        for decision in cancel grant close; do
            file_out="/out/filechooser-$method-$decision"
            [ "$parent_mode" = none ] || file_out="$file_out-$parent_mode"
            python3 /repo/scripts/lib/tuna-portal-filechooser-client.py "$file_out" "$method" "$decision" "$parent_mode" >"$file_out.log" 2>&1 & file_client=$!
            ready_seconds=15
            [ "$parent_mode" = none ] || ready_seconds=30
            end=$((SECONDS + ready_seconds))
            until [ -s "$file_out.waiting.json" ]; do [ "$SECONDS" -lt "$end" ] || { cat "$file_out.log"; exit 1; }; sleep .1; done
            python3 /repo/scripts/lib/tuna-portal-filechooser-ui.py "$file_out" >"$file_out-ui.log" 2>&1
            wait "$file_client"
        done
    done
done
python3 /repo/scripts/lib/tuna-nautilus-file-operations.py > /out/nautilus-operations.log 2>&1
if grep -qE 'Failed to open service channel Wayland connection|Compositor service channel missing' /out/nautilus.log; then
    cat /out/nautilus.log
    echo 'Nautilus fell back after native service-channel failure' >&2
    exit 1
fi
for decision in cancel grant; do
    python3 /repo/scripts/lib/tuna-portal-screenshot-client.py "/out/screenshot-$decision.png" "$decision" >"/out/screenshot-$decision.log" 2>&1 & shot_client=$!
    end=$((SECONDS + 15))
    until [ -s "/out/screenshot-$decision.waiting" ]; do [ "$SECONDS" -lt "$end" ] || { cat "/out/screenshot-$decision.log"; exit 1; }; sleep .1; done
    python3 /repo/scripts/lib/tuna-portal-consent.py "/out/a11y-screenshot-$decision.json" "$decision"
    wait "$shot_client"
    if [ "$decision" = cancel ]; then
        # The isolated permission store remembers Deny. Reset only this host
        # fixture entry, through its real API, before a fresh Allow journey.
        python3 - <<'PERMISSIONS'
import json
from pathlib import Path
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
def call(method, args):
    return bus.call_sync("org.freedesktop.impl.portal.PermissionStore", "/org/freedesktop/impl/portal/PermissionStore", "org.freedesktop.impl.portal.PermissionStore", method, args, None, Gio.DBusCallFlags.NONE, 5000, None).unpack()
permissions, data = call("Lookup", GLib.Variant("(ss)", ("screenshot", "screenshot")))
assert permissions.get("") == ["no"], permissions
Path("/out/screenshot-denied-permissions.json").write_text(json.dumps(permissions, indent=2))
call("DeletePermission", GLib.Variant("(sss)", ("screenshot", "screenshot", "")))
permissions, data = call("Lookup", GLib.Variant("(ss)", ("screenshot", "screenshot")))
assert "" not in permissions, permissions
Path("/out/screenshot-fresh-permissions.json").write_text(json.dumps(permissions, indent=2))
PERMISSIONS
    fi
done
[ -s /out/screenshot-grant.png ] && [ ! -f /out/screenshot-cancel.png ]
for decision in cancel grant disconnect; do
    python3 /repo/scripts/lib/tuna-portal-capture-client.py "/out/$decision.png" "$decision" >"/out/$decision.log" 2>&1 & client=$!
    python3 /repo/scripts/lib/tuna-portal-consent.py "/out/a11y-$decision.json" "$decision"
    wait "$client"
done
[ -s /out/grant.png ] && [ -s /out/disconnect.png ] && [ ! -f /out/cancel.png ]
# The green Portal Proof window stays open as a decoy. This source must
# be selected by title in the genuine window picker, not by row order.
window_title='Portal Window Source'
python3 /repo/scripts/lib/tuna-test-window.py "$window_title" '#d824a1' >/out/window-source.log 2>&1 & window_pid=$!
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/window-cancel.png cancel --window >/out/window-cancel.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-window-cancel.json cancel --kind screencast
wait "$client"
test ! -e /out/window-cancel.png
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/window-grant.png window-close --window >/out/window-grant.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-window-grant.json grant --kind screencast --window-title "$window_title"
end=$((SECONDS + 30))
until [ -s /out/window-grant.active ] && jq -e '.capture_streams == 1' "$TUNA_COMPOSITOR_STATE" >/dev/null; do
    [ "$SECONDS" -lt "$end" ] || exit 1
    sleep .1
done
python3 /repo/tests/portal-reference/window_frame.py /out/window-grant.png > /out/window-frame.json
kill "$window_pid"
touch /out/window-grant.revoke
# The producer exited by SIGTERM, not by the consumer calling Session.Close.
status=0
wait "$window_pid" || status=$?
[ "$status" -eq 143 ]
wait "$client"
# Losing the trusted backend process revokes the compositor grant itself.
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/backend-disconnect.png backend-disconnect >/out/backend-disconnect.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-backend-disconnect.json grant
end=$((SECONDS + 30))
until [ -s /out/backend-disconnect.active ]; do [ "$SECONDS" -lt "$end" ] || exit 1; sleep .1; done
kill "$portal_backend_pid"
touch /out/backend-disconnect.revoke
wait "$client"
/usr/libexec/xdg-desktop-portal-gnome --replace >/out/backend-restarted.log 2>&1 & portal_backend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.impl.portal.desktop.gnome org.freedesktop.impl.portal.ScreenCast /out/backend-restarted-ready.json --pid "$portal_backend_pid"
/usr/libexec/xdg-desktop-portal --replace >/out/frontend-restarted.log 2>&1 & portal_frontend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.portal.Desktop org.freedesktop.portal.ScreenCast /out/frontend-restarted-ready.json --pid "$portal_frontend_pid"
# Keep a genuine external portal stream active across the lock transition.
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/lock-grant.png revoke >/out/lock-grant.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-lock-grant.json grant
end=$((SECONDS + 30))
until [ -s /out/lock-grant.active ] && jq -e '.capture_streams > 0 and (.locked | not)' "$TUNA_COMPOSITOR_STATE" >/dev/null; do [ "$SECONDS" -lt "$end" ] || exit 1; sleep .1; done
gdbus call --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver --method org.gnome.ScreenSaver.SetActive true >/out/lock.log
end=$((SECONDS + 5))
touch /out/lock-grant.revoke
wait "$client"
until jq -e '.locked and .capture_streams == 0' "$TUNA_COMPOSITOR_STATE" >/dev/null; do [ "$SECONDS" -lt "$end" ] || exit 1; sleep .1; done
python3 /repo/scripts/lib/tuna-capture-security-client.py > /out/locked-denial.log
python3 /repo/scripts/lib/tuna-portal-screenshot-client.py /out/screenshot-locked.png locked >/out/screenshot-locked.log 2>&1
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/locked.png locked >/out/locked.log 2>&1 & client=$!
sleep 2
if [ ! -f /out/locked.response.json ]; then python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-locked.json grant; fi
wait "$client"
[ ! -f /out/locked.png ]
pw-dump > /out/locked-pipewire.json
jq -e 'all(.[]; .type != "PipeWire:Interface:Node" or (.info.props["node.name"] // "" | contains("tuna-screen-cast") | not))' /out/locked-pipewire.json >/dev/null
printf '%s\n' \
    'GNOME51 genuine portal: Screenshot Access Deny/Allow/readable1280x800PNG and authenticated locked false-result completion with empty URI/unchanged images; untrusted/spoof denial, ScreenCast picker Cancel, Share/FD/frame, foreign owner rejection, Close and client/backend-disconnect/node removal, active external stream revoked on lock, locked denial' \
    'G-PORTAL-WINDOW-CAST pass GNOME 51 window picker Cancel and explicit Share, decoded window-only PipeWire frame, Session.Closed and node withdrawal after source exit' \
    > /out/assertions.txt
