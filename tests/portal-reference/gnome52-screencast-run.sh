#!/usr/bin/env bash
set -euo pipefail
# xdg-desktop-portal-gnome 52 (Containerfile.gnome52) waits only for
# PipeWireStreamAddedV2 and hands apps the node's serial (#1636).
if [ "$(id -u)" -eq 0 ]; then
    # The routing sends Access to the GTK shell's Tuna backend, which passes it on to the GTK
    # backend (ADR 0034), so the dialogs answered below are still GTK's.
    install -Dm0644 /repo/share/xdg-desktop-portal/portals/tuna.portal \
        /usr/share/xdg-desktop-portal/portals/tuna.portal
    chown -R --no-dereference tuna-proof:tuna-proof /out
    status=0
    env -u TUNA_PORTAL52_BUS -u DBUS_SESSION_BUS_ADDRESS runuser -u tuna-proof -- "$0" || status=$?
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
if [ -z "${TUNA_PORTAL52_BUS:-}" ]; then TUNA_PORTAL52_BUS=1 exec dbus-run-session -- "$0"; fi
[ "$(id -u)" -eq 1000 ] || { echo 'ordinary fixture UID required' >&2; exit 1; }
id > /out/session-identity.txt
export DISPLAY=:99 XDG_RUNTIME_DIR=/out/runtime XDG_CONFIG_HOME=/out/config XDG_DATA_HOME=/out/data XDG_STATE_HOME=/out/state
export XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=memory LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=atspi
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/xdg-desktop-portal" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
chmod 700 "$XDG_RUNTIME_DIR"
cp /repo/packaging/marlin/tuna-portals.conf "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
{
    rpm -q xdg-desktop-portal pipewire wireplumber gtk4 libadwaita
    printf 'xdg-desktop-portal-gnome %s\n' "$(cat /usr/share/xdg-desktop-portal-gnome-commit)"
} > /out/runtime-versions.txt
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
export WAYLAND_DISPLAY=portal52-proof GDK_BACKEND=wayland
dbus-update-activation-environment DISPLAY WAYLAND_DISPLAY GDK_BACKEND GTK_A11Y XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME
export TUNA_COMPOSITOR_STATE=/out/compositor-state.json
env -u WAYLAND_DISPLAY /candidate/usr/bin/tuna-compositor --backend winit --socket portal52-proof --width 1280 --height 800 --shell-bin /candidate/usr/bin/tuna-shell-gtk >/out/compositor.log 2>&1 & compositor_pid=$!
end=$((SECONDS + 30))
until [ -S "$XDG_RUNTIME_DIR/portal52-proof" ] && [ -s "$TUNA_COMPOSITOR_STATE" ]; do [ "$SECONDS" -lt "$end" ] || exit 1; sleep .1; done
export WAYLAND_DISPLAY=portal52-proof GDK_BACKEND=wayland
python3 /repo/scripts/lib/tuna-test-window.py 'Portal Proof' '#3584e4' >/out/window.log 2>&1 &
/usr/libexec/xdg-desktop-portal-gnome --replace >/out/backend.log 2>&1 & portal_backend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.impl.portal.desktop.gnome org.freedesktop.impl.portal.ScreenCast /out/backend-ready.json --pid "$portal_backend_pid"
/usr/libexec/xdg-desktop-portal-gtk >/out/gtk-backend.log 2>&1 &
/usr/libexec/xdg-desktop-portal --replace >/out/frontend.log 2>&1 & portal_frontend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.portal.Desktop org.freedesktop.portal.ScreenCast /out/frontend-ready.json --pid "$portal_frontend_pid"
python3 /repo/scripts/lib/tuna-portal-capture-client.py /out/serial.png serial >/out/serial.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-serial.json grant
wait "$client" || { cat /out/serial.log; exit 1; }
[ -s /out/serial.png ]
[ -s /out/serial.serial.json ]
printf '%s\n' 'V-PORTAL52-SCREENCAST pass xdg-desktop-portal-gnome 52 starts a consented screen cast whose pipewire-serial is its PipeWire node object.serial, and the app reads a frame' > /out/assertions.txt
