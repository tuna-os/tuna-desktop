#!/usr/bin/env bash
set -euo pipefail
# Custom shortcuts through the window of stock GNOME 51 Settings, run by
# Fedora's gsd-media-keys in a nested session (#346). See stock-custom-shortcuts.md.
if [ "$(id -u)" -eq 0 ]; then
    # A real isolated system bus, without fabricated service implementations.
    mkdir -p /run/dbus
    dbus-daemon --system --fork --nopidfile
    chown -R --no-dereference tuna-proof:tuna-proof /out
    status=0
    env -u DBUS_SESSION_BUS_ADDRESS -u TUNA_CUSTOM_SHORTCUTS_BUS runuser -u tuna-proof -- "$0" || status=$?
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
if [ -z "${TUNA_CUSTOM_SHORTCUTS_BUS:-}" ]; then TUNA_CUSTOM_SHORTCUTS_BUS=1 exec dbus-run-session -- "$0"; fi
[ "$(id -u)" -eq 1000 ]
export HOME=/out/home DISPLAY=:99 XDG_RUNTIME_DIR=/out/runtime XDG_CONFIG_HOME=/out/config XDG_DATA_HOME=/out/data XDG_STATE_HOME=/out/state XDG_CACHE_HOME=/out/cache
export XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=dconf LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=atspi LANG=C.UTF-8 LC_ALL=C.UTF-8
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME" /out/bin
chmod 700 "$XDG_RUNTIME_DIR"
id > /out/session-identity.txt
rpm -q gnome-settings-daemon gnome-control-center gtk4 libadwaita at-spi2-core > /out/runtime-versions.txt
[ "$(rpm -q --qf '%{VERSION}' gnome-settings-daemon | cut -d. -f1)" = 51 ]
[ "$(rpm -q --qf '%{VERSION}' gnome-control-center | cut -d. -f1)" = 51 ]
rpm -V gnome-control-center > /out/settings-package-verify.txt
cleanup() {
    local status=$? retirement=0 pid
    local -a children
    trap - EXIT
    # Snapshot current direct jobs, excluding the already-reaped first session.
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

# until_ok LABEL SECONDS COMMAND...: poll COMMAND, or fail naming LABEL.
until_ok() {
    local label=$1 end=$((SECONDS + $2))
    shift 2
    until "$@" >/dev/null 2>&1; do
        [ "$SECONDS" -lt "$end" ] || { echo "stock custom shortcuts: $label" >&2; exit 1; }
        sleep .1
    done
}
shell_gone() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gnome.Shell | grep -q false
}
shell_running() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gnome.Shell | grep -q true
}
session_ready() { [ -S "$XDG_RUNTIME_DIR/custom-shortcuts-proof" ] && [ -s "$TUNA_COMPOSITOR_STATE" ]; }
start_session() { # PHASE
    env -u WAYLAND_DISPLAY /candidate/usr/bin/tuna-compositor --backend winit --socket custom-shortcuts-proof --width 1280 --height 800 --shell-bin /candidate/usr/bin/tuna-shell-gtk > "/out/compositor-$1.log" 2>&1 & compositor_pid=$!
    until_ok "$1: the compositor did not start" 30 session_ready
    until_ok "$1: the shell did not take its bus name" 30 shell_running
    # libgvc keeps retrying without a sound server, which no shortcut here needs.
    env -u DISPLAY /usr/libexec/gsd-media-keys --verbose > "/out/gsd-media-keys-$1.log" 2>&1 & gsd_pid=$!
}
journey() { # PHASE
    python3 /repo/scripts/lib/tuna-stock-custom-shortcuts-proof.py "$1" "$gsd_pid" > "/out/journey-$1.log" 2>&1 || { cat "/out/journey-$1.log" >&2; exit 1; }
}

# The commands of the two shortcuts: each appends its own name.
for probe in probe-one probe-two; do
    printf '#!/bin/sh\necho %s >> /out/ran.txt\n' "$probe" > "/out/bin/$probe"
    chmod +x "/out/bin/$probe"
done
: > /out/ran.txt

Xvfb :99 -screen 0 1280x800x24 -ac -nolisten tcp >/out/xvfb.log 2>&1 &
until_ok 'Xvfb did not start' 15 xdotool getdisplaygeometry
export WAYLAND_DISPLAY=custom-shortcuts-proof GDK_BACKEND=wayland
export TUNA_COMPOSITOR_STATE=/out/compositor-state.json
dbus-update-activation-environment HOME DISPLAY WAYLAND_DISPLAY GDK_BACKEND GTK_A11Y GSETTINGS_BACKEND XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME LANG LC_ALL
# Records which chords gsd-media-keys has grabbed from the shell.
python3 /repo/scripts/lib/gsd-media-keys-bus.py monitor /out/bus.jsonl /out/bus-ready 1500 > /out/bus-monitor.log 2>&1 &
until_ok 'the session bus monitor did not start' 15 test -s /out/bus-ready
start_session initial
journey initial

# End the session: gsd-media-keys first, then the compositor with its shell.
python3 /repo/scripts/lib/tuna-portal-artifact-retire.py "$$" "$compositor_pid" "$gsd_pid" > /out/initial-process-retirement.json
wait "$gsd_pid" || true
wait "$compositor_pid"
until_ok 'the first shell kept its bus name' 15 shell_gone
# Once their actual owner is gone, remove its private stale files.
rm -rf "$XDG_RUNTIME_DIR"/custom-shortcuts-proof{,.lock} "$TUNA_COMPOSITOR_STATE"

# The same configuration directory; nothing sets the shortcuts again.
start_session restarted
journey restarted
printf '%s\n' 'V-STOCK-CUSTOM-SHORTCUTS pass real keys in the Custom Shortcuts page of the unmodified GNOME 51 Settings add a shortcut whose chord Settings captures itself, change its chord, and give that chord to a second shortcut after the conflict is shown; each press then runs exactly the current command once through gsd-media-keys 51 and the shell'\''s grabs, and a replaced chord runs nothing; after a restart of Settings, gsd-media-keys and the desktop the saved shortcut runs with nobody touching the setting and Settings still lists it; Remove ends it and drops its path; nested packaged session with Fedora 45'\''s Settings and gsd-media-keys, not the shipped image' > /out/assertions.txt
