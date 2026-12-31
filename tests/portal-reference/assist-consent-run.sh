#!/usr/bin/env bash
set -euo pipefail
# G-ASSIST-CONSENT, G-ASSIST-VIEW and G-ASSIST-CONTROL-CONSENT (ADR 0028 steps 3
# and 4b-ii, ADR 0030 step 2b, #1825): attended help asks the installed portal
# for the screen only after Allow and for control only after AnswerControl, and
# every ending withdraws both.
if [ "$(id -u)" -eq 0 ]; then
    # tuna-assisted listens only on a local network. The container has none
    # (--network=none), so it gets a veth pair of its own, as
    # scripts/tuna-assist-installed-netns makes.
    ip link add lan0 type veth peer name lan1
    ip addr add 10.232.0.2/24 brd + dev lan0
    ip link set lan0 up
    ip link set lan1 up
    ip route add default dev lan0
    # The routing sends Access to the GTK shell's Tuna backend, which passes it on to the GTK
    # backend (ADR 0034), so the dialogs answered below are still GTK's.
    install -Dm0644 /repo/share/xdg-desktop-portal/portals/tuna.portal \
        /usr/share/xdg-desktop-portal/portals/tuna.portal
    chown -R --no-dereference tuna-proof:tuna-proof /out
    status=0
    env -u TUNA_ASSIST_BUS -u DBUS_SESSION_BUS_ADDRESS runuser -u tuna-proof -- "$0" || status=$?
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
if [ -z "${TUNA_ASSIST_BUS:-}" ]; then TUNA_ASSIST_BUS=1 exec dbus-run-session -- "$0"; fi
[ "$(id -u)" -eq 1000 ] || { echo 'ordinary fixture UID required' >&2; exit 1; }
[ -x /candidate/usr/bin/tuna-assisted ] && [ -x /candidate/proof/assist-net-proof-side ] ||
    { echo 'the packaged tuna-assisted and the built assist-net-proof-side are required' >&2; exit 1; }
id > /out/session-identity.txt
export DISPLAY=:99 XDG_RUNTIME_DIR=/out/runtime XDG_CONFIG_HOME=/out/config XDG_DATA_HOME=/out/data XDG_STATE_HOME=/out/state
export XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=memory LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=atspi
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/xdg-desktop-portal" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
chmod 700 "$XDG_RUNTIME_DIR"
cp /repo/packaging/marlin/tuna-portals.conf "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
rpm -q xdg-desktop-portal-gnome xdg-desktop-portal pipewire wireplumber > /out/runtime-versions.txt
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
export WAYLAND_DISPLAY=assist-proof GDK_BACKEND=wayland
dbus-update-activation-environment DISPLAY WAYLAND_DISPLAY GDK_BACKEND GTK_A11Y XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME
export TUNA_COMPOSITOR_STATE=/out/compositor-state.json
env -u WAYLAND_DISPLAY /candidate/usr/bin/tuna-compositor --backend winit --socket assist-proof --width 1280 --height 800 --shell-bin /candidate/usr/bin/tuna-shell-gtk >/out/compositor.log 2>&1 & compositor_pid=$!
end=$((SECONDS + 30))
until [ -S "$XDG_RUNTIME_DIR/assist-proof" ] && [ -s "$TUNA_COMPOSITOR_STATE" ]; do [ "$SECONDS" -lt "$end" ] || { echo 'timed out waiting for the compositor socket and state file' >&2; exit 1; }; sleep .1; done
# The picture G-ASSIST-VIEW looks for in the decoded frames. It is the only window:
# a second 640x420 one would be placed 50 px down and right of it (CASCADE_STEP) and
# cover all but a strip of it (run 51964054803, 18/1000 magenta, #3394).
TUNA_TEST_SOLID_BACKGROUND=1 TUNA_TEST_INPUT_LOG=/out/window-input.log python3 /repo/scripts/lib/tuna-test-window.py 'Assist View' '#ff00ff' >/out/view-window.log 2>&1 &
python3 /repo/scripts/lib/tuna-a11y-dump.py tuna-shell-gtk /out/a11y-shell.json 30
/usr/libexec/xdg-desktop-portal-gnome --replace >/out/backend.log 2>&1 & portal_backend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.impl.portal.desktop.gnome org.freedesktop.impl.portal.ScreenCast /out/backend-ready.json --pid "$portal_backend_pid"
/usr/libexec/xdg-desktop-portal-gtk >/out/gtk-backend.log 2>&1 &
/usr/libexec/xdg-desktop-portal --replace >/out/frontend.log 2>&1 & portal_frontend_pid=$!
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.portal.Desktop org.freedesktop.portal.ScreenCast /out/frontend-ready.json --pid "$portal_frontend_pid"
python3 /repo/scripts/lib/tuna-assist-consent-proof.py /out /candidate/usr/bin/tuna-assisted /candidate/proof/assist-net-proof-side >/out/journey-assist.log 2>&1 ||
    { cat /out/journey-assist.log; exit 1; }
cat /out/journey-assist.log
