#!/usr/bin/env bash
set -euo pipefail
# Stock GNOME 51 Settings' Sound panel on a private PipeWire (#1733). See
# stock-sound.md.
if [ "$(id -u)" -eq 0 ]; then
    # A real isolated system bus, without fabricated service implementations.
    mkdir -p /run/dbus
    dbus-daemon --system --fork --nopidfile
    chown -R --no-dereference tuna-proof:tuna-proof /out
    status=0
    env -u DBUS_SESSION_BUS_ADDRESS -u TUNA_SOUND_BUS runuser -u tuna-proof -- "$0" || status=$?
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
if [ -z "${TUNA_SOUND_BUS:-}" ]; then TUNA_SOUND_BUS=1 exec dbus-run-session -- "$0"; fi
[ "$(id -u)" -eq 1000 ]
# shellcheck source=tests/portal-reference/journey-report.sh
. /repo/tests/portal-reference/journey-report.sh
export DISPLAY=:99 XDG_RUNTIME_DIR=/out/runtime XDG_CONFIG_HOME=/out/config XDG_DATA_HOME=/out/data XDG_STATE_HOME=/out/state
export XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME GSETTINGS_BACKEND=keyfile LIBGL_ALWAYS_SOFTWARE=1 GTK_A11Y=atspi LC_ALL=C.UTF-8
mkdir -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
chmod 700 "$XDG_RUNTIME_DIR"
id > /out/session-identity.txt
rpm -q gnome-control-center pipewire pipewire-pulseaudio pipewire-utils wireplumber libcanberra-gtk3 libcanberra-backend-pulse gtk4 libadwaita at-spi2-core > /out/runtime-versions.txt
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
        [ "$SECONDS" -lt "$end" ] || { echo "stock sound: $label" >&2; exit 1; }
        sleep .1
    done
}
node_id() {
    pw-dump | jq -er --arg name "$1" '[.[] | select(.type == "PipeWire:Interface:Node" and .info.props["node.name"] == $name) | .id] | first // empty'
}
wireplumber_ready() { wpctl status | grep -q 'WirePlumber'; }
shell_gone() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.gnome.Shell | grep -q false
}
session_ready() { [ -S "$XDG_RUNTIME_DIR/sound-proof" ] && [ -s "$TUNA_COMPOSITOR_STATE" ]; }
create_node() { # NAME DESCRIPTION CLASS
    pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=$1 node.description=\"$2\" media.class=$3 object.linger=true audio.position=[FL FR] }" >> /out/pw-cli.log 2>&1
    until_ok "the node $1 never appeared" 10 node_id "$1"
}
# WirePlumber may still be setting a new node up, which undoes an early
# write: a level counts once it has held.
baseline_level() { # NAME LEVEL
    local id
    id=$(node_id "$1")
    wpctl set-volume "$id" "$2"
    sleep .5
    [ "$(wpctl get-volume "$id")" = "Volume: $2" ]
}
start_audio() { # PHASE
    pipewire > "/out/pipewire-$1.log" 2>&1 & pipewire_pid=$!
    until_ok "$1: PipeWire did not open its socket" 15 test -S "$XDG_RUNTIME_DIR/pipewire-0"
    wireplumber > "/out/wireplumber-$1.log" 2>&1 & wireplumber_pid=$!
    until_ok "$1: WirePlumber did not connect" 15 wireplumber_ready
    pipewire-pulse > "/out/pipewire-pulse-$1.log" 2>&1 & pulse_pid=$!
    until_ok "$1: pipewire-pulse did not open its socket" 15 test -S "$XDG_RUNTIME_DIR/pulse/native"
    create_node tuna-sound-first-sink 'Tuna First Speakers' Audio/Sink
    create_node tuna-sound-second-sink 'Tuna Second Speakers' Audio/Sink
    create_node tuna-sound-first-source 'Tuna First Microphone' Audio/Source
    create_node tuna-sound-second-source 'Tuna Second Microphone' Audio/Source
}
# An ordinary PulseAudio client playing a tone, as Settings lists it.
start_app() { # NAME DESCRIPTION
    gst-launch-1.0 -q audiotestsrc is-live=true ! audio/x-raw,channels=2 ! pulsesink client-name="$2" stream-properties="props,node.name=$1" > "/out/$1.log" 2>&1 & app_pids+=("$!")
    until_ok "the stream $1 never appeared" 15 node_id "$1"
}
start_session() { # PHASE
    env -u WAYLAND_DISPLAY PATH="/out/bin:$PATH" /candidate/usr/bin/tuna-compositor --backend winit --socket sound-proof --width 1280 --height 800 --shell-bin /candidate/usr/bin/tuna-shell-gtk > "/out/compositor-$1.log" 2>&1 & compositor_pid=$!
    until_ok "$1: the compositor did not start" 30 session_ready
}

# The compositor's and shell's libcanberra player: a wrapper that logs one line
# of tab-separated arguments per event sound, then becomes the real player.
mkdir -p /out/bin
cat > /out/bin/canberra-gtk-play <<'CANBERRA'
#!/bin/sh
IFS="$(printf '\t')"
printf '%s\n' "$*" >> /out/canberra-calls
exec /usr/bin/canberra-gtk-play "$@"
CANBERRA
chmod +x /out/bin/canberra-gtk-play

Xvfb :99 -screen 0 1280x800x24 -ac -nolisten tcp >/out/xvfb.log 2>&1 &
sleep 1
export WAYLAND_DISPLAY=sound-proof GDK_BACKEND=wayland
export TUNA_COMPOSITOR_STATE=/out/compositor-state.json
dbus-update-activation-environment DISPLAY WAYLAND_DISPLAY GDK_BACKEND GTK_A11Y GSETTINGS_BACKEND XDG_SESSION_TYPE XDG_CURRENT_DESKTOP XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME LC_ALL
start_audio initial
# The baseline: the first pair is the default, and every level is distinct.
until_ok 'the first sink kept no baseline' 15 baseline_level tuna-sound-first-sink 0.30
until_ok 'the second sink kept no baseline' 15 baseline_level tuna-sound-second-sink 0.70
until_ok 'the first source kept no baseline' 15 baseline_level tuna-sound-first-source 0.40
until_ok 'the second source kept no baseline' 15 baseline_level tuna-sound-second-source 0.80
wpctl set-default "$(node_id tuna-sound-first-sink)"
wpctl set-default "$(node_id tuna-sound-first-source)"
app_pids=()
start_app tuna-sound-first-app 'Tuna First Player'
start_app tuna-sound-second-app 'Tuna Second Player'
until_ok 'the first stream kept no baseline' 15 baseline_level tuna-sound-first-app 0.50
until_ok 'the second stream kept no baseline' 15 baseline_level tuna-sound-second-app 0.90
start_session initial
python3 /repo/scripts/lib/tuna-stock-sound-proof.py initial > /out/journey-initial.log 2>&1 || { cat /out/journey-initial.log >&2; exit 1; }

# Stop the desktop, then the applications and the audio daemons: retirement is in reverse order.
python3 /repo/scripts/lib/tuna-portal-artifact-retire.py "$$" "$pipewire_pid" "$wireplumber_pid" "$pulse_pid" "${app_pids[@]}" "$compositor_pid" > /out/initial-process-retirement.json
wait "$compositor_pid"
for pid in "${app_pids[@]}" "$pulse_pid" "$wireplumber_pid" "$pipewire_pid"; do wait "$pid" || true; done
until_ok 'the first shell kept its bus name' 15 shell_gone
# Once their actual owners are gone, remove their private stale sockets.
rm -rf "$XDG_RUNTIME_DIR"/sound-proof{,.lock} "$XDG_RUNTIME_DIR"/pipewire-0{,-manager}{,.lock} "$XDG_RUNTIME_DIR/pulse" "$TUNA_COMPOSITOR_STATE"

# The same state directory and node names; no level or default is set again.
start_audio restarted
start_session restarted
python3 /repo/scripts/lib/tuna-stock-sound-proof.py restarted > /out/journey-restarted.log 2>&1 || { cat /out/journey-restarted.log >&2; exit 1; }
printf '%s\n' 'V-STOCK-SOUND-MIXER pass the unmodified GNOME 51 Settings Sound panel chooses the default output and input and sets the balance of null PipeWire devices, the shell slider follows, a playing application'\''s level on its Volume Levels page changes only that stream and neither a sink nor a second playing stream, an untouched panel changes nothing, the choices and channel volumes survive a restart of the desktop and audio daemons, and a vanished output falls back in both' \
    'V-STOCK-SOUND-BALANCE pass real arrow keys on the quick-settings volume slider scale both channels of a null output whose balance was set in stock Settings, so its loudest channel follows the slider and the balance stays, also after a move to zero and back, no other device or default changes, and the level and balance survive a restart of the desktop and audio daemons' \
    'V-STOCK-SOUND-ALERT-VOLUME pass real arrow keys on the System Sounds slider of the unmodified GNOME 51 Settings Volume Levels page set the level of the next compositor bell and the next shell notification sound, no device and no playing application stream changes, an untouched page changes nothing, and the level survives a restart of the desktop and audio daemons' \
    'V-STOCK-SOUND-ALERT pass an alert chosen with real keys on the unmodified GNOME 51 Settings Alert Sound page makes Settings write its __custom sound theme for that alert, one bell from a Wayland client then makes the compositor ask its player (the real one, behind a logging wrapper) for that theme exactly once, reopening the page and leaving it alone changes neither the setting nor a theme file, no device, stream or default changes, and the choice survives a restart of the desktop, whose first bell asks for the same theme and whose Settings shows the alert selected' > /out/assertions.txt

# Fade and Subwoofer, in the same session. Report-only until a CI run passes
# (#2365): a failure is a warning annotation and writes no assertion. To make the
# case blocking again, run it like the journeys above, whose failure exits 1.
report_only_journey /out/journey-surround.log /out/assertions.txt \
    'V-STOCK-SOUND-SURROUND pass with a six-channel null output chosen in the unmodified GNOME 51 Settings Sound panel, real arrow keys on its Fade slider lower only the front channels and the centre restores them, and on its Subwoofer slider lower only the LFE channel, the shell slider stays at the loudest channel after the fade, no other device or default changes, a stereo null output shows Balance but neither of those sliders, and an untouched panel changes nothing; null devices only, no hardware' \
    python3 /repo/scripts/lib/tuna-stock-sound-proof.py surround
