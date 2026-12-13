#!/usr/bin/env bash
set -euo pipefail
PORTAL_PREFIX="${PORTAL_PREFIX:-/opt/tuna-portal-gnome52}"
if [ "$(id -u)" -eq 0 ]; then
    [ -x "$PORTAL_PREFIX/usr/libexec/xdg-desktop-portal-gnome" ] || {
        echo "missing cached GNOME 52 xdg-desktop-portal-gnome under $PORTAL_PREFIX" >&2
        exit 1
    }
    expected_sha="$(jq -r '.binary_sha256' "$PORTAL_PREFIX/tuna-portal-build.json")"
    actual_sha="$(sha256sum "$PORTAL_PREFIX/usr/libexec/xdg-desktop-portal-gnome" | awk '{print $1}')"
    [ "$expected_sha" = "$actual_sha" ] || {
        echo "cached xdg-desktop-portal-gnome SHA-256 mismatch" >&2
        exit 1
    }
    install -o 0 -g 0 -m 0755 "$PORTAL_PREFIX/usr/libexec/xdg-desktop-portal-gnome" /usr/libexec/xdg-desktop-portal-gnome
    if [ -f "$PORTAL_PREFIX/usr/share/xdg-desktop-portal/portals/gnome.portal" ]; then
        install -o 0 -g 0 -m 0644 "$PORTAL_PREFIX/usr/share/xdg-desktop-portal/portals/gnome.portal" /usr/share/xdg-desktop-portal/portals/gnome.portal
    fi
    if [ -d "$PORTAL_PREFIX/usr/share/glib-2.0/schemas" ]; then
        cp -a "$PORTAL_PREFIX/usr/share/glib-2.0/schemas/." /usr/share/glib-2.0/schemas/
        glib-compile-schemas /usr/share/glib-2.0/schemas
    fi
    grep -qa 'pipewire-stream-added-v2' /usr/libexec/xdg-desktop-portal-gnome
    cp "$PORTAL_PREFIX/tuna-portal-build.json" /out/portal-build.json
    chown -R --no-dereference tuna-proof:tuna-proof /out
    exec env -u TUNA_PORTAL52_BUS -u DBUS_SESSION_BUS_ADDRESS runuser -u tuna-proof -- "$0"
fi

if [ -z "${TUNA_PORTAL52_BUS:-}" ]; then
    TUNA_PORTAL52_BUS=1 exec dbus-run-session -- "$0"
fi
[ "$(id -u)" -eq 1000 ] || { echo 'ordinary fixture UID required' >&2; exit 1; }

export DISPLAY=:99 XDG_RUNTIME_DIR=/out/runtime XDG_CONFIG_HOME=/out/config XDG_DATA_HOME=/out/data XDG_STATE_HOME=/out/state
export XDG_PICTURES_DIR=/out/pictures
export XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=memory LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=atspi
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/xdg-desktop-portal" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_PICTURES_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
cp /repo/packaging/marlin/tuna-portals.conf "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"

pids=""
cleanup() {
    for pid in $pids; do
        kill "$pid" 2>/dev/null || true
    done
    for pid in $pids; do
        wait "$pid" 2>/dev/null || true
    done
}
trap cleanup EXIT

Xvfb :99 -screen 0 1280x800x24 -ac -nolisten tcp >/out/xvfb.log 2>&1 & pids="$pids $!"
sleep 1
pipewire >/out/pipewire.log 2>&1 & pids="$pids $!"
sleep 1
wireplumber >/out/wireplumber.log 2>&1 & pids="$pids $!"
export WAYLAND_DISPLAY=portal52-proof GDK_BACKEND=wayland
dbus-update-activation-environment DISPLAY WAYLAND_DISPLAY GDK_BACKEND GTK_A11Y XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME
export TUNA_COMPOSITOR_STATE=/out/compositor-state.json
env -u WAYLAND_DISPLAY /candidate/usr/bin/tuna-compositor --backend winit --socket portal52-proof --width 1280 --height 800 --shell-bin /candidate/usr/bin/tuna-shell-gtk >/out/compositor.log 2>&1 & pids="$pids $!"
end=$((SECONDS + 30))
until [ -S "$XDG_RUNTIME_DIR/portal52-proof" ] && [ -s "$TUNA_COMPOSITOR_STATE" ]; do
    [ "$SECONDS" -lt "$end" ] || { cat /out/compositor.log >&2; exit 1; }
    sleep .1
done

python3 /repo/scripts/lib/tuna-test-window.py 'Portal 52 Proof' '#3584e4' >/out/window.log 2>&1 & pids="$pids $!"
python3 /repo/scripts/lib/tuna-a11y-dump.py tuna-shell-gtk /out/a11y-shell.json 30
sleep 1

/usr/libexec/xdg-desktop-portal-gnome --replace >/out/backend.log 2>&1 & portal_backend_pid=$!
pids="$pids $portal_backend_pid"
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.impl.portal.desktop.gnome org.freedesktop.impl.portal.ScreenCast /out/backend-ready.json --pid "$portal_backend_pid"
/usr/libexec/xdg-desktop-portal --replace >/out/frontend.log 2>&1 & portal_frontend_pid=$!
pids="$pids $portal_frontend_pid"
python3 /repo/scripts/lib/tuna-portal-ready.py org.freedesktop.portal.Desktop org.freedesktop.portal.ScreenCast /out/frontend-ready.json --pid "$portal_frontend_pid"

python3 /proof/verify.py /out/grant.png /out/assertions.txt >/out/verify.log 2>&1 & client=$!
python3 /repo/scripts/lib/tuna-portal-consent.py /out/a11y-grant.json grant --request-exit /out/verify.exit
wait "$client"
[ -s /out/grant.png ]
grep -q '^G-PORTAL-GNOME52-SERIAL pass ' /out/assertions.txt
