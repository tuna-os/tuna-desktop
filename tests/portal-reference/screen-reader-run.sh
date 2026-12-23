#!/usr/bin/env bash
set -euo pipefail
# The Screen Reader switch of stock GNOME 51 Settings, with Fedora's Orca in a
# nested session (#352). See stock-screen-reader.md.
if [ "$(id -u)" -eq 0 ]; then
    # A real isolated system bus, without fabricated service implementations.
    mkdir -p /run/dbus
    dbus-daemon --system --fork --nopidfile
    chown -R --no-dereference tuna-proof:tuna-proof /out
    status=0
    env -u DBUS_SESSION_BUS_ADDRESS -u TUNA_SCREEN_READER_BUS runuser -u tuna-proof -- "$0" || status=$?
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
if [ -z "${TUNA_SCREEN_READER_BUS:-}" ]; then TUNA_SCREEN_READER_BUS=1 exec dbus-run-session -- "$0"; fi
[ "$(id -u)" -eq 1000 ]
export HOME=/out/home DISPLAY=:99 XDG_RUNTIME_DIR=/out/runtime XDG_CONFIG_HOME=/out/config XDG_DATA_HOME=/out/data XDG_STATE_HOME=/out/state XDG_CACHE_HOME=/out/cache
export XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=dconf LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=atspi LANG=C.UTF-8 LC_ALL=C.UTF-8
mkdir -p "$HOME" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/speech-dispatcher/modules" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME" /out/speechd
chmod 700 "$XDG_RUNTIME_DIR"
id > /out/session-identity.txt
rpm -q orca speech-dispatcher gnome-control-center gtk4 libadwaita at-spi2-core > /out/runtime-versions.txt
[ "$(rpm -q --qf '%{VERSION}' orca | cut -d. -f1)" = 51 ]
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
        [ "$SECONDS" -lt "$end" ] || { echo "stock screen reader: $label" >&2; exit 1; }
        sleep .1
    done
}
shell_gone() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gnome.Shell | grep -q false
}
session_ready() { [ -S "$XDG_RUNTIME_DIR/screen-reader-proof" ] && [ -s "$TUNA_COMPOSITOR_STATE" ]; }
# Without --screen-reader a nested session never runs Orca.
start_session() { # PHASE
    env -u WAYLAND_DISPLAY /candidate/usr/bin/tuna-compositor --backend winit --screen-reader --socket screen-reader-proof --width 1280 --height 800 --shell-bin /candidate/usr/bin/tuna-shell-gtk > "/out/compositor-$1.log" 2>&1 & compositor_pid=$!
    until_ok "$1: the compositor did not start" 30 session_ready
}
journey() { # PHASE
    python3 /repo/scripts/lib/tuna-stock-screen-reader-proof.py "$1" > "/out/journey-$1.log" 2>&1 || { cat "/out/journey-$1.log" >&2; exit 1; }
}

# As in scripts/tuna-orca-speech-proof: one generic module whose "synthesis"
# appends the utterance to spoken.log, UTF-8 throughout, no audio device.
cat > "$XDG_CONFIG_HOME/speech-dispatcher/speechd.conf" <<'CONF'
LogLevel 3
LogDir "/out/speechd"
AudioOutputMethod "alsa"
AddModule "tunalog" "sd_generic" "tunalog.conf"
DefaultModule tunalog
DefaultLanguage "en"
CONF
cat > "$XDG_CONFIG_HOME/speech-dispatcher/modules/tunalog.conf" <<'CONF'
GenericExecuteSynth "printf '%s\\n' \'$DATA\' >> /out/spoken.log"
GenericLanguage "en" "en" "UTF-8"
GenericDefaultCharset "UTF-8"
AddVoice "en" "MALE1" "tuna"
DefaultVoice "tuna"
CONF
printf 'pcm.!default { type null }\nctl.!default { type null }\n' > "$HOME/.asoundrc"
: > /out/spoken.log

Xvfb :99 -screen 0 1280x800x24 -ac -nolisten tcp >/out/xvfb.log 2>&1 &
until_ok 'Xvfb did not start' 15 xdotool getdisplaygeometry
export WAYLAND_DISPLAY=screen-reader-proof GDK_BACKEND=wayland
export TUNA_COMPOSITOR_STATE=/out/compositor-state.json
dbus-update-activation-environment HOME DISPLAY WAYLAND_DISPLAY GDK_BACKEND GTK_A11Y GSETTINGS_BACKEND XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME LANG LC_ALL
# Started here it outlives each Orca, as the systemd user service does.
# Autospawned, it would die with the first Orca's process group.
speech-dispatcher --run-single --timeout 0 > /out/speechd-server.log 2>&1 &
until_ok 'speech-dispatcher did not open its socket' 15 test -S "$XDG_RUNTIME_DIR/speech-dispatcher/speechd.sock"
start_session initial
journey initial

# End the session: the compositor takes its Orca with it.
python3 /repo/scripts/lib/tuna-portal-artifact-retire.py "$$" "$compositor_pid" > /out/initial-process-retirement.json
wait "$compositor_pid"
until_ok 'the first shell kept its bus name' 15 shell_gone
# Once their actual owner is gone, remove its private stale files.
rm -rf "$XDG_RUNTIME_DIR"/screen-reader-proof{,.lock} "$TUNA_COMPOSITOR_STATE"

# The same configuration directory; nothing sets the preference again.
start_session restarted
journey restarted
printf '%s\n' 'V-STOCK-SCREEN-READER pass real keys on the Screen Reader switch of the unmodified GNOME 51 Settings Seeing page start the distribution Orca 51 as the compositor'\''s own child with the KeyboardMonitor owned, and it speaks learn mode; after a restart of the desktop a new Orca starts and speaks with nobody touching the setting and the reopened page shows the switch on; real keys then turn it off and that Orca exits; nested packaged session with Fedora 45'\''s Orca, not the shipped image' > /out/assertions.txt
