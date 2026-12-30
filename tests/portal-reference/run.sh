#!/usr/bin/env bash
set -euo pipefail
if [ "$(id -u)" -eq 0 ]; then
    # Root prepares the bind-mounted evidence directory, then the complete
    # desktop/portal journey runs as the same ordinary user as Nautilus.
    # The routing sends Access to the GTK shell's Tuna backend, which passes it on to the GTK
    # backend (ADR 0034), so the dialogs answered below are still GTK's.
    install -Dm0644 /repo/share/xdg-desktop-portal/portals/tuna.portal \
        /usr/share/xdg-desktop-portal/portals/tuna.portal
    chown -R --no-dereference tuna-proof:tuna-proof /out
    # The color picker's lock journey unlocks again, through the real PAM
    # stack: the fixture user's password is "portalproof" (SHA-512 crypt).
    # shellcheck disable=SC2016
    usermod --password '$6$tunaportal$1l74MRvVCjzEGs54EDQzT69oDEqU6sMD1ixyEwnVZnbQJndw5wqpFMHofXr9wrlkdFpbT6yKP6leulzkjNxW9.' tuna-proof
    printf '%s\n' 'auth required pam_unix.so' 'account required pam_permit.so' > /etc/pam.d/tuna-lock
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
until [ -S "$XDG_RUNTIME_DIR/portal-proof" ] && [ -s "$TUNA_COMPOSITOR_STATE" ]; do [ "$SECONDS" -lt "$end" ] || { echo 'timed out waiting for the compositor socket and state file' >&2; exit 1; }; sleep .1; done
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
            until [ -s "$file_out.waiting.json" ]; do [ "$SECONDS" -lt "$end" ] || { cat "$file_out.log"; echo "timed out waiting for the file chooser client: $file_out.waiting.json" >&2; exit 1; }; sleep .1; done
            python3 /repo/scripts/lib/tuna-portal-filechooser-ui.py "$file_out" >"$file_out-ui.log" 2>&1
            wait "$file_client"
        done
    done
done
# GTK3 uses its installed public GDK exporter against the same real provider,
# with live-parent input controls and an actually revoked handle negative.
python3 /repo/scripts/lib/tuna-gtk3-portal-proof.py /out
python3 /repo/scripts/lib/tuna-nautilus-file-operations.py > /out/nautilus-operations.log 2>&1
if grep -qE 'Failed to open service channel Wayland connection|Compositor service channel missing' /out/nautilus.log; then
    cat /out/nautilus.log
    echo 'Nautilus fell back after native service-channel failure' >&2
    exit 1
fi
for decision in cancel grant; do
    python3 /repo/scripts/lib/tuna-portal-screenshot-client.py "/out/screenshot-$decision.png" "$decision" >"/out/screenshot-$decision.log" 2>&1 & shot_client=$!
    end=$((SECONDS + 15))
    until [ -s "/out/screenshot-$decision.waiting" ]; do [ "$SECONDS" -lt "$end" ] || { cat "/out/screenshot-$decision.log"; echo "timed out waiting for the screenshot client: /out/screenshot-$decision.waiting" >&2; exit 1; }; sleep .1; done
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
# Interactive requests open the shell's own screenshot UI (#590): Escape
# gives the app nothing, a dragged area and Return exactly those pixels.
for decision in interactive-cancel interactive-area; do
    python3 /repo/scripts/lib/tuna-portal-screenshot-client.py "/out/screenshot-$decision.png" "$decision" >"/out/screenshot-$decision.log" 2>&1 & shot_client=$!
    end=$((SECONDS + 15))
    until [ -s "/out/screenshot-$decision.waiting" ]; do [ "$SECONDS" -lt "$end" ] || { cat "/out/screenshot-$decision.log"; echo "timed out waiting for the screenshot client: /out/screenshot-$decision.waiting" >&2; exit 1; }; sleep .1; done
    python3 /repo/scripts/lib/tuna-portal-interactive-ui.py "/out/screenshot-$decision.png" "$decision" >"/out/screenshot-$decision-ui.log" 2>&1
    wait "$shot_client"
done
[ -s /out/screenshot-interactive-area.png ] && [ ! -f /out/screenshot-interactive-cancel.png ]
# PickColor opens the shell's color picker (#590): a click gives the app that
# pixel's color, Escape nothing.
for decision in pick cancel; do
    python3 /repo/scripts/lib/tuna-portal-pick-color.py "/out/color-$decision" "$decision" >"/out/color-$decision.log" 2>&1 || { cat "/out/color-$decision.log"; exit 1; }
done
for decision in cancel grant disconnect; do
    python3 /repo/scripts/lib/tuna-portal-capture-client.py "/out/$decision.png" "$decision" >"/out/$decision.log" 2>&1 & client=$!
    python3 /repo/scripts/lib/tuna-portal-consent.py "/out/a11y-$decision.json" "$decision"
    wait "$client"
done
[ -s /out/grant.png ] && [ -s /out/disconnect.png ] && [ ! -f /out/cancel.png ]
# One window, picked by title in the genuine window picker while the green
# Portal Proof window stays open beside it. A shared window's app exiting ends
# the cast: the portal closes the caller's session (#590).
window_title='Portal Window Source'
python3 /repo/scripts/lib/tuna-test-window.py "$window_title" '#d824a1' >/out/window-source.log 2>&1 & window_pid=$!
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/window-cancel.png cancel --window >/out/window-cancel.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-window-cancel.json cancel --kind screencast
wait "$client"
[ ! -e /out/window-cancel.png ]
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/window-grant.png window-close --window >/out/window-grant.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-window-grant.json grant --kind screencast --window-title "$window_title"
end=$((SECONDS + 30))
until [ -s /out/window-grant.active ] && jq -e '.capture_streams == 1' "$TUNA_COMPOSITOR_STATE" >/dev/null; do
    [ "$SECONDS" -lt "$end" ] || { cat /out/window-grant.log; echo 'timed out waiting for the active window capture stream' >&2; exit 1; }
    sleep .1
done
python3 /repo/tests/portal-reference/window_frame.py /out/window-grant.png > /out/window-frame.json
kill "$window_pid"
touch /out/window-grant.revoke
# The window's app went by this SIGTERM, not on its own before it.
status=0
wait "$window_pid" || status=$?
[ "$status" -eq 143 ]
wait "$client"
# Losing the trusted backend process revokes the compositor grant itself.
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/backend-disconnect.png backend-disconnect >/out/backend-disconnect.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-backend-disconnect.json grant
end=$((SECONDS + 30))
until [ -s /out/backend-disconnect.active ]; do [ "$SECONDS" -lt "$end" ] || { echo 'timed out waiting for the active backend-disconnect capture stream' >&2; exit 1; }; sleep .1; done
kill "$portal_backend_pid"
touch /out/backend-disconnect.revoke
wait "$client"
/usr/libexec/xdg-desktop-portal-gnome --replace >/out/backend-restarted.log 2>&1 & portal_backend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.impl.portal.desktop.gnome org.freedesktop.impl.portal.ScreenCast /out/backend-restarted-ready.json --pid "$portal_backend_pid"
/usr/libexec/xdg-desktop-portal --replace >/out/frontend-restarted.log 2>&1 & portal_frontend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.portal.Desktop org.freedesktop.portal.ScreenCast /out/frontend-restarted-ready.json --pid "$portal_frontend_pid"
# A lock takes the color picker down without a color, and a locked session
# opens none. The screenshot UI and the picker exclude each other, so this is
# a lock of its own; the password ends it.
python3 /repo/scripts/lib/tuna-portal-pick-color.py /out/color-revoke revoke >/out/color-revoke.log 2>&1 & color_client=$!
end=$((SECONDS + 15))
until [ -s /out/color-revoke.picking ]; do [ "$SECONDS" -lt "$end" ] || { cat /out/color-revoke.log; echo 'timed out waiting for the color picker before the lock' >&2; exit 1; }; sleep .1; done
gdbus call --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver --method org.gnome.ScreenSaver.SetActive true >/out/color-lock.log
wait "$color_client" || { cat /out/color-revoke.log; exit 1; }
python3 /repo/scripts/lib/tuna-portal-pick-color.py /out/color-locked locked >/out/color-locked.log 2>&1 || { cat /out/color-locked.log; exit 1; }
sleep 1
xdotool search --onlyvisible --name '^Smithay' windowfocus --sync
# The first key lifts the clock curtain and is the password's first letter.
xdotool type --delay 30 p
sleep .3
xdotool type --delay 30 ortalproof
xdotool key Return
end=$((SECONDS + 15))
until jq -e '.locked | not' "$TUNA_COMPOSITOR_STATE" >/dev/null && [ "$(gdbus call --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver --method org.gnome.ScreenSaver.GetActive)" = '(false,)' ]; do [ "$SECONDS" -lt "$end" ] || { scrot /out/color-unlock-failed.png; echo 'timed out unlocking after the color picker lock' >&2; exit 1; }; sleep .1; done
# Keep a genuine external portal stream active across the lock transition.
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/lock-grant.png revoke >/out/lock-grant.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-lock-grant.json grant
end=$((SECONDS + 30))
until [ -s /out/lock-grant.active ] && jq -e '.capture_streams > 0 and (.locked | not)' "$TUNA_COMPOSITOR_STATE" >/dev/null; do [ "$SECONDS" -lt "$end" ] || { echo 'timed out waiting for an active capture stream before the lock' >&2; exit 1; }; sleep .1; done
# The same lock closes a screenshot UI an app is waiting on: the screen it
# froze is not delivered.
python3 /repo/scripts/lib/tuna-portal-screenshot-client.py /out/screenshot-interactive-revoke.png interactive-revoke >/out/screenshot-interactive-revoke.log 2>&1 & shot_client=$!
end=$((SECONDS + 15))
until [ -s /out/screenshot-interactive-revoke.waiting ] && jq -e 'any(.layers[]; .namespace == "tuna-screenshot-ui")' "$TUNA_COMPOSITOR_STATE" >/dev/null; do [ "$SECONDS" -lt "$end" ] || { cat /out/screenshot-interactive-revoke.log; echo 'timed out waiting for the screenshot UI before the lock' >&2; exit 1; }; sleep .1; done
gdbus call --session --dest org.gnome.ScreenSaver --object-path /org/gnome/ScreenSaver --method org.gnome.ScreenSaver.SetActive true >/out/lock.log
end=$((SECONDS + 5))
touch /out/lock-grant.revoke
wait "$client"
until jq -e '.locked and .capture_streams == 0' "$TUNA_COMPOSITOR_STATE" >/dev/null; do [ "$SECONDS" -lt "$end" ] || { echo 'timed out waiting for the lock to revoke the capture streams' >&2; exit 1; }; sleep .1; done
wait "$shot_client"
python3 /repo/scripts/lib/tuna-capture-security-client.py > /out/locked-denial.log
python3 /repo/scripts/lib/tuna-portal-screenshot-client.py /out/screenshot-locked.png locked >/out/screenshot-locked.log 2>&1
python3 /repo/scripts/lib/tuna-portal-screenshot-client.py /out/screenshot-interactive-locked.png interactive-locked >/out/screenshot-interactive-locked.log 2>&1
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/locked.png locked >/out/locked.log 2>&1 & client=$!
sleep 2
if [ ! -f /out/locked.response.json ]; then python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-locked.json grant; fi
wait "$client"
[ ! -f /out/locked.png ]
pw-dump > /out/locked-pipewire.json
jq -e 'all(.[]; .type != "PipeWire:Interface:Node" or (.info.props["node.name"] // "" | contains("tuna-screen-cast") | not))' /out/locked-pipewire.json >/dev/null
printf '%s\n' 'GNOME51 genuine portal: Screenshot Access Deny/Allow/readable1280x800PNG and authenticated locked false-result completion with empty URI/unchanged images; untrusted/spoof denial, ScreenCast picker Cancel, Share/FD/frame, foreign owner rejection, Close and client/backend-disconnect/node removal, active external stream revoked on lock, locked denial' > /out/assertions.txt
# The GTK3 journey above runs under set -e: reaching here means all of it passed.
{
    printf '%s\n' 'V-GTK3-PORTAL pass GTK3 app FileChooser opens, is parented to the app window and returns a file through the real GNOME/Nautilus portal (six live journeys, revoked-handle negative)'
    printf '%s\n' 'V-PORTAL-INTERACTIVE pass an interactive Screenshot request through the installed GNOME 51 portal opens the screenshot UI: Escape returns no URI or file, a dragged area returns exactly the pixels on screen there, a lock closes the waiting UI without a picture and a locked session returns nothing'
    printf '%s\n' 'V-PORTAL-WINDOW-CAST pass a window-only ScreenCast request through the installed GNOME 51 portal: Cancel answers response 1 without a stream; the window picked by title is shared as exactly one window stream whose decoded frame shows that window and not the other one; when its app exits, the caller hears Session.Closed and the PipeWire node goes'
} >> /out/assertions.txt
[ -z "$(find "$XDG_RUNTIME_DIR/tuna-screenshot-outputs" -mindepth 1)" ] || { echo 'pictures of the screen left behind' >&2; exit 1; }
printf '%s\n' 'V-PORTAL-PICK-COLOR pass PickColor through the installed GNOME 51 portal answers nothing before a click; a click returns the color the screen had at that point (two points, within 1/255), Escape gives response 1 without a color, a lock closes the picker without a color, a locked session shows no picker, and no picture of the screen is left behind' >> /out/assertions.txt
