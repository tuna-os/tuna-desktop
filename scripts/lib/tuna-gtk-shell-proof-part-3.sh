# Sourced by tuna-gtk-shell-proof, in place, as part 3 of 4 of the
# full proof: from gnome-settings-daemon's grabs and the media keys through
# keybindings, IME, scrolling, workspaces, screenshots and casts,
# cursor scale, brightness and the transient-menu gates.
# Not a standalone script: it runs in the parent script's shell, with
# its variables, functions and traps. `--shard N` sources part N alone
# (after shard_enter_N); the full run sources all four in order.
# org.gnome.Shell for gnome-settings-daemon: a caller outside GNOME's
# allowlist is refused; the media-keys daemon's grab takes the key away
# from apps, fires AcceleratorActivated, and its ShowOSD shows the OSD.
accel_refused() { # accel_refused METHOD ARG...: an unlisted call gets AccessDenied
    accel_method="$1"
    shift
    reply="$(gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
        --method "org.gnome.Shell.$accel_method" "$@" 2>&1)" &&
        fail G-ACCEL "a caller outside the allowlist was let into $accel_method: $reply"
    case "$reply" in *AccessDenied*) ;; *) fail G-ACCEL "unexpected $accel_method denial: $reply" ;; esac
}
accel_refused GrabAccelerator "<Super>F9" 1 0
accel_refused ShowOSD "{'label': <'unlisted'>}"
accel_refused ShowApplications
ACCEL_MARKER="$ARTIFACTS/accel-marker"
rm -f "$ACCEL_MARKER"
"$PY" "$ROOT/scripts/lib/tuna-accel-probe.py" "$ACCEL_MARKER" >"$ARTIFACTS/accel.log" 2>&1 &
ACCEL_PID=$!
end=$(($(date +%s) + 10))
until grep -q grabbed "$ACCEL_MARKER" 2>/dev/null || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q "grabbed [1-9]" "$ACCEL_MARKER" 2>/dev/null ||
    fail G-ACCEL "the media-keys stand-in could not grab XF86AudioPlay"
xdotool key XF86AudioPlay
end=$(($(date +%s) + 5))
until grep -q activated "$ACCEL_MARKER" 2>/dev/null || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
grep -q "activated" "$ACCEL_MARKER" ||
    fail G-ACCEL "pressing the grabbed key fired no AcceleratorActivated"
sleep 0.5
scrot "$ARTIFACTS/24b-osd.png" >/dev/null
pass G-ACCEL "gnome-settings-daemon's grab fires on its key and its ShowOSD shows the OSD"
# The stand-in owns org.gnome.SettingsDaemon.MediaKeys, so while it runs the
# shell leaves the media keys to it. End it: the native proofs below run on
# the native bindings, as the nested preview (no gsd-media-keys) has them.
accel_off="$(log_mark)"
kill "$ACCEL_PID" 2>/dev/null || true
wait "$ACCEL_PID" 2>/dev/null || true
ACCEL_PID=""
log_wait "$accel_off" "tuna-shell-gtk: media keys: no gsd-media-keys, native volume and lock bindings" 10 ||
    fail G-MEDIA-VOLUME "the shell did not take the media keys back when the stand-in left"

# Native media actions work even without gsd-media-keys. These assert
# the actual asynchronous backend mutations, including GNOME's unmute rule.
touch "$TUNA_MEDIA_DIAGNOSTICS"
media_mark() { "$PY" "$ROOT/scripts/lib/media-causal-trace.py" "$ARTIFACTS" marker "$$" "$1"; }
media_mark begin
MEDIA_SHELL_PID="$(pgrep -P "$COMPOSITOR_PID" -x tuna-shell-gtk)" ||
    fail G-MEDIA-VOLUME "expected exactly one owned shell"
case "$MEDIA_SHELL_PID" in
    ''|0|*[!0-9]*) fail G-MEDIA-VOLUME "expected exactly one owned shell" ;;
esac
"$PY" - "$MEDIA_SHELL_PID" "$ARTIFACTS/media-completion-owner.json" <<'PY_MEDIA_OWNER'
import json, pathlib, sys
pid = int(sys.argv[1])
fields = (pathlib.Path('/proc') / str(pid) / 'stat').read_text().rsplit(')', 1)[1].split()
pathlib.Path(sys.argv[2]).write_text(json.dumps({'pid': pid, 'start_ticks': int(fields[19])}) + '\n')
PY_MEDIA_OWNER
MEDIA_SINCE=0
MEDIA_KIND=idle
media_wait() {
    policy="$(gsettings get org.gnome.desktop.sound allow-volume-above-100-percent)"
    "$PY" "$ROOT/scripts/lib/media-completion-barrier.py" --log "$LOG" \
        --pid "$MEDIA_SHELL_PID" --owner "$ARTIFACTS/media-completion-owner.json" \
        --since "$MEDIA_SINCE" --kind "$MEDIA_KIND" --policy "$policy" \
        --receipt "$ARTIFACTS/media-completion-last.json" ||
        fail G-MEDIA-VOLUME "actual owned key/clamp callbacks did not settle"
}
media_policy() {
    old_policy="$(gsettings get org.gnome.desktop.sound allow-volume-above-100-percent)"
    if [ "$old_policy" != "$1" ]; then
        MEDIA_SINCE="$("$PY" -c 'import time; print(time.monotonic_ns())')"
        MEDIA_KIND=clamp
    fi
    tuna_gsettings_set org.gnome.desktop.sound allow-volume-above-100-percent "$1"
    media_wait
}
media_key() {
    MEDIA_SINCE="$("$PY" -c 'import time; print(time.monotonic_ns())')"
    MEDIA_KIND=key
    xdotool key "$@"
    media_wait
}
media_baseline() {
    media_wait
    echo "$1" >"$VOLUME_FILE"
}
# Force one real settings callback before the first baseline; no value/idle
# inference and no dependency on incidental AudioUi monitor polling.
original_policy="$(gsettings get org.gnome.desktop.sound allow-volume-above-100-percent)"
if [ "$original_policy" = false ]; then media_policy true; else media_policy false; fi
media_policy "$original_policy"
media_baseline 0.40
echo 0 >"$VOLUME_MUTED_FILE"
media_key XF86AudioRaiseVolume
media_volume 0.4600 || fail G-MEDIA-VOLUME "volume up did not apply the 6% step"
media_key XF86AudioLowerVolume
media_volume 0.4000 || fail G-MEDIA-VOLUME "volume down did not apply the 6% step"
media_key shift+XF86AudioRaiseVolume
media_volume 0.4200 || fail G-MEDIA-VOLUME "precise volume up did not use 2%"
media_key XF86AudioMute
for _ in $(seq 1 30); do [ "$(cat "$VOLUME_MUTED_FILE")" = 1 ] && break; sleep 0.1; done
[ "$(cat "$VOLUME_MUTED_FILE")" = 1 ] || fail G-MEDIA-VOLUME "volume mute did not mute"
media_key XF86AudioRaiseVolume
for _ in $(seq 1 30); do [ "$(cat "$VOLUME_MUTED_FILE")" = 0 ] && break; sleep 0.1; done
if [ "$(cat "$VOLUME_MUTED_FILE")" != 0 ] || [ "$(cat "$VOLUME_FILE")" != 0.4200 ]; then
    fail G-MEDIA-VOLUME "unmuting increased or lost the existing volume"
fi
media_key XF86AudioMicMute
for _ in $(seq 1 30); do [ "$(cat "$MIC_MUTED_FILE")" = 1 ] && break; sleep 0.1; done
[ "$(cat "$MIC_MUTED_FILE")" = 1 ] || fail G-MEDIA-VOLUME "microphone mute did not mute"
media_key XF86AudioMicMute
for _ in $(seq 1 30); do [ "$(cat "$MIC_MUTED_FILE")" = 0 ] && break; sleep 0.1; done
[ "$(cat "$MIC_MUTED_FILE")" = 0 ] || fail G-MEDIA-VOLUME "microphone unmute did not unmute"

# This headed fixture uses a wpctl stand-in; the native VM separately checks
# actual HDA/PipeWire channel volume. Same live shell and real hardware keys.
SOUND_SCHEMA=org.gnome.desktop.sound
media_policy false
sleep 0.3
media_baseline 0.98
media_key XF86AudioRaiseVolume
media_volume 1.0000 || fail G-MEDIA-AMPLIFICATION "disabled amplification did not cap at 100%"
media_policy true
sleep 0.3
media_baseline 0.98
media_key XF86AudioRaiseVolume
media_volume 1.0400 || fail G-MEDIA-AMPLIFICATION "live enabled amplification did not cross 100%"
media_baseline 1.50
media_key XF86AudioRaiseVolume
media_volume 1.5252 || fail G-MEDIA-AMPLIFICATION "amplified key did not obey GNOME's +11dB limit"
media_policy false
sleep 0.3
media_baseline 0.98
media_key XF86AudioRaiseVolume
media_volume 1.0000 || fail G-MEDIA-AMPLIFICATION "live disable did not restore the ordinary limit"
media_mark amplification-reset-before
tuna_gsettings_reset "$SOUND_SCHEMA" allow-volume-above-100-percent
media_mark amplification-reset-after
media_baseline 0.4200
media_mark baseline-written
pass G-MEDIA-AMPLIFICATION "same shell follows live opt-in and reset; native VM qualifies real PipeWire separately"

# Live rebinding and an empty static array must take effect without restart.
MEDIA_SCHEMA=org.gnome.settings-daemon.plugins.media-keys
media_mark static-disable-before
tuna_gsettings_set "$MEDIA_SCHEMA" volume-up-static '[]'
media_mark static-disable-after
sleep 0.7
media_mark disabled-key-before
snapshot_state "$CSTATE" "$ARTIFACTS/media-before-disabled-key.json"
xdotool key XF86AudioRaiseVolume
media_mark disabled-key-after
sleep 0.7
media_mark disabled-check
snapshot_state "$CSTATE" "$ARTIFACTS/media-after-disabled-key.json"
[ "$(cat "$VOLUME_FILE")" = 0.4200 ] || fail G-MEDIA-VOLUME "an explicitly disabled hardware key still changed volume"
tuna_gsettings_set "$MEDIA_SCHEMA" volume-up "['F8']"
tuna_gsettings_set "$MEDIA_SCHEMA" volume-step 10
sleep 0.7
MEDIA_SINCE="$("$PY" -c 'import time; print(time.monotonic_ns())')"
MEDIA_KIND=key
fkey_tap "" ffc5 || fail G-MEDIA-VOLUME "F8 tap failed"
media_wait
media_volume 0.5200 || fail G-MEDIA-VOLUME "live rebound volume key ignored the configured step"
tuna_gsettings_reset "$MEDIA_SCHEMA" volume-up
tuna_gsettings_reset "$MEDIA_SCHEMA" volume-up-static
tuna_gsettings_reset "$MEDIA_SCHEMA" volume-step
sleep 0.7
media_baseline 0.4200
scrot "$ARTIFACTS/media-volume-osd.png" >/dev/null
rm -f "$TUNA_MEDIA_DIAGNOSTICS"
pass G-MEDIA-VOLUME "native volume/precise/mute/microphone keys mutate PipeWire state; unmute preserves the level"

# gnome-settings-daemon's real gsd-media-keys against this same shell
# (G-GSD-*). A hardware session starts it (tuna-session.target); the nested
# preview does not, which is why the native proofs above remain the
# fallback. CI runs the distribution's build (Ubuntu's gnome-settings-daemon
# is older than GNOME 51; gsd-media-keys/version.txt records which): its
# media-keys plugin speaks the same org.gnome.Shell GrabAccelerators /
# AcceleratorActivated / ShowOSD contract. gsd changes a real PipeWire
# through pipewire-pulse (libgvc), while the native path only ever reaches
# the wpctl stand-in, so a double-handled key shows on either side.
GSD_DIR="$ARTIFACTS/gsd-media-keys"
GSD_BIN=""
for candidate in /usr/libexec/gsd-media-keys /usr/lib/gsd-media-keys; do
    if [ -x "$candidate" ]; then GSD_BIN="$candidate"; break; fi
done
gsd_now() { "$PY" -c 'import time; print(time.monotonic_ns())'; }
gsd_bus() { "$PY" "$ROOT/scripts/lib/gsd-media-keys-bus.py" "$@"; }
# Run "$@" until it succeeds, for at most $1 seconds.
gsd_until() {
    gsd_end=$(($(date +%s) + $1))
    shift
    until "$@"; do
        [ "$(date +%s)" -lt "$gsd_end" ] || return 1
        sleep 0.2
    done
}
# "0.40", or "0.40 [MUTED]", from the real wpctl (never the stand-in).
real_volume() { "$WPCTL_REAL" get-volume "$1" 2>/dev/null | sed -n 's/^Volume: //p'; }
real_volume_is() { [ "$(real_volume "$1")" = "$2" ]; }
real_muted() { real_volume "$1" | grep -q '\[MUTED\]'; }
real_unmuted() {
    gsd_vol="$(real_volume "$1")"
    [ -n "$gsd_vol" ] && [ "$gsd_vol" = "${gsd_vol%\[MUTED\]}" ]
}
real_moved() {
    gsd_vol="$(real_volume "$1")"
    [ -n "$gsd_vol" ] && [ "$gsd_vol" != "$2" ]
}
gsd_owner() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetNameOwner org.gnome.SettingsDaemon.MediaKeys 2>/dev/null |
        sed -n "s/^('\(:[0-9.]*\)',)\$/\1/p"
}
gsd_released() { [ -z "$(gsd_owner)" ]; }
gsd_node_id() {
    "$PW_DUMP_REAL" 2>/dev/null | jq -r --arg n "$1" \
        '.[] | select(.type == "PipeWire:Interface:Node" and .info.props["node.name"] == $n) | .id' | head -1
}
# The proof sink's linear channel volumes, and whether they are $1 and $2.
sink_channels() {
    "$PW_DUMP_REAL" 2>/dev/null | jq -c \
        '.[] | select(.type == "PipeWire:Interface:Node" and .info.props["node.name"] == "tuna-gsd-proof-sink")
            | .info.params.Props[0].channelVolumes'
}
sink_channels_are() {
    sink_channels | jq -e --argjson left "$1" --argjson right "$2" \
        'length == 2 and (.[0] - $left | fabs) < 0.0005 and (.[1] - $right | fabs) < 0.0005' >/dev/null
}
gsd_node_ready() { [ -n "$(gsd_node_id "$1")" ]; }
gsd_default_is() { "$WPCTL_REAL" inspect "$1" 2>/dev/null | grep -qF "node.name = \"$2\""; }
# gsd's libgvc client has reached pipewire-pulse.
gsd_audio_client() {
    "$PW_DUMP_REAL" 2>/dev/null | jq -e --arg pid "$GSD_MEDIA_KEYS_PID" \
        'any(.[]; .type == "PipeWire:Interface:Client" and
            (((.info.props["application.process.id"] // "") | tostring) == $pid or
             .info.props["application.process.binary"] == "gsd-media-keys"))' >/dev/null
}
gsd_fixture() { cat "$VOLUME_FILE" "$VOLUME_MUTED_FILE" "$MIC_FILE" "$MIC_MUTED_FILE" | tr '\n' ' '; }
# The native path left the stand-in alone and logged no media action, and
# the key fired gsd's grab exactly once ($1 gate, $2 log offset, $3 action,
# $4 monotonic time of the press, $5 the stand-in's state before).
gsd_once() {
    sleep 0.5
    [ "$(gsd_bus native "$LOG" "$2")" = 0 ] || fail "$1" "the shell's native media path ran while gsd-media-keys owned the keys"
    [ "$(gsd_fixture)" = "$5" ] || fail "$1" "the native wpctl stand-in changed while gsd-media-keys owned the keys"
    [ "$(gsd_bus activations "$GSD_DIR/bus.jsonl" "$3" "$4")" = 1 ] ||
        fail "$1" "the key did not fire gsd's grab $3 exactly once"
}
# Start gsd-media-keys on the nested session and wait until the shell has
# yielded the media keys to it ($1 gate). Sets GSD_OWNER (its bus name) and
# gsd_off (the log offset before the start).
gsd_start() {
    gsd_off="$(log_mark)"
    env -u DISPLAY GDK_BACKEND=wayland WAYLAND_DISPLAY="$SOCKET_NAME" PULSE_SERVER="$gsd_pulse" \
        "$GSD_BIN" --verbose >>"$GSD_DIR/gsd-media-keys.log" 2>&1 &
    GSD_MEDIA_KEYS_PID=$!
    GSD_OWNER=""
    gsd_end=$(($(date +%s) + 20))
    while [ -z "$GSD_OWNER" ]; do
        kill -0 "$GSD_MEDIA_KEYS_PID" 2>/dev/null || fail "$1" "gsd-media-keys exited during startup"
        [ "$(date +%s)" -le "$gsd_end" ] ||
            fail "$1" "gsd-media-keys never owned org.gnome.SettingsDaemon.MediaKeys"
        sleep 0.3
        GSD_OWNER="$(gsd_owner)"
    done
    gsd_owner_pid="$(gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.GetConnectionUnixProcessID "$GSD_OWNER" | sed -n 's/^(uint32 \([0-9]*\),)$/\1/p')"
    [ "$gsd_owner_pid" = "$GSD_MEDIA_KEYS_PID" ] ||
        fail "$1" "org.gnome.SettingsDaemon.MediaKeys is owned by pid $gsd_owner_pid, not gsd-media-keys"
    log_wait "$gsd_off" "tuna-shell-gtk: media keys: gsd-media-keys owns the media-keys bindings" 10 ||
        fail "$1" "the shell did not hand the media keys to gsd-media-keys"
}
# End gsd-media-keys and wait until the shell has the media keys back
# ($1 gate). Sets gsd_off (the log offset before the end).
gsd_stop() {
    gsd_off="$(log_mark)"
    kill "$GSD_MEDIA_KEYS_PID"
    (sleep 10; kill -9 "$GSD_MEDIA_KEYS_PID" 2>/dev/null) &
    gsd_watchdog=$!
    gsd_status=0
    wait "$GSD_MEDIA_KEYS_PID" || gsd_status=$?
    kill "$gsd_watchdog" 2>/dev/null || true
    echo "gsd-media-keys exit status after SIGTERM: $gsd_status" >>"$GSD_DIR/version.txt"
    GSD_MEDIA_KEYS_PID=""
    gsd_until 10 gsd_released || fail "$1" "org.gnome.SettingsDaemon.MediaKeys outlived gsd-media-keys"
    log_wait "$gsd_off" "tuna-shell-gtk: media keys: no gsd-media-keys, native volume and lock bindings" 10 ||
        fail "$1" "the shell did not take the media keys back"
}

# Custom shortcuts as GNOME Settings 51.0 edits them (#346). These make the
# same GSettings writes in the same order as its keyboard panel
# (panels/keyboard/cc-keyboard-manager.c, cc-keyboard-item.c and
# cc-keyboard-shortcut-editor.c at tag 51.0); the panel's own window is not
# driven. $1 is always the shortcut's number N in .../custom-keybindings/customN/.
GSD_KEYS=org.gnome.settings-daemon.plugins.media-keys
gsd_custom_path() { echo "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom$1/"; }
gsd_custom_schema() { echo "$GSD_KEYS.custom-keybinding:$(gsd_custom_path "$1")"; }
# The custom-keybindings list with shortcut $1 appended (add) or dropped.
gsd_custom_list() {
    gsettings get "$GSD_KEYS" custom-keybindings | "$PY" -c '
import ast, sys
op, path = sys.argv[1:]
paths = ast.literal_eval(sys.stdin.read().replace("@as ", ""))
print([p for p in paths if p != path] + [path] * (op == "add"))' "$2" "$(gsd_custom_path "$1")"
}
# Edit: N NAME COMMAND BINDING. The old binding is cleared before the new.
gsd_settings_edit() {
    tuna_gsettings_set "$(gsd_custom_schema "$1")" binding ""
    tuna_gsettings_set "$(gsd_custom_schema "$1")" binding "$4"
    tuna_gsettings_set "$(gsd_custom_schema "$1")" name "$2"
    tuna_gsettings_set "$(gsd_custom_schema "$1")" command "$3"
}
# Add: N NAME COMMAND BINDING. The path is listed once its keys are written.
gsd_settings_add() {
    for gsd_key in name command binding; do
        tuna_gsettings_reset "$(gsd_custom_schema "$1")" "$gsd_key"
    done
    gsd_settings_edit "$@"
    tuna_gsettings_set "$GSD_KEYS" custom-keybindings "$(gsd_custom_list "$1" add)"
}
# Remove: N.
gsd_settings_remove() {
    for gsd_key in name command binding; do
        tuna_gsettings_reset "$(gsd_custom_schema "$1")" "$gsd_key"
    done
    tuna_gsettings_set "$GSD_KEYS" custom-keybindings "$(gsd_custom_list "$1" drop)"
}
# The row's Reset button: N. Only the binding returns to its default, none.
gsd_settings_reset() { tuna_gsettings_reset "$(gsd_custom_schema "$1")" binding; }

# Wait until gsd holds chord $2 ($1 gate). Any live grab passes, so where
# another shortcut held the chord, wait for gsd_custom_gone first. gsd rereads
# a changed command without a new grab, and the compositor gets a grab after
# the shell answers it: neither shows on the bus, so leave them a moment.
gsd_custom_holds() {
    gsd_bus grabs "$GSD_DIR/bus.jsonl" "$GSD_OWNER" "$2" --timeout 10 >/dev/null ||
        fail "$1" "gsd-media-keys never held $2"
    sleep 1
}
gsd_custom_gone() {
    gsd_bus released "$GSD_DIR/bus.jsonl" "$GSD_OWNER" "$2" --timeout 10 ||
        fail "$1" "gsd-media-keys kept its grab of $2"
}
gsd_custom_ran() { wc -l <"$gsd_custom_runs"; }
gsd_custom_ran_past() { [ "$(gsd_custom_ran)" -gt "$1" ]; }
# Press chord $2 with real keys: the commands that ran must be exactly $3
# (one probe name, or empty for none). $1 gate, $4 what is tested.
gsd_custom_press() {
    gsd_ran="$(gsd_custom_ran)"
    xdotool key "$2"
    if [ -n "$3" ]; then
        gsd_until 10 gsd_custom_ran_past "$gsd_ran" || fail "$1" "$4: $2 ran no command, not $3"
    fi
    # A second or a wrong command would have run by now.
    sleep 1.5
    gsd_got="$(tail -n +"$((gsd_ran + 1))" "$gsd_custom_runs" | tr '\n' ' ')"
    [ "$gsd_got" = "${3:+$3 }" ] || fail "$1" "$4: $2 ran '$gsd_got', not '$3'"
}
gsd_custom_quick_settings() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$GSD_DIR/a11y-custom-$2.json" 20 ||
        fail "$1" "accessibility dump failed"
    "$3" "$GSD_DIR/a11y-custom-$2.json" "Dark Style"
}
gsd_custom_journey() {
    gsd_custom_runs="$GSD_DIR/custom-runs.txt"
    : >"$gsd_custom_runs"
    gsd_probe="$ARTIFACTS/bin/tuna-gsd-custom-probe"
    cat >"$gsd_probe" <<CUSTOM_PROBE
#!/bin/sh
echo "\$1" >>"$gsd_custom_runs"
CUSTOM_PROBE
    chmod +x "$gsd_probe"

    # Add, Edit (chord, then command alone), Reset, Remove.
    gsd_gate=G-GSD-CUSTOM-SETTINGS
    gsd_custom_press "$gsd_gate" ctrl+alt+y "" "before Add"
    gsd_settings_add 0 "Proof One" "$gsd_probe one" '<Control><Alt>y'
    gsd_custom_holds "$gsd_gate" '<Control><Alt>y'
    gsd_custom_press "$gsd_gate" ctrl+alt+y one "after Add"
    gsd_settings_edit 0 "Proof Edited" "$gsd_probe edited" '<Control><Alt>u'
    gsd_custom_gone "$gsd_gate" '<Control><Alt>y'
    gsd_custom_holds "$gsd_gate" '<Control><Alt>u'
    gsd_custom_press "$gsd_gate" ctrl+alt+y "" "the chord Edit replaced"
    gsd_custom_press "$gsd_gate" ctrl+alt+u edited "the chord Edit set"
    gsd_settings_reset 0
    gsd_custom_gone "$gsd_gate" '<Control><Alt>u'
    gsd_custom_press "$gsd_gate" ctrl+alt+u "" "after Reset"
    gsd_settings_edit 0 "Proof One" "$gsd_probe one" '<Control><Alt>y'
    gsd_custom_holds "$gsd_gate" '<Control><Alt>y'
    gsd_custom_press "$gsd_gate" ctrl+alt+y one "set again after Reset"
    gsd_settings_remove 0
    gsd_custom_gone "$gsd_gate" '<Control><Alt>y'
    gsd_custom_press "$gsd_gate" ctrl+alt+y "" "after Remove"
    pass "$gsd_gate" "the writes of GNOME Settings' Add, Edit, Reset and Remove each take effect at once: only the current chord runs only the current command, once a press"

    # Two shortcuts on one chord: the first keeps it. Settings' Replace
    # blanks the holder before it sets the new one.
    gsd_gate=G-GSD-CUSTOM-CONFLICT
    gsd_settings_add 0 "Proof One" "$gsd_probe one" '<Control><Alt>y'
    gsd_custom_holds "$gsd_gate" '<Control><Alt>y'
    gsd_since="$(gsd_now)"
    gsd_settings_add 1 "Proof Two" "$gsd_probe two" '<Control><Alt>y'
    gsd_bus refused "$GSD_DIR/bus.jsonl" "$GSD_OWNER" "$gsd_since" '<Control><Alt>y' --timeout 10 ||
        fail "$gsd_gate" "org.gnome.Shell did not refuse a second grab of a held chord"
    gsd_custom_press "$gsd_gate" ctrl+alt+y one "two shortcuts on one chord"
    tuna_gsettings_set "$(gsd_custom_schema 0)" binding ""
    gsd_custom_gone "$gsd_gate" '<Control><Alt>y'
    gsd_settings_edit 1 "Proof Two" "$gsd_probe two" '<Control><Alt>y'
    gsd_custom_holds "$gsd_gate" '<Control><Alt>y'
    gsd_custom_press "$gsd_gate" ctrl+alt+y two "after Replace"
    # The shell's own Super+S wins over a custom shortcut until Replace
    # takes it out of the shell's keybindings.
    gsd_since="$(gsd_now)"
    gsd_settings_edit 0 "Proof One" "$gsd_probe one" '<Super>s'
    gsd_bus refused "$GSD_DIR/bus.jsonl" "$GSD_OWNER" "$gsd_since" '<Super>s' --timeout 10 ||
        fail "$gsd_gate" "org.gnome.Shell did not refuse a grab of its own Super+S"
    gsd_custom_press "$gsd_gate" super+s "" "the shell's own chord"
    gsd_custom_quick_settings "$gsd_gate" own-chord showing ||
        fail "$gsd_gate" "a refused custom shortcut took Super+S from quick settings"
    xdotool key Escape
    sleep 1
    tuna_gsettings_set org.gnome.shell.keybindings toggle-quick-settings "[]"
    gsd_settings_edit 0 "Proof One" "$gsd_probe one" '<Super>s'
    gsd_custom_holds "$gsd_gate" '<Super>s'
    gsd_custom_press "$gsd_gate" super+s one "after Replace of the shell's chord"
    gsd_custom_quick_settings "$gsd_gate" replaced hidden ||
        fail "$gsd_gate" "quick settings still opened on the replaced Super+S"
    gsd_settings_remove 0
    gsd_custom_gone "$gsd_gate" '<Super>s'
    tuna_gsettings_reset org.gnome.shell.keybindings toggle-quick-settings
    pass "$gsd_gate" "a chord already held by a custom shortcut or the shell stays with its holder, and moves when Settings' Replace unbinds that"

    # gsd grabs custom shortcuts for the desktop and the overview only.
    # The media diagnostics marker never exists on a locked session.
    gsd_gate=G-GSD-CUSTOM-LOCK
    if [ -n "$PAM_ON" ]; then
        rm -f "$TUNA_MEDIA_DIAGNOSTICS"
        gsd_custom_press "$gsd_gate" ctrl+alt+y two "before locking"
        xdotool key super+l
        cstate '.locked' "locked with a custom shortcut" 10 || fail "$gsd_gate" "Super+L did not lock"
        sleep 1
        gsd_custom_press "$gsd_gate" ctrl+alt+y "" "on the lock screen"
        cstate '.locked' "still locked after the custom shortcut" 5 ||
            fail "$gsd_gate" "the custom shortcut unlocked the session"
        xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
        sleep 1
        xdotool type --delay 30 "$UNLOCK_PASSWORD"
        xdotool key Return
        cstate '(.locked | not)' "unlocked after the custom shortcut" 15 ||
            fail "$gsd_gate" "the password did not unlock the session"
        sleep 1
        gsd_custom_press "$gsd_gate" ctrl+alt+y two "after unlocking"
        touch "$TUNA_MEDIA_DIAGNOSTICS"
        pass "$gsd_gate" "a custom shortcut runs nothing on the lock screen and runs again once unlocked"
    else
        echo "tuna-gtk-shell-proof: $gsd_gate not run, missing: pam_wrapper" >&2
    fi

    # The shell has no custom shortcuts of its own, as GNOME Shell has none:
    # without gsd the chord runs nothing. The next gsd, as at the next login,
    # reads the saved shortcuts, one added while it was away included.
    gsd_gate=G-GSD-CUSTOM-RESTART
    gsd_stop "$gsd_gate"
    gsd_custom_press "$gsd_gate" ctrl+alt+y "" "without gsd-media-keys"
    gsd_settings_add 0 "Proof Three" "$gsd_probe three" '<Control><Alt>u'
    gsd_custom_press "$gsd_gate" ctrl+alt+u "" "added without gsd-media-keys"
    gsd_start "$gsd_gate"
    gsd_custom_holds "$gsd_gate" '<Control><Alt>y'
    gsd_custom_holds "$gsd_gate" '<Control><Alt>u'
    gsd_custom_press "$gsd_gate" ctrl+alt+y two "saved before the restart"
    gsd_custom_press "$gsd_gate" ctrl+alt+u three "saved while gsd-media-keys was away"
    gsd_settings_remove 0
    gsd_settings_remove 1
    gsd_custom_gone "$gsd_gate" '<Control><Alt>y'
    gsd_custom_gone "$gsd_gate" '<Control><Alt>u'
    tuna_gsettings_reset "$GSD_KEYS" custom-keybindings
    pass "$gsd_gate" "without gsd-media-keys a custom shortcut runs nothing; a new gsd-media-keys runs every saved one"
}
gsd_media_keys_proof() {
    mkdir -p "$GSD_DIR"
    {
        echo "binary: $GSD_BIN"
        dpkg-query -W gnome-settings-daemon 2>/dev/null || pacman -Q gnome-settings-daemon 2>/dev/null ||
            echo "package: unknown"
        echo "parity target: GNOME 51 gnome-settings-daemon; this is the host distribution's build"
    } >"$GSD_DIR/version.txt"
    cat "$GSD_DIR/version.txt"
    # libgvc speaks the PulseAudio protocol: pipewire-pulse on the proof's
    # private PipeWire, with a null speaker and microphone as the defaults.
    gsd_pulse="unix:$XDG_RUNTIME_DIR/pulse/native"
    pipewire-pulse >"$GSD_DIR/pipewire-pulse.log" 2>&1 &
    PW_PULSE_PID=$!
    gsd_until 10 test -S "$XDG_RUNTIME_DIR/pulse/native" ||
        fail G-GSD-MEDIA-OWNER "pipewire-pulse did not open its socket"
    "$PW_CLI_REAL" create-node adapter '{ factory.name=support.null-audio-sink node.name=tuna-gsd-proof-sink node.description="Tuna Proof Speakers" media.class=Audio/Sink object.linger=true audio.position=[FL FR] }' \
        >"$GSD_DIR/pw-cli-sink.txt" 2>&1 || fail G-GSD-MEDIA-OWNER "could not create the PipeWire sink"
    "$PW_CLI_REAL" create-node adapter '{ factory.name=support.null-audio-sink node.name=tuna-gsd-proof-source node.description="Tuna Proof Microphone" media.class=Audio/Source object.linger=true audio.position=[FL FR] }' \
        >"$GSD_DIR/pw-cli-source.txt" 2>&1 || fail G-GSD-MEDIA-OWNER "could not create the PipeWire source"
    gsd_until 10 gsd_node_ready tuna-gsd-proof-sink || fail G-GSD-MEDIA-OWNER "the PipeWire sink never appeared"
    gsd_until 10 gsd_node_ready tuna-gsd-proof-source || fail G-GSD-MEDIA-OWNER "the PipeWire source never appeared"
    gsd_sink="$(gsd_node_id tuna-gsd-proof-sink)"
    gsd_source="$(gsd_node_id tuna-gsd-proof-source)"
    "$WPCTL_REAL" set-default "$gsd_sink"
    "$WPCTL_REAL" set-default "$gsd_source"
    gsd_until 10 gsd_default_is @DEFAULT_AUDIO_SINK@ tuna-gsd-proof-sink ||
        fail G-GSD-MEDIA-OWNER "the proof sink did not become the default"
    gsd_until 10 gsd_default_is @DEFAULT_AUDIO_SOURCE@ tuna-gsd-proof-source ||
        fail G-GSD-MEDIA-OWNER "the proof source did not become the default"
    "$WPCTL_REAL" set-volume @DEFAULT_AUDIO_SINK@ 0.40
    "$WPCTL_REAL" set-mute @DEFAULT_AUDIO_SINK@ 0
    "$WPCTL_REAL" set-mute @DEFAULT_AUDIO_SOURCE@ 0
    gsd_until 5 real_volume_is @DEFAULT_AUDIO_SINK@ 0.40 || fail G-GSD-MEDIA-OWNER "could not set the sink baseline"
    gsd_until 5 real_unmuted @DEFAULT_AUDIO_SOURCE@ || fail G-GSD-MEDIA-OWNER "could not unmute the source"
    # XF86WWW's handler: a private default x-scheme-handler/http app whose
    # Exec leaves a marker (gsd's do_url_action launches the default).
    gsd_www_marker="$GSD_DIR/www-launched"
    rm -f "$gsd_www_marker"
    cat >"$ARTIFACTS/bin/tuna-gsd-www-probe" <<WWW_PROBE
#!/bin/sh
printf 'launched with %s arguments\n' "\$#" >>"$gsd_www_marker"
WWW_PROBE
    chmod +x "$ARTIFACTS/bin/tuna-gsd-www-probe"
    cat >"$XDG_DATA_HOME/applications/tuna-gsd-www-probe.desktop" <<WWW_DESKTOP
[Desktop Entry]
Name=Tuna Proof Browser
Exec=$ARTIFACTS/bin/tuna-gsd-www-probe %u
Type=Application
MimeType=x-scheme-handler/http;
NoDisplay=true
WWW_DESKTOP
    cp "$XDG_CONFIG_HOME/mimeapps.list" "$GSD_DIR/mimeapps.list.before"
    gio mime x-scheme-handler/http tuna-gsd-www-probe.desktop >"$GSD_DIR/gio-mime.txt" 2>&1 ||
        fail G-GSD-LAUNCHER "could not make the probe the default http handler"
    # The very lookup gsd's do_url_action makes.
    "$PY" -c 'import sys; from gi.repository import Gio; a = Gio.AppInfo.get_default_for_uri_scheme("http"); sys.exit(not a or a.get_id() != sys.argv[1])' \
        tuna-gsd-www-probe.desktop ||
        fail G-GSD-LAUNCHER "the probe is not the default http handler"
    # Witness every org.gnome.Shell call, reply and signal on the bus. Started
    # directly, not through gsd_bus: a backgrounded function is a subshell,
    # so $! would name that subshell and killing it would orphan the monitor.
    "$PY" "$ROOT/scripts/lib/gsd-media-keys-bus.py" monitor "$GSD_DIR/bus.jsonl" "$GSD_DIR/bus-ready" 600 \
        >"$GSD_DIR/bus-monitor.log" 2>&1 &
    GSD_BUS_PID=$!
    gsd_until 10 test -s "$GSD_DIR/bus-ready" || fail G-GSD-MEDIA-OWNER "the session bus monitor did not start"
    "$PY" "$ROOT/scripts/lib/tuna-mpris-player-stub.py" "$GSD_DIR/mpris-calls" 600 >"$GSD_DIR/mpris.log" 2>&1 &
    MPRIS_PID=$!
    gsd_until 10 grep -qsx ready "$GSD_DIR/mpris-calls" || fail G-GSD-MPRIS "the MPRIS player did not own its name"
    gsd_fixture_before="$(gsd_fixture)"
    touch "$TUNA_MEDIA_DIAGNOSTICS"

    gsd_start G-GSD-MEDIA-OWNER
    gsd_grabs="$(gsd_bus grabs "$GSD_DIR/bus.jsonl" "$GSD_OWNER" \
        XF86AudioMicMute XF86AudioRaiseVolume XF86AudioPlay XF86WWW --timeout 20)" ||
        fail G-GSD-MEDIA-OWNER "org.gnome.Shell refused gsd-media-keys' grabs"
    printf '%s\n' "$gsd_grabs" >"$GSD_DIR/grabs.json"
    gsd_mic="$(printf '%s' "$gsd_grabs" | jq -r .XF86AudioMicMute)"
    gsd_raise="$(printf '%s' "$gsd_grabs" | jq -r .XF86AudioRaiseVolume)"
    gsd_play="$(printf '%s' "$gsd_grabs" | jq -r .XF86AudioPlay)"
    gsd_www="$(printf '%s' "$gsd_grabs" | jq -r .XF86WWW)"
    # ... and the shell handed exactly those grabs to the compositor.
    gsd_bus forwarded "$LOG" "$gsd_off" "$gsd_mic" 269025202 --timeout 10 ||
        fail G-GSD-MEDIA-OWNER "the compositor never received gsd's XF86AudioMicMute grab"
    gsd_bus forwarded "$LOG" "$gsd_off" "$gsd_raise" 269025043 --timeout 10 ||
        fail G-GSD-MEDIA-OWNER "the compositor never received gsd's XF86AudioRaiseVolume grab"
    pass G-GSD-MEDIA-OWNER "gsd-media-keys owns MediaKeys; the shell stands down and gsd's MicMute/RaiseVolume/Play/WWW grabs succeed"

    gsd_until 15 gsd_audio_client || fail G-GSD-MIC-MUTE "gsd-media-keys never connected to pipewire-pulse"
    # Its mixer learns the defaults, and the last OSD (if any) hides (1.5 s),
    # so this one fades in.
    sleep 2
    gsd_off="$(log_mark)"
    gsd_since="$(gsd_now)"
    xdotool key XF86AudioMicMute
    gsd_until 5 real_muted @DEFAULT_AUDIO_SOURCE@ || fail G-GSD-MIC-MUTE "XF86AudioMicMute did not mute the default source"
    gsd_bus osd "$GSD_DIR/bus.jsonl" "$GSD_OWNER" "$gsd_since" microphone-sensitivity-muted-symbolic --timeout 5 ||
        fail G-GSD-MIC-MUTE "gsd-media-keys showed no muted-microphone OSD"
    log_wait "$gsd_off" "tuna-shell-gtk: transient osd " 5 || fail G-GSD-MIC-MUTE "the shell did not show gsd's OSD"
    scrot "$GSD_DIR/mic-muted-osd.png" >/dev/null
    [ "$(gsd_bus fired "$LOG" "$gsd_off" "$gsd_mic")" = 1 ] ||
        fail G-GSD-MIC-MUTE "the compositor did not fire gsd's XF86AudioMicMute grab once"
    gsd_once G-GSD-MIC-MUTE "$gsd_off" "$gsd_mic" "$gsd_since" "$gsd_fixture_before"
    gsd_since="$(gsd_now)"
    xdotool key XF86AudioMicMute
    gsd_until 5 real_unmuted @DEFAULT_AUDIO_SOURCE@ || fail G-GSD-MIC-MUTE "a second XF86AudioMicMute did not unmute"
    gsd_bus osd "$GSD_DIR/bus.jsonl" "$GSD_OWNER" "$gsd_since" microphone-sensitivity-low-symbolic \
        microphone-sensitivity-medium-symbolic microphone-sensitivity-high-symbolic --timeout 5 ||
        fail G-GSD-MIC-MUTE "gsd-media-keys showed no unmuted-microphone OSD"
    gsd_once G-GSD-MIC-MUTE "$gsd_off" "$gsd_mic" "$gsd_since" "$gsd_fixture_before"
    pass G-GSD-MIC-MUTE "gsd mutes and unmutes the default PipeWire source and shows its microphone OSD; native path silent"

    gsd_off="$(log_mark)"
    gsd_since="$(gsd_now)"
    xdotool key XF86AudioRaiseVolume
    gsd_until 5 real_moved @DEFAULT_AUDIO_SINK@ 0.40 || fail G-GSD-VOLUME-ONCE "XF86AudioRaiseVolume did not change the sink"
    gsd_bus osd "$GSD_DIR/bus.jsonl" "$GSD_OWNER" "$gsd_since" audio-volume-low-symbolic \
        audio-volume-medium-symbolic audio-volume-high-symbolic --timeout 5 ||
        fail G-GSD-VOLUME-ONCE "gsd-media-keys showed no volume OSD"
    # A second handler of the same press would have landed by now.
    sleep 1.5
    gsd_after="$(real_volume @DEFAULT_AUDIO_SINK@)"
    echo "$gsd_after" >"$GSD_DIR/sink-after-raise.txt"
    "$PY" -c 'import sys; sys.exit(abs(float(sys.argv[1]) - 0.40 - 0.06) > 0.011)' "$gsd_after" ||
        fail G-GSD-VOLUME-ONCE "one press moved the sink from 0.40 to $gsd_after, not one 6% step"
    [ "$(gsd_bus fired "$LOG" "$gsd_off" "$gsd_raise")" = 1 ] ||
        fail G-GSD-VOLUME-ONCE "the compositor did not fire gsd's XF86AudioRaiseVolume grab once"
    gsd_once G-GSD-VOLUME-ONCE "$gsd_off" "$gsd_raise" "$gsd_since" "$gsd_fixture_before"
    pass G-GSD-VOLUME-ONCE "one XF86AudioRaiseVolume moves the sink one 6% gsd step (0.40 to $gsd_after), handled once"

    gsd_until 10 grep -qsxF "properties $GSD_OWNER" "$GSD_DIR/mpris-calls" ||
        fail G-GSD-MPRIS "gsd-media-keys never loaded the player's properties"
    sleep 0.5
    gsd_since="$(gsd_now)"
    xdotool key XF86AudioPlay
    gsd_until 5 grep -qsxF "call PlayPause $GSD_OWNER" "$GSD_DIR/mpris-calls" ||
        fail G-GSD-MPRIS "XF86AudioPlay did not reach the player as PlayPause"
    [ "$(gsd_bus activations "$GSD_DIR/bus.jsonl" "$gsd_play" "$gsd_since")" = 1 ] ||
        fail G-GSD-MPRIS "XF86AudioPlay did not fire gsd's grab exactly once"
    [ "$(grep -c '^call ' "$GSD_DIR/mpris-calls")" = 1 ] || fail G-GSD-MPRIS "the player received other calls"
    pass G-GSD-MPRIS "XF86AudioPlay reaches the MPRIS player as PlayPause through gsd-media-keys"

    gsd_since="$(gsd_now)"
    xdotool key XF86WWW
    gsd_until 10 test -s "$gsd_www_marker" || fail G-GSD-LAUNCHER "XF86WWW did not launch the default http handler"
    [ "$(gsd_bus activations "$GSD_DIR/bus.jsonl" "$gsd_www" "$gsd_since")" = 1 ] ||
        fail G-GSD-LAUNCHER "XF86WWW did not fire gsd's grab exactly once"
    pass G-GSD-LAUNCHER "XF86WWW makes gsd-media-keys launch the default x-scheme-handler/http application"

    # Bluefin and Dakota's custom shortcuts (02-bluefin-keybindings,
    # 06-dakota-keybindings): Ctrl+Alt+T runs the terminal through
    # gsd-media-keys' own grab on the shell.
    gsd_custom_marker="$GSD_DIR/custom-terminal-ran"
    gsd_custom_path=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/
    gsd_custom="org.gnome.settings-daemon.plugins.media-keys.custom-keybinding:$gsd_custom_path"
    # gnome-settings-daemon before 49 has its own `terminal` launcher key
    # on Ctrl+Alt+T, which GNOME 51 dropped; it would take the chord
    # first. Unbind it where the host's daemon still has it.
    gsd_old_terminal=""
    if gsettings range org.gnome.settings-daemon.plugins.media-keys terminal >/dev/null 2>&1; then
        gsd_old_terminal=1
        tuna_gsettings_set org.gnome.settings-daemon.plugins.media-keys terminal "[]"
        tuna_gsettings_set org.gnome.settings-daemon.plugins.media-keys terminal-static "[]" 2>/dev/null || true
        sleep 1
    fi
    tuna_gsettings_set "$gsd_custom" name 'Terminal'
    tuna_gsettings_set "$gsd_custom" command "touch $gsd_custom_marker"
    tuna_gsettings_set "$gsd_custom" binding '<Control><Alt>t'
    tuna_gsettings_set org.gnome.settings-daemon.plugins.media-keys custom-keybindings "['$gsd_custom_path']"
    sleep 2
    xdotool key ctrl+alt+t
    gsd_until 10 test -e "$gsd_custom_marker" ||
        fail G-GSD-CUSTOM "Ctrl+Alt+T did not run the custom shortcut's command"
    tuna_gsettings_reset org.gnome.settings-daemon.plugins.media-keys custom-keybindings
    if [ -n "$gsd_old_terminal" ]; then
        tuna_gsettings_reset org.gnome.settings-daemon.plugins.media-keys terminal
        tuna_gsettings_reset org.gnome.settings-daemon.plugins.media-keys terminal-static 2>/dev/null || true
    fi
    pass G-GSD-CUSTOM "Bluefin's Ctrl+Alt+T custom shortcut runs its command through gsd-media-keys' grab"

    gsd_custom_journey

    gsd_sink_held="$(real_volume @DEFAULT_AUDIO_SINK@)"
    gsd_stop G-GSD-NATIVE-RESUME
    sleep 0.7
    [ "$(cat "$VOLUME_FILE")" = 0.4200 ] || fail G-GSD-NATIVE-RESUME "unexpected stand-in baseline $(cat "$VOLUME_FILE")"
    MEDIA_SINCE="$(gsd_now)"
    MEDIA_KIND=key
    xdotool key XF86AudioRaiseVolume
    "$PY" "$ROOT/scripts/lib/media-completion-barrier.py" --log "$LOG" \
        --pid "$MEDIA_SHELL_PID" --owner "$ARTIFACTS/media-completion-owner.json" \
        --since "$MEDIA_SINCE" --kind "$MEDIA_KIND" \
        --policy "$(gsettings get org.gnome.desktop.sound allow-volume-above-100-percent)" \
        --receipt "$GSD_DIR/native-resume-completion.json" ||
        fail G-GSD-NATIVE-RESUME "the native volume key's callbacks did not settle"
    media_volume 0.4800 || fail G-GSD-NATIVE-RESUME "the native volume key did not apply the 6% step"
    [ "$(gsd_bus native "$LOG" "$gsd_off")" -ge 1 ] || fail G-GSD-NATIVE-RESUME "no native media action ran"
    [ "$(real_volume @DEFAULT_AUDIO_SINK@)" = "$gsd_sink_held" ] ||
        fail G-GSD-NATIVE-RESUME "something still drove the PipeWire sink after gsd-media-keys left"
    echo 0.4200 >"$VOLUME_FILE"
    scrot "$GSD_DIR/native-resume.png" >/dev/null
    pass G-GSD-NATIVE-RESUME "with gsd-media-keys gone the shell rebinds and handles the volume key natively"

    # The native clamp and keys on the real null sink, right louder than left
    # (60 % and 120 %; PipeWire's channel volumes are the cubes).
    touch "$REAL_AUDIO"
    media_policy true
    "$PW_CLI_REAL" set-param "$gsd_sink" Props '{ channelVolumes: [ 0.216, 1.728 ] }' >/dev/null ||
        fail G-MEDIA-BALANCE "could not unbalance the null sink"
    gsd_until 5 sink_channels_are 0.216 1.728 || fail G-MEDIA-BALANCE "the null sink did not take the balance: $(sink_channels)"
    media_policy false
    gsd_until 5 sink_channels_are 0.125 1 ||
        fail G-MEDIA-BALANCE "the clamp did not keep the 1:8 channel ratio at 100 %: $(sink_channels)"
    media_key XF86AudioLowerVolume
    gsd_until 5 sink_channels_are 0.103823 0.830584 ||
        fail G-MEDIA-BALANCE "a volume key did not keep the 1:8 channel ratio at 94 %: $(sink_channels)"
    tuna_gsettings_reset org.gnome.desktop.sound allow-volume-above-100-percent
    media_wait
    rm -f "$REAL_AUDIO"
    pass G-MEDIA-BALANCE "the amplification clamp and a native volume key keep an unbalanced PipeWire null sink's channel ratio"

    rm -f "$TUNA_MEDIA_DIAGNOSTICS"
    kill "$MPRIS_PID" "$GSD_BUS_PID" 2>/dev/null || true
    wait "$MPRIS_PID" "$GSD_BUS_PID" 2>/dev/null || true
    MPRIS_PID=""
    GSD_BUS_PID=""
    "$PW_CLI_REAL" destroy "$gsd_sink" >/dev/null 2>&1 || true
    "$PW_CLI_REAL" destroy "$gsd_source" >/dev/null 2>&1 || true
    kill "$PW_PULSE_PID" 2>/dev/null || true
    wait "$PW_PULSE_PID" 2>/dev/null || true
    PW_PULSE_PID=""
    cp "$GSD_DIR/mimeapps.list.before" "$XDG_CONFIG_HOME/mimeapps.list"
    rm -f "$XDG_DATA_HOME/applications/tuna-gsd-www-probe.desktop"
}
gsd_missing=""
if [ -z "$GSD_BIN" ]; then gsd_missing="gsd-media-keys"; fi
if ! command -v pipewire-pulse >/dev/null 2>&1; then gsd_missing="$gsd_missing pipewire-pulse"; fi
if [ -z "$PW_PIDS" ]; then gsd_missing="$gsd_missing pipewire/wireplumber"; fi
if [ -z "$WPCTL_REAL" ] || [ -z "$PW_CLI_REAL" ] || [ -z "$PW_DUMP_REAL" ]; then
    gsd_missing="$gsd_missing wpctl/pw-cli/pw-dump"
fi
if [ -z "$gsd_missing" ]; then
    gsd_media_keys_proof
elif [ "${TUNA_REQUIRE_GSD_MEDIA_KEYS:-}" = 1 ]; then
    fail G-GSD-MEDIA-OWNER "required but missing:$gsd_missing"
else
    echo "tuna-gtk-shell-proof: G-GSD-MEDIA-KEYS not run, missing:$gsd_missing" >&2
fi

# GNOME Shell's own keybindings (org.gnome.shell.keybindings defaults).
sleep 2
xdotool key super+s
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-key-qs.json" 20 ||
    fail G-KEYBINDINGS "accessibility dump failed"
showing "$ARTIFACTS/a11y-key-qs.json" "Dark Style" ||
    fail G-KEYBINDINGS "Super+S did not open quick settings"
xdotool key Escape
sleep 1
xdotool key super+v
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-key-tray.json" 20 ||
    fail G-KEYBINDINGS "accessibility dump failed"
showing "$ARTIFACTS/a11y-key-tray.json" "Previous month" ||
    fail G-KEYBINDINGS "Super+V did not open the date menu"
xdotool key Escape
sleep 1
xdotool key super+a
cstate '.overview_open' "app grid" || fail G-KEYBINDINGS "Super+A did not open the overview"
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-key-grid.json" 20 ||
    fail G-KEYBINDINGS "accessibility dump failed"
showing "$ARTIFACTS/a11y-key-grid.json" "Probe Tools" ||
    fail G-KEYBINDINGS "Super+A did not show the app grid"
xdotool key super+a
cstate '.overview_open | not' "closed" || fail G-KEYBINDINGS "Super+A again did not leave the app grid"
# The shell hides its overview surfaces on its next frame: let it.
sleep 1
pass G-KEYBINDINGS "Super+S, Super+V and Super+A open GNOME's menus and the app grid"
# Ctrl+Alt+Tab (switch-panels) moves keyboard focus into the top bar:
# first control forward, last control backward; Tab walks the strip,
# Enter opens the focused menu, Escape unwinds, and a final Escape
# returns focus to the client (NORMAL chords pause while held).
xdotool key ctrl+alt+Tab
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-focus.json" 20 ||
    fail G-PANEL-FOCUS "accessibility dump failed"
focused "$ARTIFACTS/a11y-panel-focus.json" "Activities" ||
    fail G-PANEL-FOCUS "Ctrl+Alt+Tab did not focus Activities"
scrot "$ARTIFACTS/panel-focus.png" >/dev/null
xdotool key Tab
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-tab.json" 20 ||
    fail G-PANEL-FOCUS "accessibility dump failed"
focused "$ARTIFACTS/a11y-panel-tab.json" "Date and Time" ||
    fail G-PANEL-FOCUS "Tab did not move panel focus to the clock"
for _ in $(seq 1 6); do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-walk.json" 20 ||
        fail G-PANEL-FOCUS "accessibility dump failed"
    focused "$ARTIFACTS/a11y-panel-walk.json" "System" && break
    xdotool key Tab
    sleep 1
done
focused "$ARTIFACTS/a11y-panel-walk.json" "System" ||
    fail G-PANEL-FOCUS "Tab did not reach the system menu"
xdotool key Return
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-open.json" 20 ||
    fail G-PANEL-FOCUS "accessibility dump failed"
showing "$ARTIFACTS/a11y-panel-open.json" "Dark Style" ||
    fail G-PANEL-FOCUS "Enter did not open quick settings from the bar"
xdotool key Escape
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-unwind.json" 20 ||
    fail G-PANEL-FOCUS "accessibility dump failed"
hidden "$ARTIFACTS/a11y-panel-unwind.json" "Dark Style" ||
    fail G-PANEL-FOCUS "Escape did not close the keyboard-opened menu"
focused "$ARTIFACTS/a11y-panel-unwind.json" "System" ||
    fail G-PANEL-FOCUS "Escape did not keep focus on the system button"
xdotool key super+s
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-held.json" 20 ||
    fail G-PANEL-FOCUS "accessibility dump failed"
hidden "$ARTIFACTS/a11y-panel-held.json" "Dark Style" ||
    fail G-PANEL-FOCUS "a NORMAL chord fired while the bar held the keyboard"
xdotool key Escape
sleep 1
xdotool key shift+ctrl+alt+Tab
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-backward.json" 20 ||
    fail G-PANEL-FOCUS "accessibility dump failed"
focused "$ARTIFACTS/a11y-panel-backward.json" "Activities" ||
    fail G-PANEL-FOCUS "the backward chord did not focus the Top Bar's first control"
xdotool key Escape
sleep 1
xdotool key super+v
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-panel-returned.json" 20 ||
    fail G-PANEL-FOCUS "accessibility dump failed"
showing "$ARTIFACTS/a11y-panel-returned.json" "Previous month" ||
    fail G-PANEL-FOCUS "NORMAL chords stayed paused after the final Escape"
xdotool key Escape
sleep 1
pass G-PANEL-FOCUS "Ctrl+Alt+Tab walks the bar, Enter opens menus, Escape unwinds and returns focus"
keyboard_panel_menu_proof
keyboard_ctrl_alt_tab_proof
keyboard_grid_home_end_proof
# Both directions are rebound, then walk every overview state.
tuna_gsettings_set org.gnome.shell.keybindings shift-overview-up "['<Super>F8']"
tuna_gsettings_set org.gnome.shell.keybindings shift-overview-down "['<Super>F7']"
sleep 1.5
fkey_tap Super_L ffc5 || fail G-OVERVIEW-STATE-KEYS "Super+F8 tap failed"
cstate '.overview_open and (.overview_app_grid | not)' "picker" || fail G-OVERVIEW-STATE-KEYS "up did not open the picker"
fkey_tap Super_L ffc5 || fail G-OVERVIEW-STATE-KEYS "Super+F8 tap failed"
cstate '.overview_open and .overview_app_grid' "apps" || fail G-OVERVIEW-STATE-KEYS "up did not show apps"
fkey_tap Super_L ffc4 || fail G-OVERVIEW-STATE-KEYS "Super+F7 tap failed"
cstate '.overview_open and (.overview_app_grid | not)' "picker again" || fail G-OVERVIEW-STATE-KEYS "down did not return to picker"
fkey_tap Super_L ffc4 || fail G-OVERVIEW-STATE-KEYS "Super+F7 tap failed"
cstate '(.overview_open | not)' "session" || fail G-OVERVIEW-STATE-KEYS "down did not return to session"
tuna_gsettings_reset org.gnome.shell.keybindings shift-overview-up
tuna_gsettings_reset org.gnome.shell.keybindings shift-overview-down
pass G-OVERVIEW-STATE-KEYS "rebound up/down keys walk session, picker, apps and back"

# GNOME's window menu on a header bar's right click: Always on Top, then
# Hide; the hidden window still shows in the overview, and picking it
# there brings it back.
pick_alpha() {
    xdotool key Super_L
    cstate '.overview_open and (.previews | length) > 0' "overview" || return 1
    sleep 1
    alpha="$(jq -r '.previews[] | select(.app_id == "tuna-test-alpha") | .rect | "\(.[0] + .[2] / 2) \(.[1] + .[3] / 2)"' "$CSTATE")"
    [ -n "$alpha" ] || return 1
    # shellcheck disable=SC2086
    xdotool mousemove --window "$WID" $alpha click 1
    cstate '(.overview_open | not) and .overview_progress == 0 and .focused_app_id == "tuna-test-alpha"' "alpha"
}
pick_alpha || fail G-WINDOW-MENU "could not focus Alpha from the overview"
alpha_id="$(jq -r .focused "$CSTATE")"
window_menu
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-menu.json" 20 ||
    fail G-WINDOW-MENU "accessibility dump failed"
showing "$ARTIFACTS/a11y-window-menu.json" "Hide" ||
    fail G-WINDOW-MENU "the right click opened no window menu"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-menu-press.json" 20 \
    --press "Always on Top" || fail G-WINDOW-MENU "the window menu has no Always on Top"
cstate "any(.above[]; . == $alpha_id)" "above" ||
    fail G-WINDOW-MENU "Always on Top did not keep the window above"
window_menu
scrot "$ARTIFACTS/24d-window-menu.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-menu-2.json" 20 \
    --press "Hide" || fail G-WINDOW-MENU "could not press Hide"
cstate "any(.minimized[]; . == $alpha_id) and .focused != $alpha_id" "hidden" ||
    fail G-WINDOW-MENU "Hide did not take the window away"
pick_alpha || fail G-WINDOW-MENU "the hidden window could not be picked from the overview"
cstate "any(.minimized[]; . == $alpha_id) | not" "restored" ||
    fail G-WINDOW-MENU "picking the hidden window did not bring it back"
pass G-WINDOW-MENU "the header-bar menu keeps a window on top, hides it, and the overview brings it back"
# Restore the fixture's stacking state so later pointer-driven tests do
# not hit pinned Alpha through another application's window.
window_menu
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-menu-unpin.json" 20 \
    --press "Always on Top" || fail G-WINDOW-MENU "could not restore ordinary stacking"
cstate "any(.above[]; . == $alpha_id) | not" "Alpha unpinned" || fail G-WINDOW-MENU "Alpha stayed above later test windows"

# GNOME's window-manager keys (org.gnome.desktop.wm.keybindings).
sleep 1
xdotool key alt+space
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-wm-menu.json" 20 ||
    fail G-WM-KEYS "accessibility dump failed"
showing "$ARTIFACTS/a11y-wm-menu.json" "Hide" || fail G-WM-KEYS "Alt+Space opened no window menu"
keyboard_window_menu_proof "$ARTIFACTS/a11y-wm-menu.json"
xdotool key Escape
sleep 1
before_w="$(jq -r '.focused_rect[2]' "$CSTATE")"
xdotool key alt+F10
cstate ".focused_rect[2] == $WIDTH" "maximized" || fail G-WM-KEYS "Alt+F10 did not maximize"
xdotool key alt+F10
cstate ".focused_rect[2] == $before_w" "restored" || fail G-WM-KEYS "Alt+F10 again did not restore"
first_ws="$(jq -r '.active_workspace' "$CSTATE")"
xdotool key super+End
cstate ".active_workspace != $first_ws" "last workspace" || fail G-WM-KEYS "Super+End stayed put"
xdotool key super+Home
cstate ".active_workspace == $first_ws" "first workspace" || fail G-WM-KEYS "Super+Home did not come back"
pass G-WM-KEYS "Alt+Space, Alt+F10 and Super+End/Home do what GNOME's window-manager keys do"

# G-EXT-RESTORE: the shell put Tiling Shell's originals back once at
# start, before grabbing, and left the key the user changed alone.
grep -qF 'extension settings: tilingshell org.gnome.desktop.wm.keybindings maximize Restored' "$LOG" ||
    fail G-EXT-RESTORE "maximize was not restored from Tiling Shell's backup"
grep -qF 'extension settings: tilingshell org.gnome.desktop.wm.keybindings unmaximize Kept' "$LOG" ||
    fail G-EXT-RESTORE "the user's unmaximize was not kept"
[ "$(gsettings get org.gnome.desktop.wm.keybindings maximize)" = "['<Super>Up']" ] ||
    fail G-EXT-RESTORE "maximize is $(gsettings get org.gnome.desktop.wm.keybindings maximize)"
[ "$(gsettings get org.gnome.mutter.keybindings toggle-tiled-left)" = "['<Super>Left']" ] ||
    fail G-EXT-RESTORE "toggle-tiled-left is $(gsettings get org.gnome.mutter.keybindings toggle-tiled-left)"
grep -qx 'tilingshell org.gnome.desktop.wm.keybindings maximize' \
    "$XDG_STATE_HOME/tuna-desktop/restored-extension-settings" ||
    fail G-EXT-RESTORE "the restore was not recorded"
before_w="$(jq -r '.focused_rect[2]' "$CSTATE")"
xdotool key super+Left
cstate ".focused_rect[2] == $WIDTH / 2" "tiled left" ||
    fail G-EXT-RESTORE "the restored Super+Left did not tile"
xdotool key super+Left
cstate ".focused_rect[2] == $before_w" "untiled" || fail G-EXT-RESTORE "Super+Left again did not untile"
pass G-EXT-RESTORE "Tiling Shell's cleared maximize and toggle-tiled-left came back once; the user's unmaximize stayed"

# G-WM-KEYS-PARITY: GNOME 51's other window keys, bound the way Dakota
# binds show-desktop (Super+D) and as a user binds toggle-fullscreen.
parity_mark="$(log_mark)"
tuna_gsettings_set org.gnome.desktop.wm.keybindings show-desktop "['<Super>d']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings toggle-fullscreen "['<Super>F11']"
log_wait "$parity_mark" "tuna-shell-gtk: keybindings:" 10 ||
    fail G-WM-KEYS-PARITY "the shell did not regrab after show-desktop and toggle-fullscreen were bound"
sleep 1
parity_focus="$(jq -r '.focused' "$CSTATE")"
xdotool key super+d
cstate ".focused == null and any(.minimized[]; . == $parity_focus)" "desktop shown" ||
    fail G-WM-KEYS-PARITY "Super+D (show-desktop) did not hide the windows"
grep -qF 'showing the desktop on workspace' "$LOG" || fail G-WM-KEYS-PARITY "no show-desktop in the log"
xdotool key super+d
cstate ".focused == $parity_focus and (any(.minimized[]; . == $parity_focus) | not)" "desktop hidden" ||
    fail G-WM-KEYS-PARITY "Super+D again did not bring the windows back"
fkey_tap Super_L ffc8 || fail G-WM-KEYS-PARITY "Super+F11 tap failed"
cstate ".focused_rect[2] == $WIDTH and .focused_rect[3] == $HEIGHT and .focused_rect[1] == 0" "fullscreen" ||
    fail G-WM-KEYS-PARITY "Super+F11 (toggle-fullscreen) did not fullscreen"
fkey_tap Super_L ffc8 || fail G-WM-KEYS-PARITY "Super+F11 tap failed"
cstate ".focused_rect[3] != $HEIGHT" "restored" || fail G-WM-KEYS-PARITY "Super+F11 again did not leave fullscreen"
tuna_gsettings_reset org.gnome.desktop.wm.keybindings show-desktop
tuna_gsettings_reset org.gnome.desktop.wm.keybindings toggle-fullscreen
sleep 1
pass G-WM-KEYS-PARITY "Super+D shows the desktop and brings it back; a bound toggle-fullscreen fullscreens and restores"

# The window-manager keys follow org.gnome.desktop.wm.keybindings, the
# compositor's defaults standing aside: rebinding maximize moves it.
cstate ".focused_rect[2] != $WIDTH" "not maximized" ||
    fail G-WM-REBIND "the focused window is maximized before the test"
tuna_gsettings_set org.gnome.desktop.wm.keybindings maximize "['<Super>F9']"
for _ in $(seq 1 20); do grep -qF 'maximize on ["<Super>F9"]' "$LOG" && break; sleep 0.3; done
sleep 0.5
xdotool key super+Up
sleep 1.5
cstate ".focused_rect[2] != $WIDTH" "unbound" 3 ||
    fail G-WM-REBIND "Super+Up still maximized after maximize moved to Super+F9"
fkey_tap Super_L ffc6 || fail G-WM-REBIND "Super+F9 tap failed"
cstate ".focused_rect[2] == $WIDTH" "rebound" || fail G-WM-REBIND "Super+F9 did not maximize"
xdotool key super+Down
cstate ".focused_rect[2] != $WIDTH" "restored" || fail G-WM-REBIND "Super+Down did not restore"
# Disabled (GNOME Settings' Backspace writes the empty list): no chord
# maximizes, neither GNOME's default nor the one just unbound.
rebind_mark="$(log_mark)"
tuna_gsettings_set org.gnome.desktop.wm.keybindings maximize "[]"
log_wait "$rebind_mark" 'tuna-shell-gtk: keybindings: .* maximize on \[\]' 10 ||
    fail G-WM-REBIND "the shell did not drop maximize's grab when it was disabled"
sleep 0.5
xdotool key super+Up
sleep 1.5
cstate ".focused_rect[2] != $WIDTH" "Super+Up disabled" 3 ||
    fail G-WM-REBIND "Super+Up still maximized with maximize disabled"
fkey_tap Super_L ffc6 || fail G-WM-REBIND "Super+F9 tap failed"
sleep 1.5
cstate ".focused_rect[2] != $WIDTH" "Super+F9 disabled" 3 ||
    fail G-WM-REBIND "Super+F9 still maximized with maximize disabled"
# Reset: GNOME's default works again.
rebind_mark="$(log_mark)"
tuna_gsettings_reset org.gnome.desktop.wm.keybindings maximize
log_wait "$rebind_mark" 'tuna-shell-gtk: keybindings: .* maximize on \["<Super>Up"\]' 10 ||
    fail G-WM-REBIND "the shell did not grab Super+Up again after maximize was reset"
sleep 0.5
xdotool key super+Up
cstate ".focused_rect[2] == $WIDTH" "maximized after reset" ||
    fail G-WM-REBIND "Super+Up did not maximize after maximize was reset"
xdotool key super+Down
cstate ".focused_rect[2] != $WIDTH" "restored after reset" ||
    fail G-WM-REBIND "Super+Down did not restore after maximize was reset"
sleep 1
pass G-WM-REBIND "GNOME's maximize key rebinds (the old chord stops, the new one maximizes), disabled no chord maximizes, and reset Super+Up does again"

# G-WM-KEYS-NUMBERED: keys GNOME ships unbound, on chords nothing grabs:
# Super+F3 switch-to-workspace-2, Super+F4 move-to-workspace-2, Super+F5
# toggle-above, Super+F6 toggle-on-all-workspaces.
numbered_tap() { fkey_tap Super_L "$1" || fail G-WM-KEYS-NUMBERED "the $2 tap failed"; }
# What the four keys change; the gate ends with it as it began.
numbered_state() {
    jq -c '[.active_workspace, .workspaces, .focused, .above, .stacking,
        [.windows[] | [.id, .workspace, .on_all_workspaces, .rect]]]' "$CSTATE"
}
# Workspace 2 is there to go to: dynamic workspaces keep an empty one last.
numbered_second() {
    cstate ".active_workspace == $numbered_home and .workspaces[0] == $numbered_home and (.workspaces | length) >= 2" "workspace 2 exists" ||
        fail G-WM-KEYS-NUMBERED "not on the first of at least two workspaces $1"
    numbered_two="$(jq -r '.workspaces[1]' "$CSTATE")"
}
numbered_home="$(jq -r '.active_workspace' "$CSTATE")"
numbered_window="$(jq -r '.focused' "$CSTATE")"
numbered_second "before the test"
# Another window keeps the first workspace occupied while this one is away.
cstate "any(.windows[]; .id != $numbered_window and .workspace == $numbered_home) and any(.windows[]; .id == $numbered_window and .on_all_workspaces == false) and (any(.above[]; . == $numbered_window) | not)" "ordinary focused window" ||
    fail G-WM-KEYS-NUMBERED "the focused window is alone, above or on all workspaces before the test"
numbered_before="$(numbered_state)"
for numbered_key in ffc0 ffc1 ffc2 ffc3; do numbered_tap "$numbered_key" "unbound chord $numbered_key"; done
sleep 1.5
[ "$(numbered_state)" = "$numbered_before" ] ||
    fail G-WM-KEYS-NUMBERED "Super+F3..F6 acted before they were bound: $numbered_before became $(numbered_state)"
# Four more grabs: the shell has all of the keys, not just the first.
numbered_grabs="$(grep -o 'tuna-shell-gtk: keybindings: [0-9]* grabs' "$LOG" | tail -1 | tr -dc '0-9')"
numbered_mark="$(log_mark)"
tuna_gsettings_set org.gnome.desktop.wm.keybindings switch-to-workspace-2 "['<Super>F3']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings move-to-workspace-2 "['<Super>F4']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings toggle-above "['<Super>F5']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings toggle-on-all-workspaces "['<Super>F6']"
log_wait "$numbered_mark" "tuna-shell-gtk: keybindings: $((numbered_grabs + 4)) grabs" 10 ||
    fail G-WM-KEYS-NUMBERED "the shell did not grab the four keys once they were bound"
sleep 1
numbered_tap ffc0 "switch-to-workspace-2"
cstate ".active_workspace == $numbered_two and .workspaces[1] == $numbered_two and any(.windows[]; .id == $numbered_window and .workspace == $numbered_home)" "workspace 2" ||
    fail G-WM-KEYS-NUMBERED "Super+F3 (switch-to-workspace-2) did not switch to workspace 2 alone"
xdotool key super+Home
cstate ".active_workspace == $numbered_home and .focused == $numbered_window" "back from workspace 2" ||
    fail G-WM-KEYS-NUMBERED "Super+Home did not return from workspace 2"
numbered_second "before move-to-workspace-2"
numbered_tap ffc1 "move-to-workspace-2"
cstate ".active_workspace == $numbered_two and .workspaces[1] == $numbered_two and .focused == $numbered_window and [.windows[] | select(.workspace == $numbered_two) | .id] == [$numbered_window]" "window on workspace 2" ||
    fail G-WM-KEYS-NUMBERED "Super+F4 (move-to-workspace-2) did not move the focused window to workspace 2 and follow it"
xdotool key super+shift+Home
cstate ".active_workspace == $numbered_home and .focused == $numbered_window and any(.windows[]; .id == $numbered_window and .workspace == $numbered_home)" "window back" ||
    fail G-WM-KEYS-NUMBERED "Super+Shift+Home did not bring the window back"
numbered_tap ffc2 "toggle-above"
cstate "any(.above[]; . == $numbered_window)" "above" ||
    fail G-WM-KEYS-NUMBERED "Super+F5 (toggle-above) did not keep the window above"
numbered_tap ffc2 "toggle-above"
cstate "any(.above[]; . == $numbered_window) | not" "no longer above" ||
    fail G-WM-KEYS-NUMBERED "Super+F5 again left the window above"
numbered_second "before toggle-on-all-workspaces"
numbered_tap ffc3 "toggle-on-all-workspaces"
cstate "any(.windows[]; .id == $numbered_window and .on_all_workspaces)" "on all workspaces" ||
    fail G-WM-KEYS-NUMBERED "Super+F6 (toggle-on-all-workspaces) did not put the window on all workspaces"
numbered_tap ffc0 "switch-to-workspace-2"
cstate ".active_workspace == $numbered_two and [.windows[] | select(.workspace == $numbered_two) | .id] == [$numbered_window]" "window on both workspaces" ||
    fail G-WM-KEYS-NUMBERED "the window on all workspaces, and it alone, is not on workspace 2"
xdotool key super+Home
cstate ".active_workspace == $numbered_home and .focused == $numbered_window" "back with the window" ||
    fail G-WM-KEYS-NUMBERED "Super+Home did not return with the window on all workspaces"
numbered_tap ffc3 "toggle-on-all-workspaces"
cstate "any(.windows[]; .id == $numbered_window and .on_all_workspaces == false)" "on one workspace" ||
    fail G-WM-KEYS-NUMBERED "Super+F6 again left the window on all workspaces"
numbered_second "after toggle-on-all-workspaces"
numbered_tap ffc0 "switch-to-workspace-2"
cstate ".active_workspace == $numbered_two and any(.windows[]; .id == $numbered_window and .workspace == $numbered_home) and (any(.windows[]; .workspace == $numbered_two) | not)" "window left behind" ||
    fail G-WM-KEYS-NUMBERED "the window still follows to workspace 2 after the second Super+F6"
xdotool key super+Home
cstate ".active_workspace == $numbered_home and .focused == $numbered_window" "home" ||
    fail G-WM-KEYS-NUMBERED "Super+Home did not return at the end"
numbered_mark="$(log_mark)"
for numbered_key in switch-to-workspace-2 move-to-workspace-2 toggle-above toggle-on-all-workspaces; do
    tuna_gsettings_reset org.gnome.desktop.wm.keybindings "$numbered_key"
done
log_wait "$numbered_mark" "tuna-shell-gtk: keybindings: $numbered_grabs grabs" 10 ||
    fail G-WM-KEYS-NUMBERED "the shell did not drop the four keys once they were reset"
sleep 1
for numbered_key in ffc0 ffc1 ffc2 ffc3; do numbered_tap "$numbered_key" "reset chord $numbered_key"; done
sleep 1.5
[ "$(numbered_state)" = "$numbered_before" ] ||
    fail G-WM-KEYS-NUMBERED "after the reset Super+F3..F6 still act, or the windows are not as they were: $numbered_before became $(numbered_state)"
pass G-WM-KEYS-NUMBERED "bound by the user, switch-to-workspace-2, move-to-workspace-2, toggle-above and toggle-on-all-workspaces act on real keys and undo on a second press; unbound and reset, their chords do nothing"

# G-WM-KEYS-NUMBERED-ALL: the other numbers, 3 to 12, on 12 fixed workspaces.
# Super+F3 (switch-to-workspace-N) and Super+F4 (move-to-workspace-N), which
# G-WM-KEYS-NUMBERED just showed nothing else grabs, are rebound for each N.
all_tap() { fkey_tap Super_L "$1" || fail G-WM-KEYS-NUMBERED-ALL "the $2 tap failed"; }
all_unbind() {
    tuna_gsettings_reset org.gnome.desktop.wm.keybindings "switch-to-workspace-$1"
    tuna_gsettings_reset org.gnome.desktop.wm.keybindings "move-to-workspace-$1"
}
# Where every window but $1 (0: every window) is, and the workspaces.
all_places() {
    jq -c --argjson but "$1" '[.workspaces, ([.windows[] | select(.id != $but) | [.id, .workspace, .on_all_workspaces]] | sort)]' "$CSTATE"
}
# A press that did nothing leaves the window focused on the first workspace.
all_home=".active_workspace == $numbered_home and .workspaces[0] == $numbered_home and .focused == $numbered_window and any(.windows[]; .id == $numbered_window and .workspace == $numbered_home)"
cstate "$all_home" "home before the numbers" ||
    fail G-WM-KEYS-NUMBERED-ALL "the window is not focused on the first workspace before the test"
all_before="$(numbered_state)"
tuna_gsettings_set org.gnome.desktop.wm.preferences num-workspaces 12
tuna_gsettings_set org.gnome.mutter dynamic-workspaces false
cstate "(.multitasking.dynamic_workspaces | not) and (.workspaces | length) == 12 and $all_home" "12 fixed workspaces" ||
    fail G-WM-KEYS-NUMBERED-ALL "num-workspaces 12 did not keep 12 fixed workspaces with the window on the first"
all_windows="$(all_places 0)"
all_others="$(all_places "$numbered_window")"
all_n=3
while [ "$all_n" -le 12 ]; do
    all_mark="$(log_mark)"
    [ "$all_n" = 3 ] || all_unbind $((all_n - 1))
    tuna_gsettings_set org.gnome.desktop.wm.keybindings "switch-to-workspace-$all_n" "['<Super>F3']"
    tuna_gsettings_set org.gnome.desktop.wm.keybindings "move-to-workspace-$all_n" "['<Super>F4']"
    # Only with both new keys bound are there two grabs more again.
    log_wait "$all_mark" "tuna-shell-gtk: keybindings: $((numbered_grabs + 2)) grabs" 10 ||
        fail G-WM-KEYS-NUMBERED-ALL "the shell did not grab the two keys of workspace $all_n"
    sleep 0.5
    all_tap ffc0 "switch-to-workspace-$all_n"
    cstate ".active_workspace == .workspaces[$((all_n - 1))]" "workspace $all_n" ||
        fail G-WM-KEYS-NUMBERED-ALL "Super+F3 (switch-to-workspace-$all_n) did not switch to workspace $all_n"
    [ "$(all_places 0)" = "$all_windows" ] ||
        fail G-WM-KEYS-NUMBERED-ALL "switch-to-workspace-$all_n moved more than the active workspace: $all_windows became $(all_places 0)"
    xdotool key super+Home
    cstate "$all_home" "back from workspace $all_n" ||
        fail G-WM-KEYS-NUMBERED-ALL "Super+Home did not return from workspace $all_n"
    all_tap ffc1 "move-to-workspace-$all_n"
    cstate ".workspaces[$((all_n - 1))] as \$to | .active_workspace == \$to and .focused == $numbered_window and any(.windows[]; .id == $numbered_window and .workspace == \$to)" "window on workspace $all_n" ||
        fail G-WM-KEYS-NUMBERED-ALL "Super+F4 (move-to-workspace-$all_n) did not move the focused window to workspace $all_n and follow it"
    [ "$(all_places "$numbered_window")" = "$all_others" ] ||
        fail G-WM-KEYS-NUMBERED-ALL "move-to-workspace-$all_n moved more than the focused window: $all_others became $(all_places "$numbered_window")"
    xdotool key super+shift+Home
    cstate "$all_home" "window back from workspace $all_n" ||
        fail G-WM-KEYS-NUMBERED-ALL "Super+Shift+Home did not bring the window back from workspace $all_n"
    all_n=$((all_n + 1))
done
# Negative control: with 4 workspaces there is no 12th to go to. The chords
# are still bound to it.
tuna_gsettings_set org.gnome.desktop.wm.preferences num-workspaces 4
cstate "(.workspaces | length) == 4 and $all_home" "4 fixed workspaces" ||
    fail G-WM-KEYS-NUMBERED-ALL "num-workspaces 4 did not keep 4 fixed workspaces"
sleep 1
all_four="$(numbered_state)"
all_tap ffc0 "switch-to-workspace-12 of 4"
all_tap ffc1 "move-to-workspace-12 of 4"
sleep 1.5
[ "$(numbered_state)" = "$all_four" ] ||
    fail G-WM-KEYS-NUMBERED-ALL "with 4 workspaces the keys for workspace 12 still act: $all_four became $(numbered_state)"
all_mark="$(log_mark)"
all_unbind 12
log_wait "$all_mark" "tuna-shell-gtk: keybindings: $numbered_grabs grabs" 10 ||
    fail G-WM-KEYS-NUMBERED-ALL "the shell did not drop the two keys once they were reset"
tuna_gsettings_reset org.gnome.mutter dynamic-workspaces
tuna_gsettings_reset org.gnome.desktop.wm.preferences num-workspaces
cstate ".multitasking.dynamic_workspaces and (.workspaces | length) == $(echo "$all_before" | jq '.[1] | length') and $all_home" "dynamic workspaces again" ||
    fail G-WM-KEYS-NUMBERED-ALL "resetting the workspace settings did not bring the dynamic workspaces back"
sleep 1
[ "$(numbered_state)" = "$all_before" ] ||
    fail G-WM-KEYS-NUMBERED-ALL "the windows or workspaces are not as they were: $all_before became $(numbered_state)"
pass G-WM-KEYS-NUMBERED-ALL "bound by the user, switch-to-workspace-3 to -12 go to their workspace and nothing else moves, move-to-workspace-3 to -12 take the focused window there and follow it; with 4 workspaces the keys for the 12th do nothing"

# G-WM-KEYS-PLACE and G-WM-KEYS-STACK: GNOME's unbound placement and stacking
# keys on two dedicated windows of one size, closed again at the end.
keys_before="$(numbered_state)"
keys_pids=""
keys_ids=""
for keys_title in "Keys One" "Keys Two"; do
    TUNA_TEST_SIZE=480x320 WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
        "$keys_title" '#1a5fb4' >"$ARTIFACTS/window-$keys_title.log" 2>&1 &
    keys_pids="$keys_pids $!"
    keys_app="tuna-test-$(echo "$keys_title" | tr '[:upper:]' '[:lower:]')"
    cstate ".focused_app_id == \"$keys_app\" and .focused_rect != null" "$keys_title mapped" ||
        fail G-WM-KEYS-PLACE "the $keys_title window never mapped focused"
    sleep 1
    keys_ids="$keys_ids $(jq -r '.focused' "$CSTATE")"
done
keys_one="$(echo "$keys_ids" | awk '{print $1}')"
keys_two="$(echo "$keys_ids" | awk '{print $2}')"
keys_rect() { jq -r '.focused_rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE"; }
# Keys Two is focused at rect $1 $2 $3 $4.
keys_at() { cstate ".focused == $keys_two and .focused_rect == [$1, $2, $3, $4]" "$5"; }

# The work area, as the compositor maximizes into it.
read -r keys_x keys_y keys_w keys_h <<EOF
$(keys_rect)
EOF
xdotool key super+Up
cstate ".focused_rect[2] == $WIDTH" "maximized for the work area" ||
    fail G-WM-KEYS-PLACE "Super+Up did not maximize"
sleep 1
read -r work_x work_y work_w work_h <<EOF
$(keys_rect)
EOF
xdotool key super+Down
keys_at "$keys_x" "$keys_y" "$keys_w" "$keys_h" "unmaximized" ||
    fail G-WM-KEYS-PLACE "Super+Down did not restore the window"
sleep 1
[ "$keys_y" != "$work_y" ] || [ "$keys_h" != "$work_h" ] ||
    fail G-WM-KEYS-PLACE "the window already fills the work area's height"
[ "$keys_x" != "$work_x" ] || [ "$keys_w" != "$work_w" ] ||
    fail G-WM-KEYS-PLACE "the window already fills the work area's width"

# NAME:KEYSYM:F-KEY, all on Super+Ctrl.
keys_place="maximize-vertically:ffbe:F1 maximize-horizontally:ffbf:F2 move-to-corner-nw:ffc0:F3
    move-to-corner-ne:ffc1:F4 move-to-corner-sw:ffc2:F5 move-to-corner-se:ffc3:F6 move-to-side-n:ffc4:F7
    move-to-side-s:ffc5:F8 move-to-side-e:ffc6:F9 move-to-side-w:ffc7:F10 move-to-center:ffc8:F11"
place_tap() { fkey_tap "Super_L Control_L" "$1" || fail G-WM-KEYS-PLACE "the $2 tap failed"; }
place_tap_all() {
    for keys_bind in $keys_place; do
        keys_sym="${keys_bind#*:}"
        place_tap "${keys_sym%:*}" "$1 ${keys_bind%%:*}"
    done
}
keys_unbound="$(numbered_state)"
place_tap_all unbound
sleep 1.5
[ "$(numbered_state)" = "$keys_unbound" ] ||
    fail G-WM-KEYS-PLACE "Super+Ctrl+F1..F11 acted before they were bound: $keys_unbound became $(numbered_state)"
keys_mark="$(log_mark)"
for keys_bind in $keys_place; do
    tuna_gsettings_set org.gnome.desktop.wm.keybindings "${keys_bind%%:*}" "['<Super><Control>${keys_bind##*:}']"
done
log_wait "$keys_mark" "tuna-shell-gtk: keybindings: $((numbered_grabs + 11)) grabs" 10 ||
    fail G-WM-KEYS-PLACE "the shell did not grab the eleven keys once they were bound"
sleep 1
keys_cx=$((work_x + (work_w - keys_w) / 2))
keys_cy=$((work_y + (work_h - keys_h) / 2))
# The other window goes to the centre too, where G-WM-KEYS-STACK wants it.
xdotool key alt+Tab
cstate ".focused == $keys_one" "the other window" || fail G-WM-KEYS-PLACE "Alt+Tab did not reach Keys One"
sleep 1
place_tap ffc8 "move-to-center"
cstate ".focused == $keys_one and .focused_rect == [$keys_cx, $keys_cy, $keys_w, $keys_h]" "Keys One centred" ||
    fail G-WM-KEYS-PLACE "move-to-center did not centre Keys One in the work area"
sleep 0.5
xdotool key alt+Tab
keys_at "$keys_x" "$keys_y" "$keys_w" "$keys_h" "back to Keys Two" ||
    fail G-WM-KEYS-PLACE "Alt+Tab did not come back to Keys Two"
sleep 1

place_tap ffbe "maximize-vertically"
keys_at "$keys_x" "$work_y" "$keys_w" "$work_h" "maximized vertically" ||
    fail G-WM-KEYS-PLACE "maximize-vertically did not fill the work area's height alone"
sleep 1
place_tap ffbe "maximize-vertically"
keys_at "$keys_x" "$keys_y" "$keys_w" "$keys_h" "vertical undone" ||
    fail G-WM-KEYS-PLACE "a second maximize-vertically did not restore the window"
sleep 1
place_tap ffbf "maximize-horizontally"
keys_at "$work_x" "$keys_y" "$work_w" "$keys_h" "maximized horizontally" ||
    fail G-WM-KEYS-PLACE "maximize-horizontally did not fill the work area's width alone"
sleep 1
place_tap ffbf "maximize-horizontally"
keys_at "$keys_x" "$keys_y" "$keys_w" "$keys_h" "horizontal undone" ||
    fail G-WM-KEYS-PLACE "a second maximize-horizontally did not restore the window"
sleep 1

keys_right=$((work_x + work_w - keys_w))
keys_bottom=$((work_y + work_h - keys_h))
# $1 keysym, $2 key, $3 x, $4 y: the press moves the window there, size kept.
place_step() {
    jq -e ".focused_rect != [$3, $4, $keys_w, $keys_h]" "$CSTATE" >/dev/null ||
        fail G-WM-KEYS-PLACE "the window is where $2 puts it before the press"
    place_tap "$1" "$2"
    keys_at "$3" "$4" "$keys_w" "$keys_h" "$2" ||
        fail G-WM-KEYS-PLACE "$2 did not move the window to $3,$4 in the work area, size kept"
    sleep 0.5
}
place_step ffc3 move-to-corner-se "$keys_right" "$keys_bottom"
place_step ffc2 move-to-corner-sw "$work_x" "$keys_bottom"
place_step ffc0 move-to-corner-nw "$work_x" "$work_y"
place_step ffc1 move-to-corner-ne "$keys_right" "$work_y"
place_step ffc8 move-to-center "$keys_cx" "$keys_cy"
# A side keeps the other axis.
place_step ffc4 move-to-side-n "$keys_cx" "$work_y"
place_step ffc6 move-to-side-e "$keys_right" "$work_y"
place_step ffc5 move-to-side-s "$keys_right" "$keys_bottom"
place_step ffc7 move-to-side-w "$work_x" "$keys_bottom"
place_step ffc8 move-to-center "$keys_cx" "$keys_cy"

keys_mark="$(log_mark)"
for keys_bind in $keys_place; do
    tuna_gsettings_reset org.gnome.desktop.wm.keybindings "${keys_bind%%:*}"
done
log_wait "$keys_mark" "tuna-shell-gtk: keybindings: $numbered_grabs grabs" 10 ||
    fail G-WM-KEYS-PLACE "the shell did not drop the eleven keys once they were reset"
sleep 1
keys_unbound="$(numbered_state)"
place_tap_all reset
sleep 1.5
[ "$(numbered_state)" = "$keys_unbound" ] ||
    fail G-WM-KEYS-PLACE "after the reset Super+Ctrl+F1..F11 still act: $keys_unbound became $(numbered_state)"
pass G-WM-KEYS-PLACE "bound by the user, maximize-vertically/-horizontally stretch a floating window over the work area on one axis and a second press restores it; the four move-to-corner, four move-to-side and move-to-center keys place it in the work area with its size kept; unbound and reset, their chords do nothing"

# G-WM-KEYS-STACK: both windows are centred, so they overlap exactly, and
# Keys Two is focused on top.
cstate ".focused == $keys_two and .stacking[-1] == $keys_two and ([.windows[] | select(.id == $keys_one or .id == $keys_two) | .rect] | length == 2 and .[0] == .[1]) and (any(.above[]; . == $keys_two) | not)" "overlapping windows" ||
    fail G-WM-KEYS-STACK "the two windows do not overlap with Keys Two on top"
stack_tap() { fkey_tap Super_L "$1" || fail G-WM-KEYS-STACK "the $2 tap failed"; }
keys_unbound="$(numbered_state)"
for keys_sym in ffc0 ffc1 ffc2 ffc3; do stack_tap "$keys_sym" "unbound chord $keys_sym"; done
sleep 1.5
[ "$(numbered_state)" = "$keys_unbound" ] ||
    fail G-WM-KEYS-STACK "Super+F3..F6 acted before they were bound: $keys_unbound became $(numbered_state)"
keys_mark="$(log_mark)"
tuna_gsettings_set org.gnome.desktop.wm.keybindings raise "['<Super>F3']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings lower "['<Super>F4']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings raise-or-lower "['<Super>F5']"
tuna_gsettings_set org.gnome.desktop.wm.keybindings always-on-top "['<Super>F6']"
log_wait "$keys_mark" "tuna-shell-gtk: keybindings: $((numbered_grabs + 4)) grabs" 10 ||
    fail G-WM-KEYS-STACK "the shell did not grab the four keys once they were bound"
sleep 1
stack_lowered=".stacking[0] == $keys_two and .focused == $keys_two"
stack_raised=".stacking[-1] == $keys_two and .focused == $keys_two"
stack_tap ffc1 "lower"
cstate "$stack_lowered" "lowered" || fail G-WM-KEYS-STACK "lower did not put the window under the others"
sleep 0.5
stack_tap ffc0 "raise"
cstate "$stack_raised" "raised" || fail G-WM-KEYS-STACK "raise did not put the window on top"
sleep 0.5
stack_tap ffc2 "raise-or-lower"
cstate "$stack_lowered" "lowered from the top" ||
    fail G-WM-KEYS-STACK "raise-or-lower did not lower the window that was on top"
sleep 0.5
stack_tap ffc2 "raise-or-lower"
cstate "$stack_raised" "raised from beneath" ||
    fail G-WM-KEYS-STACK "raise-or-lower did not raise the covered window"
sleep 0.5
stack_tap ffc3 "always-on-top"
cstate "any(.above[]; . == $keys_two)" "above" || fail G-WM-KEYS-STACK "always-on-top did not keep the window above"
sleep 0.5
stack_tap ffc3 "always-on-top"
cstate "any(.above[]; . == $keys_two) | not" "no longer above" ||
    fail G-WM-KEYS-STACK "a second always-on-top left the window above"
keys_mark="$(log_mark)"
for keys_key in raise lower raise-or-lower always-on-top; do
    tuna_gsettings_reset org.gnome.desktop.wm.keybindings "$keys_key"
done
log_wait "$keys_mark" "tuna-shell-gtk: keybindings: $numbered_grabs grabs" 10 ||
    fail G-WM-KEYS-STACK "the shell did not drop the four keys once they were reset"
sleep 1
keys_unbound="$(numbered_state)"
for keys_sym in ffc0 ffc1 ffc2 ffc3; do stack_tap "$keys_sym" "reset chord $keys_sym"; done
sleep 1.5
[ "$(numbered_state)" = "$keys_unbound" ] ||
    fail G-WM-KEYS-STACK "after the reset Super+F3..F6 still act: $keys_unbound became $(numbered_state)"
echo "$keys_pids" | xargs kill 2>/dev/null || true
cstate "(any(.windows[]; .id == $keys_one or .id == $keys_two) | not) and .focused == $numbered_window" "fixtures gone" ||
    fail G-WM-KEYS-STACK "closing the two windows did not give the focus back"
sleep 1
[ "$(numbered_state)" = "$keys_before" ] ||
    fail G-WM-KEYS-STACK "the windows or workspaces are not as they were: $keys_before became $(numbered_state)"
pass G-WM-KEYS-STACK "bound by the user, lower puts the focused window under the others and raise on top, raise-or-lower lowers it from the top and raises it when covered, always-on-top turns on and off; unbound and reset, their chords do nothing"

# GNOME's size-change transition (#496, windowManager.js
# _sizeChangeWindow): the window stays on its old frame until the client
# draws the new size, then eases 250 ms (ease-out-quad) to it while a
# snapshot of the old frame fades over it. The compositor records every
# frame it draws; each key's record must show intermediate geometry,
# never new content larger than its final size, and settle in 250 ms
# plus a frame-timing tolerance. With animations off it is instant.
SIZE_CHANGE_TOLERANCE_MS=150
size_change() {
    # $1 key, $2 label. Leaves the finished record in size-change-$2.json.
    sc_seq="$(jq -r '.size_changes.last_seq' "$CSTATE")"
    sc_window="$(jq -r '.focused' "$CSTATE")"
    xdotool key "$1"
    cstate "(.size_changes.in_flight | length) == 0 and any(.size_changes.history[]; .seq > $sc_seq and .window == $sc_window)" "$2 settled" 10 ||
        return 1
    jq -e "[.size_changes.history[] | select(.seq > $sc_seq and .window == $sc_window)] | last" \
        "$CSTATE" >"$ARTIFACTS/size-change-$2.json"
}
size_change_animated() {
    # $1 label: the record completed, moved through intermediate
    # geometry, never stretched past the final size, and settled in time.
    jq -e --argjson tol "$SIZE_CHANGE_TOLERANCE_MS" '
        def between(a; b; v): v > ([a, b] | min) and v < ([a, b] | max);
        . as $r
        | .outcome == "completed"
        and (.samples | length) >= 2
        and any(.samples[]; . as $s | any(range(0; 4); between($r.from[.]; $r.last[.]; $s.live[.])))
        and all(.samples[]; .live[2] <= $r.last[2] and .live[3] <= $r.last[3])
        and .samples[0].alpha > .samples[-1].alpha
        and .settle_ms >= 200 and .settle_ms <= 250 + $tol
        and .waited_ms <= 500
    ' "$ARTIFACTS/size-change-$1.json" >/dev/null
}
size_change super+Up maximize || fail G-SIZE-CHANGE-ANIM "Super+Up left no settled size-change record"
size_change_animated maximize ||
    fail G-SIZE-CHANGE-ANIM "maximize did not ease from the old frame to the new size in 250 ms: $(cat "$ARTIFACTS/size-change-maximize.json")"
cstate ".focused_rect[2] == $WIDTH" "maximized" || fail G-SIZE-CHANGE-ANIM "Super+Up did not maximize"
size_change super+Down unmaximize || fail G-SIZE-CHANGE-ANIM "Super+Down left no settled size-change record"
size_change_animated unmaximize ||
    fail G-SIZE-CHANGE-ANIM "unmaximize did not ease back to the floating frame: $(cat "$ARTIFACTS/size-change-unmaximize.json")"
size_change super+Left tile-left || fail G-SIZE-CHANGE-ANIM "Super+Left left no settled size-change record"
size_change_animated tile-left ||
    fail G-SIZE-CHANGE-ANIM "half-tiling left did not ease into the left half: $(cat "$ARTIFACTS/size-change-tile-left.json")"
cstate ".focused_rect == [0, 32, $((WIDTH / 2)), $((HEIGHT - 32))]" "tiled left" ||
    fail G-SIZE-CHANGE-ANIM "Super+Left did not tile the left half"
# Exact frames on the proof clock (G-ANIMATION-CLOCK): frozen at 0 ms
# the transition sits on its first frame, the old-frame snapshot fully
# over the window, so the screen must still show the old frame upright;
# 125 ms is exactly half way (ease-out-quad 0.75, snapshot alpha 0.25).
scrot "$ARTIFACTS/size-change-before.png" >/dev/null
anim_clock 0
cstate '.animation_clock_manual' "size change clock frozen" ||
    fail G-SIZE-CHANGE-ANIM "the proof clock did not freeze"
seq_mid="$(jq -r '.size_changes.last_seq' "$CSTATE")"
xdotool key super+Left
cstate ".size_changes.in_flight | any(.seq > $seq_mid and .phase == \"animating\" and .snapshot_alpha == 1)" "first frame" 10 ||
    fail G-SIZE-CHANGE-ANIM "untiling did not start on the frozen clock"
sleep 0.3
scrot "$ARTIFACTS/size-change-0ms.png" >/dev/null
snapshot_state "$CSTATE" "$ARTIFACTS/size-change-0ms.json"
"$PY" - "$ARTIFACTS/size-change-before.png" "$ARTIFACTS/size-change-0ms.png" "$((WIDTH / 2))" "$HEIGHT" <<'PYSNAP' ||
from PIL import Image, ImageChops
import sys
before, first = (Image.open(p).convert("RGB") for p in sys.argv[1:3])
w, h = int(sys.argv[3]), int(sys.argv[4])
# The tiled frame, inside its edges: the snapshot must reproduce it.
box = (8, 40, w - 8, h - 8)
diff = ImageChops.difference(before.crop(box), first.crop(box)).convert("L")
mean = sum(diff.getdata()) / (diff.width * diff.height)
print(f"size-change snapshot mean difference {mean:.2f}")
raise SystemExit(0 if mean < 6 else 1)
PYSNAP
    fail G-SIZE-CHANGE-ANIM "the first frame does not show the old frame as it was (snapshot misdrawn)"
anim_clock 125
cstate ".size_changes.in_flight | any(.seq > $seq_mid and .snapshot_alpha == 0.25 and .live_visible)" "125 ms" ||
    fail G-SIZE-CHANGE-ANIM "the transition was not exactly half way 125 ms in"
sleep 0.3
scrot "$ARTIFACTS/size-change-mid-flight.png" >/dev/null
snapshot_state "$CSTATE" "$ARTIFACTS/size-change-125ms.json"
anim_clock 250
cstate "(.size_changes.in_flight | length) == 0 and any(.size_changes.history[]; .seq > $seq_mid and .outcome == \"completed\" and .settle_ms == 250)" "250 ms" ||
    fail G-SIZE-CHANGE-ANIM "the transition had not settled exactly 250 ms in"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '.animation_clock_manual | not' "size change clock released" ||
    fail G-SIZE-CHANGE-ANIM "removing the clock file did not resume real time"
# Reduced motion (fade-only): the window is in place at once and only
# the old frame fades, still 250 ms.
tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
cstate '.motion_policy == "fade-only"' "size change fade-only" ||
    fail G-SIZE-CHANGE-ANIM "Reduced Motion did not reach the compositor"
size_change_faded() {
    jq -e '. as $r | .outcome == "completed" and (.samples | length) >= 2
        and all(.samples[]; .live == $r.last)
        and .samples[0].alpha > .samples[-1].alpha' "$ARTIFACTS/size-change-$1.json" >/dev/null
}
size_change super+Up maximize-fade || fail G-SIZE-CHANGE-ANIM "Super+Up under Reduced Motion left no record"
size_change_faded maximize-fade ||
    fail G-SIZE-CHANGE-ANIM "Reduced Motion maximize moved instead of fading: $(cat "$ARTIFACTS/size-change-maximize-fade.json")"
size_change super+Down unmaximize-fade || fail G-SIZE-CHANGE-ANIM "Super+Down under Reduced Motion left no record"
size_change_faded unmaximize-fade ||
    fail G-SIZE-CHANGE-ANIM "Reduced Motion unmaximize moved instead of fading: $(cat "$ARTIFACTS/size-change-unmaximize-fade.json")"
tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
cstate '.motion_policy == "full"' "size change full motion" ||
    fail G-SIZE-CHANGE-ANIM "resetting Reduced Motion did not restore full motion"
# Animations off: the layout lands at once and the change is skipped.
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
cstate '(.animations_enabled | not)' "size change animations off" ||
    fail G-SIZE-CHANGE-ANIM "enable-animations false did not reach the compositor"
size_change super+Up maximize-off || fail G-SIZE-CHANGE-ANIM "Super+Up with animations off left no record"
jq -e '.outcome == "skipped" and .reason == "animations-off" and (.samples | length) == 0' \
    "$ARTIFACTS/size-change-maximize-off.json" >/dev/null ||
    fail G-SIZE-CHANGE-ANIM "with animations off the maximize was not instant: $(cat "$ARTIFACTS/size-change-maximize-off.json")"
size_change super+Down unmaximize-off || fail G-SIZE-CHANGE-ANIM "Super+Down with animations off left no record"
jq -e '.outcome == "skipped" and .reason == "animations-off"' \
    "$ARTIFACTS/size-change-unmaximize-off.json" >/dev/null ||
    fail G-SIZE-CHANGE-ANIM "with animations off the unmaximize was not instant"
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.animations_enabled' "size change animations on" ||
    fail G-SIZE-CHANGE-ANIM "enable-animations true did not reach the compositor"
snapshot_state "$CSTATE" "$ARTIFACTS/size-change.json"
pass G-SIZE-CHANGE-ANIM "maximize, unmaximize and half-tiling ease 250 ms from the old frame (exact on the proof clock), never stretch new content, only fade under Reduced Motion, and are instant with animations off"

# The switcher's keys rebind too: switch-applications on Ctrl+J steps
# and commits on Control's release, and Alt+Tab is left to apps.
tuna_gsettings_set org.gnome.desktop.wm.keybindings switch-applications "['<Control>j']"
sleep 1.5
steps="$(grep -c 'switcher Step' "$LOG" || true)"
xdotool key alt+Tab
sleep 1
[ "$(grep -c 'switcher Step' "$LOG")" = "$steps" ] ||
    fail G-SWITCHER-REBIND "Alt+Tab still stepped the switcher after switch-applications moved"
commits="$(grep -c 'switcher Commit' "$LOG" || true)"
xdotool keydown Control_L
xdotool key j
sleep 0.5
xdotool keyup Control_L
sleep 1
[ "$(grep -c 'switcher Step' "$LOG")" -gt "$steps" ] ||
    fail G-SWITCHER-REBIND "Ctrl+J did not step the switcher"
[ "$(grep -c 'switcher Commit' "$LOG")" -gt "$commits" ] ||
    fail G-SWITCHER-REBIND "releasing Control did not commit the switcher"
tuna_gsettings_reset org.gnome.desktop.wm.keybindings switch-applications
sleep 1
pass G-SWITCHER-REBIND "GNOME's switch-applications rebinds: Ctrl+J steps and commits, Alt+Tab goes to apps"

# GNOME's focus policy (org.gnome.desktop.wm.preferences, P-WM-09), which
# the compositor reads live as Mutter does: sloppy focus follows the
# pointer into a window without raising it and keeps focus over the
# desktop; auto-raise lifts the entered window after auto-raise-delay;
# mouse focus drops focus over the desktop; raise-on-click off focuses
# without raising; mouse-button-modifier moves the window drag from Super
# to Alt and resize-with-right-button swaps the resize and menu buttons.
# Two dedicated windows keep the earlier fixtures' stacking untouched.
FOCUS_POINTS="$ROOT/scripts/lib/tuna-focus-points.py"
fp_pids=""
for fp_title in "Focus One" "Focus Two"; do
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
        "$fp_title" '#613583' >"$ARTIFACTS/window-$fp_title.log" 2>&1 &
    fp_pids="$fp_pids $!"
    fp_app="tuna-test-$(echo "$fp_title" | tr '[:upper:]' '[:lower:]')"
    cstate ".focused_app_id == \"$fp_app\"" "$fp_title mapped" ||
        fail G-FOCUS-SLOPPY "the $fp_title window never mapped focused"
done
fp_ids="$(jq -r '[.windows[] | select(.app_id // "" | startswith("tuna-test-focus ")) | .id] | join(" ")' "$CSTATE")"
[ "$(echo "$fp_ids" | wc -w)" = 2 ] || fail G-FOCUS-SLOPPY "expected the two focus-policy windows, got '$fp_ids'"
fp_policy() {
    # $1 jq on .focus_policy, $2 label, $3 gate, $4 failure message
    cstate ".focus_policy | $1" "$2" || fail "$3" "$4"
}
fp_beneath() {
    # shellcheck disable=SC2086 # the window id list
    "$PY" "$FOCUS_POINTS" "$CSTATE" beneath $fp_ids
}
fp_desktop() {
    read -r fp_dx fp_dy <<EOF
$("$PY" "$FOCUS_POINTS" "$CSTATE" desktop "$WIDTH" "$HEIGHT")
EOF
    [ -n "$fp_dy" ] || fail "$1" "no bare desktop point to move the pointer to"
    xdotool mousemove --window "$WID" "$fp_dx" "$fp_dy"
}
tuna_gsettings_set org.gnome.desktop.wm.preferences focus-mode sloppy
fp_policy '.focus_mode == "sloppy"' "sloppy" G-FOCUS-SLOPPY "focus-mode sloppy never reached the compositor"
read -r fp_id fp_x fp_y <<EOF
$(fp_beneath)
EOF
[ -n "$fp_y" ] || fail G-FOCUS-SLOPPY "no unfocused window lies beneath another with a visible point"
xdotool mousemove --window "$WID" "$fp_x" "$fp_y"
cstate ".focused == $fp_id" "sloppy enter" ||
    fail G-FOCUS-SLOPPY "sloppy focus did not focus the window the pointer entered"
sleep 1
cstate ".focused == $fp_id and .stacking[-1] != $fp_id" "sloppy not raised" 2 ||
    fail G-FOCUS-SLOPPY "sloppy focus raised the entered window"
fp_desktop G-FOCUS-SLOPPY
sleep 1
cstate ".focused == $fp_id" "sloppy desktop" 2 ||
    fail G-FOCUS-SLOPPY "sloppy focus dropped focus over the desktop"
pass G-FOCUS-SLOPPY "sloppy focus follows the pointer into a window without raising it and keeps it over the desktop"

# G-FOCUS-STICKY: a window activated by a key keeps focus although the pointer
# rests on another, until the pointer has travelled 50 px (Mutter's
# STICKY_FOCUS_UNSTICK_DISTANCE). Every move stays on one 20 px stroke of the
# lower window, so a small exposed area is enough.
fp_policy '.focus_mode == "sloppy" and (.auto_raise | not)' "sloppy, no auto-raise" G-FOCUS-STICKY "the policy is not sloppy without auto-raise"
fp_upper="$(jq -r '.stacking[-1]' "$CSTATE")"
read -r fp_x fp_y <<EOF
$("$PY" "$FOCUS_POINTS" "$CSTATE" visible "$fp_upper")
EOF
[ -n "$fp_y" ] || fail G-FOCUS-STICKY "the top window has no visible point"
xdotool mousemove --window "$WID" "$fp_x" "$fp_y"
cstate ".focused == $fp_upper" "sticky top focused" || fail G-FOCUS-STICKY "sloppy focus did not return to the top window"
read -r fp_id fp_x fp_y <<EOF
$(fp_beneath)
EOF
[ -n "$fp_y" ] || fail G-FOCUS-STICKY "no lower window to enter"
read -r fp_x fp_y fp_dx fp_dy <<EOF
$("$PY" "$FOCUS_POINTS" "$CSTATE" stroke "$fp_id" 20)
EOF
[ -n "$fp_dy" ] || fail G-FOCUS-STICKY "no room for a 20 px stroke inside the lower window $fp_id"
# fp_stroke PX...: the pointer to each offset along the stroke in turn.
fp_stroke() {
    for fp_at in "$@"; do
        xdotool mousemove --window "$WID" $((fp_x + fp_dx * fp_at)) $((fp_y + fp_dy * fp_at))
        sleep 0.1
    done
}
# fp_resting PX: the pointer is at that offset, the lower window under it.
fp_resting() {
    cstate ".pointer_position | (.[0] - $((fp_x + fp_dx * $1)) | . < 1 and . > -1) and (.[1] - $((fp_y + fp_dy * $1)) | . < 1 and . > -1)" "pointer at $1 px" 5 &&
        [ "$("$PY" "$FOCUS_POINTS" "$CSTATE" at $((fp_x + fp_dx * $1)) $((fp_y + fp_dy * $1)))" = "$fp_id" ]
}
fp_stroke 0
cstate ".focused == $fp_id and .stacking[-1] == $fp_upper" "sticky enter" ||
    fail G-FOCUS-STICKY "sloppy focus did not focus the lower window where it is"
sleep 0.5
xdotool key alt+Tab
cstate ".focused == $fp_upper" "sticky activation" || fail G-FOCUS-STICKY "Alt+Tab did not activate the other focus window"
sleep 1
fp_resting 0 || fail G-FOCUS-STICKY "the pointer no longer rests on the lower window after Alt+Tab"
cstate ".focused == $fp_upper" "sticky at rest" 2 ||
    fail G-FOCUS-STICKY "the window under the resting pointer took focus back from the activated one"
fp_stroke 4 8 12 16 20
sleep 1
fp_resting 20 || fail G-FOCUS-STICKY "the pointer did not move 20 px inside the lower window"
cstate ".focused == $fp_upper" "sticky after 20 px" 2 ||
    fail G-FOCUS-STICKY "20 px of motion already took focus from the activated window"
# Back, forth and back: 80 px in all.
fp_stroke 16 12 8 4 0 4 8 12 16 20 16 12 8 4 0
cstate ".focused == $fp_id" "unstuck" ||
    fail G-FOCUS-STICKY "after 80 px of motion the window under the pointer still had no focus"
sleep 1
cstate ".focused == $fp_id and .stacking[-1] == $fp_upper" "unstuck, not raised" 2 ||
    fail G-FOCUS-STICKY "the window that took focus back was raised or lost it"
fp_desktop G-FOCUS-STICKY
sleep 1
cstate ".focused == $fp_id" "sticky desktop" 2 || fail G-FOCUS-STICKY "sloppy focus dropped focus over the desktop"
pass G-FOCUS-STICKY "a window activated by Alt+Tab keeps focus while the pointer moves 20 px on another, which takes focus without being raised after 80 px"

# Back onto the top window (focus without raise), so the lower one can be
# entered again for auto-raise.
fp_top="$(jq -r '.stacking[-1]' "$CSTATE")"
read -r fp_x fp_y <<EOF
$("$PY" "$FOCUS_POINTS" "$CSTATE" visible "$fp_top")
EOF
xdotool mousemove --window "$WID" "$fp_x" "$fp_y"
cstate ".focused == $fp_top" "top focused" || fail G-FOCUS-AUTORAISE "sloppy focus did not return to the top window"
tuna_gsettings_set org.gnome.desktop.wm.preferences auto-raise-delay 600
tuna_gsettings_set org.gnome.desktop.wm.preferences auto-raise true
fp_policy '.auto_raise and .auto_raise_delay_ms == 600' "auto-raise" G-FOCUS-AUTORAISE "auto-raise never reached the compositor"
read -r fp_id fp_x fp_y <<EOF
$(fp_beneath)
EOF
[ -n "$fp_y" ] || fail G-FOCUS-AUTORAISE "no lower window to enter"
xdotool mousemove --window "$WID" "$fp_x" "$fp_y"
fp_t0="$(date +%s%N)"
cstate ".stacking[-1] == $fp_id and .focused == $fp_id" "auto-raised" 5 ||
    fail G-FOCUS-AUTORAISE "the entered window was not raised after auto-raise-delay"
fp_ms=$((($(date +%s%N) - fp_t0) / 1000000))
# Observed by polling, so never earlier than the raise itself; the 100 ms
# margin covers the enter preceding the clock read.
[ "$fp_ms" -ge 500 ] || fail G-FOCUS-AUTORAISE "raised after ${fp_ms} ms, before the 600 ms auto-raise-delay"
tuna_gsettings_reset org.gnome.desktop.wm.preferences auto-raise
tuna_gsettings_reset org.gnome.desktop.wm.preferences auto-raise-delay
pass G-FOCUS-AUTORAISE "auto-raise lifts the sloppily focused window after auto-raise-delay (${fp_ms} ms observed)"

tuna_gsettings_set org.gnome.desktop.wm.preferences focus-mode mouse
fp_policy '.focus_mode == "mouse" and (.auto_raise | not)' "mouse" G-FOCUS-MOUSE "focus-mode mouse never reached the compositor"
read -r fp_id fp_x fp_y <<EOF
$(fp_beneath)
EOF
[ -n "$fp_y" ] || fail G-FOCUS-MOUSE "no lower window to enter"
xdotool mousemove --window "$WID" "$fp_x" "$fp_y"
cstate ".focused == $fp_id" "mouse enter" || fail G-FOCUS-MOUSE "mouse focus did not focus the entered window"
fp_desktop G-FOCUS-MOUSE
cstate '.focused == null' "mouse desktop" || fail G-FOCUS-MOUSE "mouse focus kept focus over the desktop"
pass G-FOCUS-MOUSE "mouse focus focuses the entered window and drops focus over the desktop"

tuna_gsettings_set org.gnome.desktop.wm.preferences focus-mode click
tuna_gsettings_set org.gnome.desktop.wm.preferences raise-on-click false
fp_policy '.focus_mode == "click" and (.raise_on_click | not)' "no raise" G-FOCUS-RAISE-ON-CLICK "raise-on-click false never reached the compositor"
read -r fp_id fp_x fp_y <<EOF
$(fp_beneath)
EOF
[ -n "$fp_y" ] || fail G-FOCUS-RAISE-ON-CLICK "no lower window to click"
xdotool mousemove --window "$WID" "$fp_x" "$fp_y"
sleep 1
cstate '.focused == null' "click hover" 2 || fail G-FOCUS-RAISE-ON-CLICK "click focus followed the pointer"
xdotool click 1
cstate ".focused == $fp_id" "clicked" || fail G-FOCUS-RAISE-ON-CLICK "the click did not focus the window"
sleep 1
cstate ".focused == $fp_id and .stacking[-1] != $fp_id" "clicked beneath" 2 ||
    fail G-FOCUS-RAISE-ON-CLICK "raise-on-click false still raised the clicked window"
tuna_gsettings_reset org.gnome.desktop.wm.preferences raise-on-click
fp_policy '.raise_on_click' "raise" G-FOCUS-RAISE-ON-CLICK "raise-on-click true never reached the compositor"
xdotool click 1
cstate ".stacking[-1] == $fp_id" "click raised" ||
    fail G-FOCUS-RAISE-ON-CLICK "with raise-on-click back on, clicking the focused window did not raise it"
pass G-FOCUS-RAISE-ON-CLICK "raise-on-click false focuses the clicked window beneath; true raises it"

# mouse-button-modifier '<Alt>': Super+drag is an ordinary client drag,
# Alt+drag moves the window; resize-with-right-button: Alt+right resizes
# from the pressed third and Alt+middle opens the window menu.
tuna_gsettings_set org.gnome.desktop.wm.preferences mouse-button-modifier '<Alt>'
fp_policy '.modifier == 8' "alt modifier" G-FOCUS-MODIFIER "mouse-button-modifier <Alt> never reached the compositor"
fp_rect() {
    jq -r ".windows[] | select(.id == $fp_id) | .rect | \"\(.[0]) \(.[1]) \(.[2]) \(.[3])\"" "$CSTATE"
}
read -r fp_rx fp_ry fp_rw fp_rh <<EOF
$(fp_rect)
EOF
read -r fp_x fp_y <<EOF
$("$PY" "$FOCUS_POINTS" "$CSTATE" visible "$fp_id")
EOF
[ -n "$fp_y" ] || fail G-FOCUS-MODIFIER "no visible point on the raised window"
xdotool mousemove --window "$WID" "$fp_x" "$fp_y" keydown Super_L mousedown 1
xdotool mousemove_relative -- 40 30
xdotool mouseup 1 keyup Super_L
sleep 1
cstate ".windows | any(.id == $fp_id and .rect[0] == $fp_rx and .rect[1] == $fp_ry)" "super is a click" 2 ||
    fail G-FOCUS-MODIFIER "Super+drag still moved the window after the modifier became Alt"
cstate '.overview_open | not' "no overview" 2 || fail G-FOCUS-MODIFIER "Super+click opened the overview"
xdotool mousemove --window "$WID" "$fp_x" "$fp_y" keydown Alt_L mousedown 1
xdotool mousemove_relative -- 40 30
xdotool mouseup 1 keyup Alt_L
cstate ".windows | any(.id == $fp_id and .rect[0] == $((fp_rx + 40)) and .rect[1] == $((fp_ry + 30)))" "alt drag" ||
    fail G-FOCUS-MODIFIER "Alt+drag did not move the window by the drag distance"
tuna_gsettings_set org.gnome.desktop.wm.preferences resize-with-right-button true
fp_policy '.resize_with_right_button' "right resize" G-FOCUS-MODIFIER "resize-with-right-button never reached the compositor"
read -r fp_x fp_y <<EOF
$("$PY" "$FOCUS_POINTS" "$CSTATE" visible "$fp_id" br)
EOF
[ -n "$fp_y" ] || fail G-FOCUS-MODIFIER "no visible point in the window's bottom-right third"
xdotool mousemove --window "$WID" "$fp_x" "$fp_y" keydown Alt_L mousedown 3
xdotool mousemove_relative -- 30 20
xdotool mouseup 3 keyup Alt_L
cstate ".windows | any(.id == $fp_id and .rect[2] == $((fp_rw + 30)) and .rect[3] == $((fp_rh + 20)))" "alt right resize" ||
    fail G-FOCUS-MODIFIER "Alt+right did not resize the window from its bottom-right third"
xdotool keydown Alt_L click 2 keyup Alt_L
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-focus-modifier-menu.json" 20 ||
    fail G-FOCUS-MODIFIER "accessibility dump failed"
showing "$ARTIFACTS/a11y-focus-modifier-menu.json" "Hide" ||
    fail G-FOCUS-MODIFIER "Alt+middle opened no window menu with resize-with-right-button"
xdotool key Escape
sleep 1
pass G-FOCUS-MODIFIER "mouse-button-modifier <Alt> moves windows (Super no longer does); resize-with-right-button resizes on the right button and shows the menu on the middle one"
for fp_key in focus-mode auto-raise auto-raise-delay raise-on-click mouse-button-modifier resize-with-right-button; do
    tuna_gsettings_reset org.gnome.desktop.wm.preferences "$fp_key"
done
fp_policy '.focus_mode == "click" and .raise_on_click and .modifier == 64 and (.resize_with_right_button | not) and (.auto_raise | not)' \
    "defaults" G-FOCUS-MODIFIER "the focus policy did not return to GNOME's defaults"

# focus-new-windows strict (Mutter's window_state_on_map/meta_window_show):
# a window that is no transient of the focus window maps unfocused, below
# the focus window (click focus with raise-on-click keeps MRU order the
# stacking order), placed clear of it where it can be and demanding
# attention exactly when it still overlaps it; smart focuses the next one.
fp_test_window() {
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
        "$1" '#26a269' >"$ARTIFACTS/window-$1.log" 2>&1 &
    fp_pids="$fp_pids $!"
}
cstate '.focused != null' "focus window" || fail G-FOCUS-NEW-WINDOWS "no window held focus before the strict map"
fp_focus="$(jq -r '.focused' "$CSTATE")"
tuna_gsettings_set org.gnome.desktop.wm.preferences focus-new-windows strict
fp_policy '.focus_new_windows == "strict"' "strict" G-FOCUS-NEW-WINDOWS "focus-new-windows strict never reached the compositor"
fp_test_window "Focus Three"
cstate '.windows | any(.app_id == "tuna-test-focus three")' "strict mapped" ||
    fail G-FOCUS-NEW-WINDOWS "the strict window never mapped"
fp_new="$(jq -r '.windows[] | select(.app_id == "tuna-test-focus three") | .id' "$CSTATE")"
sleep 1
cstate ".focused == $fp_focus and ((.stacking | indices($fp_new))[0] < (.stacking | indices($fp_focus))[0])" "strict beneath" 2 ||
    fail G-FOCUS-NEW-WINDOWS "the strict window took focus or stacked above the focus window"
cstate "(.windows[] | select(.id == $fp_new) | .rect) as \$a
    | (.windows[] | select(.id == $fp_focus) | .rect) as \$b
    | (\$a[0] < \$b[0] + \$b[2] and \$b[0] < \$a[0] + \$a[2] and \$a[1] < \$b[1] + \$b[3] and \$b[1] < \$a[1] + \$a[3]) as \$overlap
    | (.windows[] | select(.id == $fp_new) | .demands_attention) == \$overlap" "strict attention" 2 ||
    fail G-FOCUS-NEW-WINDOWS "the strict window's demands-attention did not follow its overlap with the focus window"
tuna_gsettings_reset org.gnome.desktop.wm.preferences focus-new-windows
fp_policy '.focus_new_windows == "smart"' "smart" G-FOCUS-NEW-WINDOWS "focus-new-windows smart never reached the compositor"
fp_test_window "Focus Four"
cstate '.focused_app_id == "tuna-test-focus four"' "smart focused" ||
    fail G-FOCUS-NEW-WINDOWS "with focus-new-windows smart the new window did not take focus"
fp_four="$(jq -r '.focused' "$CSTATE")"
cstate ".stacking[-1] == $fp_four" "smart on top" || fail G-FOCUS-NEW-WINDOWS "the smart window did not map on top"
pass G-FOCUS-NEW-WINDOWS "focus-new-windows strict maps an unrelated window unfocused beneath the focus window, demanding attention only while overlapping it; smart focuses it on top"
# shellcheck disable=SC2086 # the fixture pid list
kill $fp_pids 2>/dev/null || true
cstate '.windows | all(.app_id // "" | startswith("tuna-test-focus ") | not)' "focus windows closed" ||
    fail G-FOCUS-MODIFIER "the focus-policy windows did not close"
sleep 1

# GNOME's input methods: IBus composes in a GTK app, with
# tuna-ibus-bridge as IBus's client (GNOME Shell's part). A test engine
# turns pinyin into hanzi: the pinyin stays in preedit, Space commits.
if command -v ibus-daemon >/dev/null 2>&1 &&
    "$PY" -c "import gi; gi.require_version('IBus', '1.0')" 2>/dev/null; then
    for _ in $(seq 1 40); do grep -q "tuna-ibus-bridge: ready" "$LOG" && break; sleep 0.5; done
    grep -q "tuna-ibus-bridge: ready" "$LOG" || fail G-IME "the IBus bridge never came up"
    # The engine belongs to the same private bus as the native bridge,
    # rather than the outer display used to drive this nested proof.
    env -u DISPLAY -u IBUS_ADDRESS -u WAYLAND_SOCKET WAYLAND_DISPLAY="$SOCKET_NAME" \
        "$PY" -u "$ROOT/scripts/lib/tuna-ibus-test-engine.py" >"$ARTIFACTS/ibus-engine.log" 2>&1 &
    IME_PIDS="$!"
    for _ in $(seq 1 30); do grep -q ready "$ARTIFACTS/ibus-engine.log" && break; sleep 0.5; done
    grep -q ready "$ARTIFACTS/ibus-engine.log" || fail G-IME "the test engine did not register with IBus"
    IME_OUT="$ARTIFACTS/ime.txt"
    IME_PASSWORD_OUT="$ARTIFACTS/ime-password.txt"
    rm -f "$IME_OUT" "$IME_PASSWORD_OUT"
    focused_before="$(grep -c 'tuna-ibus-bridge: text field focused' "$LOG" || true)"
    WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-ime-window.py" "$IME_OUT" "$IME_PASSWORD_OUT" \
        >"$ARTIFACTS/ime-window.log" 2>&1 &
    IME_WINDOW="$!"
    IME_PIDS="$IME_PIDS $IME_WINDOW"
    cstate '.windows | any(.app_id == "tuna-ime")' "ime window" || fail G-IME "the IME window never mapped"
    for _ in $(seq 1 20); do
        [ "$(grep -c 'tuna-ibus-bridge: text field focused' "$LOG")" -gt "$focused_before" ] && break
        sleep 0.3
    done
    sleep 0.5
    xdotool type --delay 100 nihao
    sleep 0.8
    scrot "$ARTIFACTS/24i-ime-preedit.png" >/dev/null
    [ ! -s "$IME_OUT" ] || fail G-IME "pinyin reached the field before a commit: $(cat "$IME_OUT")"
    xdotool key space
    for _ in $(seq 1 20); do [ "$(cat "$IME_OUT" 2>/dev/null)" = "你好" ] && break; sleep 0.3; done
    [ "$(cat "$IME_OUT" 2>/dev/null)" = "你好" ] ||
        fail G-IME "the field holds '$(cat "$IME_OUT" 2>/dev/null)', not 你好"
    pass G-IME "IBus composes in a GTK app: pinyin in preedit, Space commits 你好"
    # Surrounding text, as GNOME Shell sends it: the engine sees "你好"
    # with the cursor 2 characters in (6 bytes on the wire); F2 makes it
    # delete the character before the cursor and commit what it saw.
    ENGINE_LOG="$ARTIFACTS/ibus-engine.log"
    for _ in $(seq 1 20); do grep -q "surrounding 你好 2 2" "$ENGINE_LOG" && break; sleep 0.3; done
    grep -q "surrounding 你好 2 2" "$ENGINE_LOG" ||
        fail G-IME-SURROUNDING "the engine never saw '你好' with the cursor at 2: $(grep surrounding "$ENGINE_LOG" | tail -3)"
    fkey_tap "" ffbf || fail G-IME-SURROUNDING "F2 tap failed"
    for _ in $(seq 1 20); do [ "$(cat "$IME_OUT" 2>/dev/null)" = "你|你好|2" ] && break; sleep 0.3; done
    [ "$(cat "$IME_OUT" 2>/dev/null)" = "你|你好|2" ] ||
        fail G-IME-SURROUNDING "the field holds '$(cat "$IME_OUT" 2>/dev/null)', not 你|你好|2"
    pass G-IME-SURROUNDING "the engine reads the field's surrounding text and deletes around the cursor"
    # Wait for the asynchronous edit and its final caret layout before
    # recording the baseline used by the exact movement gate.
    for _ in $(seq 1 20); do grep -q "surrounding 你|你好|2 6 6" "$ENGINE_LOG" && break; sleep 0.1; done
    grep -q "surrounding 你|你好|2 6 6" "$ENGINE_LOG" || fail G-IME-CURSOR "IBus did not hear the edited field"
    sleep 0.5
    # The candidate window's anchor: SetCursorLocation inside the
    # field's window, in global (screen) coordinates.
    cursor="$(sed -n 's/^tuna-ibus-test-engine: cursor //p' "$ENGINE_LOG" | tail -1)"
    [ -n "$cursor" ] || fail G-IME-CURSOR "IBus never heard a cursor location"
    # shellcheck disable=SC2086 # four numbers
    set -- $cursor
    rect="$(jq -r '.windows[] | select(.app_id == "tuna-ime") | .rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE")"
    inside="$(echo "$rect" | awk -v x="$1" -v y="$2" -v h="$4" \
        '{ print (x >= $1 && x < $1 + $3 && y >= $2 && y < $2 + $4 && h > 0) ? "yes" : "no" }')"
    [ "$inside" = yes ] ||
        fail G-IME-CURSOR "cursor location ($cursor) is not inside the IME window ($rect)"
    pass G-IME-CURSOR "IBus hears the text cursor at ($cursor), inside the field's window ($rect)"
    # Moving only the parent must update the global caret, without typing.
    cstate '.focused_app_id == "tuna-ime"' "IME focused for movement" || fail G-IME-CURSOR-MOVE "another window owns keyboard focus"
    # shellcheck disable=SC2086
    set -- $cursor
    expected_cursor="$(($1 + 65)) $(($2 + 45)) $3 $4"
    # shellcheck disable=SC2086
    set -- $rect
    ime_x=$1 ime_y=$2
    xdotool mousemove --window "$WID" $(($1 + 200)) $(($2 + 30)) keydown Super_L mousedown 1
    xdotool mousemove_relative -- 65 45
    xdotool mouseup 1 keyup Super_L
    cstate ".windows | any(.app_id == \"tuna-ime\" and .rect[0] == $((ime_x + 65)) and .rect[1] == $((ime_y + 45)))" "IME window moved exactly" || fail G-IME-CURSOR-MOVE "drag moved another window or used the wrong displacement"
    end=$(($(date +%s) + 5))
    until [ "$(sed -n 's/^tuna-ibus-test-engine: cursor //p' "$ENGINE_LOG" | tail -1)" = "$expected_cursor" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
    cursor="$(sed -n 's/^tuna-ibus-test-engine: cursor //p' "$ENGINE_LOG" | tail -1)"
    [ "$cursor" = "$expected_cursor" ] || fail G-IME-CURSOR-MOVE "caret did not follow the exact window displacement: $cursor expected $expected_cursor"
    pass G-IME-CURSOR-MOVE "moving the focused window refreshes IBus's global cursor without typing"
    # A field inside a real xdg popup keeps the IM keyboard grab active.
    # Escape must survive the IBus virtual-key return with its keymap intact.
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-ime "$ARTIFACTS/a11y-ime-open.json" 20 --press "IME Popover" || fail G-IME-ESCAPE "could not open field popover"
    sleep 0.5
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-ime "$ARTIFACTS/a11y-ime-qs-open.json" 20 || fail G-IME-ESCAPE "popover dump failed"
    showing "$ARTIFACTS/a11y-ime-qs-open.json" "IME Popover Field" || fail G-IME-ESCAPE "field popover did not open"
    xdotool key Escape
    sleep 0.5
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-ime "$ARTIFACTS/a11y-ime-qs-closed.json" 20 || fail G-IME-ESCAPE "post-Escape dump failed"
    if showing "$ARTIFACTS/a11y-ime-qs-closed.json" "IME Popover Field"; then fail G-IME-ESCAPE "Escape did not close the popover with the composing engine enabled"; fi
    pass G-IME-ESCAPE "Escape closes the GTK popover while the composing engine is enabled"
    cstate '.focused_app_id == "tuna-ime"' "IME focus after Escape" || fail G-IME-ESCAPE "Escape transferred focus to another application"
    # Cover the original layer-shell regression too, after the focused
    # application's keys have passed through the composing engine.
    open_qs
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ime-shell-open.json" 20 || fail G-IME-SHELL-ESCAPE "shell popover dump failed"
    showing "$ARTIFACTS/a11y-ime-shell-open.json" "Dark Style" || fail G-IME-SHELL-ESCAPE "shell quick settings did not open"
    xdotool key Escape
    sleep 0.5
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ime-shell-closed.json" 20 || fail G-IME-SHELL-ESCAPE "post-Escape shell dump failed"
    if showing "$ARTIFACTS/a11y-ime-shell-closed.json" "Dark Style"; then fail G-IME-SHELL-ESCAPE "Escape did not close the layer-shell popover with the composing engine enabled"; fi
    cstate '.focused_app_id == "tuna-ime"' "IME focus after shell Escape" || fail G-IME-SHELL-ESCAPE "shell Escape did not return to the text field"
    pass G-IME-SHELL-ESCAPE "Escape closes shell quick settings with the composing engine enabled and returns to the field"
    # GTK selects existing Entry text when focus returns from a popover.
    # Restore the end caret explicitly so the candidate appends to the
    # surrounding-text fixture rather than replacing that selection.
    [ "$(cat "$IME_OUT")" = "你|你好|2" ] || fail G-IME-CANDIDATES "popover focus changed the surrounding-text fixture"
    # In-client focus after the popover checks is not the entry: dumps show
    # it parked on the menu toggle, so IM is inactive and the bridge would
    # bypass typed keys past IBus (#566). Click the entry the way a user
    # would; the engine surrounding check below proves the IM path.
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-ime "$ARTIFACTS/a11y-ime-field.json" 20 ||
        fail G-IME-CANDIDATES "entry dump failed"
    # shellcheck disable=SC2046 # four numbers
    set -- $(jq -r '.windows[] | select(.app_id == "tuna-ime") | .rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE")
    ime_x=$1 ime_y=$2
    # shellcheck disable=SC2046 # four numbers
    set -- $(jq -r '[.[] | select(.name == "IME Field") | .bounds] | .[0] | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$ARTIFACTS/a11y-ime-field.json")
    { [ "$1" = null ] || [ -z "$1" ]; } && fail G-IME-CANDIDATES "no IME Field bounds to click"
    ex=$1 ey=$2 ew=$3 eh=$4
    xdotool mousemove --window "$WID" $((ime_x + ex + ew / 2)) $((ime_y + ey + eh / 2)) click 1
    end=$(($(date +%s) + 10))
    until [ "$(grep -c 'tuna-ibus-bridge: text field focused' "$LOG")" -gt \
            "$(grep -c 'tuna-ibus-bridge: text field left' "$LOG")" ] || \
          [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
    # Bridge focus edges are advisory, not the assertion: a GTK client can
    # compose through its direct IBus connection with no protocol-level
    # activation at all (no edges in the log), while the engine's
    # surrounding-text report below proves the live IM path end to end.
    # Warn and let that authoritative check decide.
    [ "$(grep -c 'tuna-ibus-bridge: text field focused' "$LOG")" -gt \
      "$(grep -c 'tuna-ibus-bridge: text field left' "$LOG")" ] ||
        echo "tuna-gtk-shell-proof: G-IME-CANDIDATES note: no fresh bridge focus edge after the click; continuing to the engine check"
    xdotool key End
    end=$(($(date +%s) + 5))
    until [ "$(grep '^tuna-ibus-test-engine: surrounding ' "$ENGINE_LOG" | tail -1)" = "tuna-ibus-test-engine: surrounding 你|你好|2 6 6" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.1; done
    [ "$(grep '^tuna-ibus-test-engine: surrounding ' "$ENGINE_LOG" | tail -1)" = "tuna-ibus-test-engine: surrounding 你|你好|2 6 6" ] ||
        fail G-IME-CANDIDATES "the field's end caret/selection was not restored after the popover"
    # GNOME Shell is IBus's panel and draws its candidates
    # (ibusCandidatePopup.js): the shell owns org.freedesktop.IBus.Panel
    # on IBus's bus, "ni" brings up 你 尼 泥 under the text cursor with
    # the first highlighted, and a click on 尼 commits it (the panel's
    # CandidateClicked) without taking the keyboard from the field.
    for _ in $(seq 1 20); do grep -q "IBus panel: owns org.freedesktop.IBus.Panel" "$LOG" && break; sleep 0.5; done
    grep -q "IBus panel: owns org.freedesktop.IBus.Panel" "$LOG" ||
        fail G-IME-CANDIDATES "the shell never became IBus's panel"
    # The popover, quick-settings, and drag checks above park and restore
    # focus around the field: the window being focused again does not imply
    # the field is IM-active yet, and typing while it is not reaches the
    # bridge as plain keys that bypass IBus (#566). Watch the bridge's own
    # focus report, but only advisory: the candidate window below is the
    # hard assertion.
    end=$(($(date +%s) + 10))
    until [ "$(grep -c 'tuna-ibus-bridge: text field focused' "$LOG")" -gt \
            "$(grep -c 'tuna-ibus-bridge: text field left' "$LOG")" ] || \
          [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
    # Same advisory bridge signal as above: the engine surrounding flow and
    # the shell-drawn candidate window below are the hard assertions.
    [ "$(grep -c 'tuna-ibus-bridge: text field focused' "$LOG")" -gt \
      "$(grep -c 'tuna-ibus-bridge: text field left' "$LOG")" ] ||
        echo "tuna-gtk-shell-proof: G-IME-CANDIDATES note: no fresh bridge focus edge after the popover checks; continuing to the candidate check"
    shown_before="$(grep -c 'ibus candidate 1 尼 at' "$LOG" || true)"
    xdotool type --delay 100 ni
    cstate '.layers | any(.namespace == "tuna-ibus-candidates")' "candidate window" 10 ||
        fail G-IME-CANDIDATES "typing 'ni' showed no candidate window"
    for _ in $(seq 1 20); do
        [ "$(grep -c 'ibus candidate 1 尼 at' "$LOG")" -gt "$shown_before" ] && break
        sleep 0.3
    done
    [ "$(grep -c 'ibus candidate 1 尼 at' "$LOG")" -gt "$shown_before" ] ||
        fail G-IME-CANDIDATES "the candidate window never laid out 尼"
    sleep 1
    scrot "$ARTIFACTS/24j-ime-candidates.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ime-candidates.json" 20 ||
        fail G-IME-CANDIDATES "no accessibility dump of the shell"
    for hanzi in 你 尼 泥; do
        jq -e --arg n "$hanzi" 'any(.[]; .name == $n and .showing)' \
            "$ARTIFACTS/a11y-ime-candidates.json" >/dev/null ||
            fail G-IME-CANDIDATES "candidate $hanzi is not shown"
    done
    cursor="$(sed -n 's/^tuna-ibus-test-engine: cursor //p' "$ENGINE_LOG" | tail -1)"
    popup="$(jq -r '.layers[] | select(.namespace == "tuna-ibus-candidates") | .rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE" | head -1)"
    [ -n "$popup" ] || fail G-IME-CANDIDATES "the candidate window closed before it was checked"
    # shellcheck disable=SC2086 # four and four numbers
    set -- $cursor $popup
    # The content (6px inside the surface: its shadow's room) starts at
    # the cursor's left edge, 6px (the boxpointer's rise) under it.
    near="$(awk -v cx="$1" -v cy="$2" -v ch="$4" -v px="$5" -v py="$6" 'BEGIN {
        dx = px + 6 - cx; dy = py + 6 - (cy + ch + 6)
        print (dx >= -4 && dx <= 4 && dy >= -4 && dy <= 4) ? "yes" : "no" }')"
    [ "$near" = yes ] ||
        fail G-IME-CANDIDATES "the candidate window ($popup) is not under the text cursor ($cursor)"
    # GNOME's popup surface (#36363a) in its top padding, and the
    # highlighted first row in the session accent.
    # shellcheck disable=SC2046
    set -- $(px "$ARTIFACTS/24j-ime-candidates.png" $(($5 + 30)) $(($6 + 9))) "$5" "$6"
    if [ "${1:-0}" -lt 46 ] || [ "${1:-0}" -gt 62 ] || [ "${3:-0}" -lt 50 ] || [ "${3:-0}" -gt 66 ]; then
        fail G-IME-CANDIDATES "no #36363a popup surface at the candidate window's top (pixel ${1:-?} ${2:-?} ${3:-?})"
    fi
    surface="$1 $2 $3"
    # Take exactly the four integers the shell logs (x y width height):
    # another process's output can land on the same log line without a
    # newline, and anything past the numbers must not reach arithmetic.
    row0="$(grep -oE 'ibus candidate 0 你 at -?[0-9]+ -?[0-9]+ [0-9]+ [0-9]+' "$LOG" | tail -1 | sed 's/.* at //')"
    [ -n "$row0" ] || fail G-IME-CANDIDATES "the first row was never laid out"
    # shellcheck disable=SC2086 # four numbers
    set -- $row0
    # shellcheck disable=SC2046
    set -- $(px "$ARTIFACTS/24j-ime-candidates.png" $(($1 + 3)) $(($2 + $4 / 2)))
    r0=$1 g0=$2 b0=$3
    # The selected row follows the session accent (blue on dev hosts,
    # orange under Ubuntu's default), so assert a vivid highlight rather
    # than one hue: outside the bare surface box. The sampled hue stays
    # in the log for the ledger.
    hl="$(awk -v r0="$r0" -v g0="$g0" -v b0="$b0" 'BEGIN {
        mx0 = (r0>g0 ? (r0>b0 ? r0 : b0) : (g0>b0 ? g0 : b0))
        mn0 = (r0<g0 ? (r0<b0 ? r0 : b0) : (g0<b0 ? g0 : b0))
        bare = (r0>=46 && r0<=62 && b0>=50 && b0<=66)
        print (!bare && (mx0-mn0)>100 && mx0>150) ? "yes" : "no" }')"
    [ "$hl" = yes ] ||
        fail G-IME-CANDIDATES "the first candidate is not highlighted (pixel $r0 $g0 $b0)"
    # GNOME 51.2's rows (gnome-reference-capture run 51494957184) are 35px
    # high and 35px apart: 6px of padding above and below a 23px label. The
    # label's height is the CJK fallback font's, so hold the rows to the
    # padding plus this runner's own label height, within 1px of rounding.
    row1="$(grep -oE 'ibus candidate 1 尼 at -?[0-9]+ -?[0-9]+ [0-9]+ [0-9]+' "$LOG" | tail -1 | sed 's/.* at //')"
    label_height="$(jq -r '[.[] | select(.name == "你" and .showing and ((.bounds[3] // 0) > 0))][0].bounds[3] // empty' \
        "$ARTIFACTS/a11y-ime-candidates.json")"
    { [ -n "$row1" ] && [ -n "$label_height" ]; } ||
        fail G-IME-CANDIDATES "no second row ($row1) or candidate label height ($label_height) to measure"
    read -r _ row0_y _ row_height <<ROW
$row0
ROW
    read -r _ row1_y _ _ <<ROW
$row1
ROW
    row_pitch=$((row1_y - row0_y)) row_expected=$((label_height + 12))
    rows_measured="row height $row_height, pitch $row_pitch; expected $row_expected (label $label_height + 12); GNOME 51.2: 35 (label 23 + 12)"
    echo "tuna-gtk-shell-proof: G-IME-CANDIDATES measured: $rows_measured"
    for size in "$row_height" "$row_pitch"; do
        if [ $((size - row_expected)) -lt -1 ] || [ $((size - row_expected)) -gt 1 ]; then
            fail G-IME-CANDIDATES "the candidate rows are not laid out like GNOME's: $rows_measured"
        fi
    done
    row1="$(grep 'ibus candidate 1 尼 at' "$LOG" | tail -1 | sed 's/.* at //')"
    # shellcheck disable=SC2086 # four numbers
    set -- $row1
    xdotool mousemove --window "$WID" $(($1 + $3 / 2)) $(($2 + $4 / 2))
    sleep 0.3
    xdotool click 1
    for _ in $(seq 1 20); do [ "$(cat "$IME_OUT" 2>/dev/null)" = "你|你好|2尼" ] && break; sleep 0.3; done
    [ "$(cat "$IME_OUT" 2>/dev/null)" = "你|你好|2尼" ] ||
        fail G-IME-CANDIDATES "clicking 尼 left the field holding '$(cat "$IME_OUT" 2>/dev/null)', not 你|你好|2尼 ($(grep 'candidate clicked' "$ENGINE_LOG" | tail -1))"
    grep -q "candidate clicked 1 1 " "$ENGINE_LOG" ||
        fail G-IME-CANDIDATES "the engine never heard CandidateClicked(1, 1, ...)"
    cstate '.layers | any(.namespace == "tuna-ibus-candidates") | not' "candidate window closed" 10 ||
        fail G-IME-CANDIDATES "the candidate window stayed after the commit"
    xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT - 40))
    pass G-IME-CANDIDATES "the shell draws IBus's candidates (你 尼 泥) under the cursor, the first highlighted (surface $surface), and clicking 尼 commits it"
    # The active engine's real properties travel through ibus-daemon, not a
    # synthetic GTK model. This helper binds the exact live shell PID and uses
    # its private accessibility bus. External timeout also bounds blocked AT-SPI.
    property_shell_pid="$(pgrep -P "$COMPOSITOR_PID" -x tuna-shell-gtk)" ||
        fail G-IME-PROPERTIES "shell owner absent"
    case "$property_shell_pid" in *[!0-9]*|"") fail G-IME-PROPERTIES "shell owner not unique";; esac
    env -u DISPLAY -u IBUS_ADDRESS -u WAYLAND_SOCKET WAYLAND_DISPLAY="$SOCKET_NAME" \
        TUNA_PROOF_SOURCE_SHA="$(git -C "$ROOT" rev-parse HEAD)" timeout --kill-after=2s 40s "$PY" "$ROOT/scripts/lib/tuna-ibus-properties-proof.py" \
        "$property_shell_pid" "$ENGINE_LOG" "$ARTIFACTS/ibus-properties-receipt.json" \
        "$privacy_expected_shell" "${IME_PIDS%% *}" "" "$LOG" \
        >"$ARTIFACTS/ibus-properties-proof.log" 2>&1 || fail G-IME-PROPERTIES "live properties proof failed"
    scrot "$ARTIFACTS/24p-ime-properties.png" >/dev/null
    pass G-IME-PROPERTIES "real daemon toggle/radio/submenu/action traffic; the submenu's 250 ms motion settles; hidden/disabled and forged-peer denials"
    # Separate lifecycle proof: preserve the original 40s property gate above.
    # Two real nested lock cycles use the existing private PAM fixture. No
    # password enters the observer, phase file, trace, or receipt.
    [ -n "$PAM_ON" ] || fail G-IME-PROPERTIES-LIFECYCLE "private PAM fixture absent"
    property_engine_pid="${IME_PIDS%% *}"
    property_phase="$ARTIFACTS/ibus-properties-lifecycle-phase.json"
    rm -f "$property_phase"
    env -u DISPLAY -u IBUS_ADDRESS -u WAYLAND_SOCKET WAYLAND_DISPLAY="$SOCKET_NAME" \
        TUNA_PROOF_SOURCE_SHA="$(git -C "$ROOT" rev-parse HEAD)" timeout --kill-after=2s 160s \
        "$PY" "$ROOT/scripts/lib/tuna-ibus-properties-proof.py" "$property_shell_pid" "$ENGINE_LOG" \
        "$ARTIFACTS/ibus-properties-lifecycle-receipt.json" "$privacy_expected_shell" \
        "$property_engine_pid" "$property_phase" "$LOG" \
        >"$ARTIFACTS/ibus-properties-lifecycle.log" 2>&1 &
    property_driver_pid=$!
    IME_PIDS="$IME_PIDS $property_driver_pid"
    for property_case in normal other-panel; do
        end=$(($(date +%s) + 35))
        until [ -f "$property_phase" ] && jq -e --arg phase "locked-$property_case" \
            --argjson gtk "$property_shell_pid" '.phase == $phase and .gtk.pid == $gtk' \
            "$property_phase" >/dev/null; do
            kill -0 "$property_driver_pid" 2>/dev/null || fail G-IME-PROPERTIES-LIFECYCLE "observer exited before lock phase"
            [ "$(date +%s)" -le "$end" ] || fail G-IME-PROPERTIES-LIFECYCLE "lock phase deadline"
            sleep 0.1
        done
        "$PY" - "$property_phase" "$property_driver_pid" "$ROOT/scripts/lib/tuna-ibus-properties-proof.py" <<'PY_IBUS_PHASE'
import json, pathlib, sys
phase = json.loads(pathlib.Path(sys.argv[1]).read_text())
pid = int(phase["pid"])
fields = pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
if int(fields[1]) != int(sys.argv[2]):
    raise SystemExit("observer is not the owned timeout child")
if sys.argv[3].encode() not in pathlib.Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0"):
    raise SystemExit("observer source path differs")
PY_IBUS_PHASE
        cstate '.locked' "IBus lifecycle locked" 5 || fail G-IME-PROPERTIES-LIFECYCLE "observer phase disagrees with runtime lock"
        # Same real lock UI wake/submission path as G-UNLOCK below.
        sleep 1
        xdotool mousemove --window "$WID" $((WIDTH / 2)) $((HEIGHT * 3 / 4)) click 1
        sleep 1
        xdotool type --delay 30 "$UNLOCK_PASSWORD"
        xdotool key Return
        cstate '(.locked | not)' "IBus lifecycle authenticated unlock" 15 || \
            fail G-IME-PROPERTIES-LIFECYCLE "private PAM fixture did not unlock"
    done
    wait "$property_driver_pid" || fail G-IME-PROPERTIES-LIFECYCLE "context/owner/lock property proof failed"
    # The observer leaves the property menu open; close it with real Escape
    # (the G-IME-ESCAPE path) and require it gone before XIM.
    property_menu_closed=
    for _ in 1 2 3; do
        xdotool key Escape
        sleep 0.5
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ime-properties-closed.json" 20 ||
            fail G-IME-PROPERTIES-LIFECYCLE "post-Escape shell dump failed"
        if ! showing "$ARTIFACTS/a11y-ime-properties-closed.json" "Input Mode"; then property_menu_closed=1; break; fi
    done
    [ -n "$property_menu_closed" ] || fail G-IME-PROPERTIES-LIFECYCLE "Escape did not close the property menu"
    pass G-IME-PROPERTIES-LIFECYCLE "fresh unchanged-engine unlock; old context/lock actions have no effect; other panel is not replaced"
    # XIM talks to the session's XWayland, never the outer Xvfb display.
    x11_display="$(jq -r .x11_display "$CSTATE")"
    [ "$x11_display" != null ] || fail G-IME-XIM "XWayland display missing"
    for _ in $(seq 1 30); do grep -q "XIM started on $x11_display" "$LOG" && break; sleep 0.2; done
    grep -q "XIM started on $x11_display" "$LOG" || fail G-IME-XIM "private XIM server never started"
    XIM_OUT="$ARTIFACTS/xim.txt"
    DISPLAY="$x11_display" GDK_BACKEND=x11 GTK_IM_MODULE=xim XMODIFIERS=@im=ibus "$PY" "$ROOT/scripts/lib/tuna-xim-window.py" "$XIM_OUT" >"$ARTIFACTS/xim-window.log" 2>&1 &
    XIM_WINDOW=$!
    IME_PIDS="$IME_PIDS $XIM_WINDOW"
    cstate '.focused_app_id == "tuna-xim" and .focused_rect[2] >= 300' "XIM client focus" ||
        fail G-IME-XIM "private X11 field never received focus at its requested size"
    sleep 1.5
    if grep -q 'No IM module matching GTK_IM_MODULE=xim' "$ARTIFACTS/xim-window.log"; then
        fail G-IME-XIM "the client has no XIM module"
    fi
    # Focus can drift between the check above and typing, leaving the
    # keystrokes with no surface (#566 family). Click the field the way a
    # user would, then re-verify focus immediately before typing.
    xim_rect="$(jq -r '.windows[] | select(.app_id == "tuna-xim") | .rect | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$CSTATE")"
    # shellcheck disable=SC2086 # four numbers
    set -- $xim_rect
    { [ "$1" = null ] || [ -z "$1" ]; } && fail G-IME-XIM "the X11 field vanished before typing"
    xrx=$1 xry=$2 xrw=$3 xrh=$4
    xdotool mousemove --window "$WID" $((xrx + xrw / 2)) $((xry + xrh / 2)) click 1
    sleep 0.5
    cstate '.focused_app_id == "tuna-xim"' "XIM focus before typing" ||
        fail G-IME-XIM "the X11 field lost focus before typing"
    xdotool type --delay 100 nihao
    xdotool key space
    end=$(($(date +%s) + 10))
    until [ "$(cat "$XIM_OUT" 2>/dev/null)" = 你好 ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
    [ "$(cat "$XIM_OUT" 2>/dev/null)" = 你好 ] || fail G-IME-XIM "X11 field did not compose through XIM: $(cat "$XIM_OUT" 2>/dev/null)"
    kill "$XIM_WINDOW" 2>/dev/null || true
    pass G-IME-XIM "the X11 field composes through XIM on the private XWayland display"
    # IBus input sources switch like XKB ones (#346, keyboard.js
    # activateInputSource): choosing one sets IBus's global engine, choosing
    # an XKB source the pass-through one. The test engine is still running
    # and the IME window has its field.
    ibus_engine() {
        env -u DISPLAY -u IBUS_ADDRESS -u WAYLAND_SOCKET WAYLAND_DISPLAY="$SOCKET_NAME" \
            timeout 5 ibus engine "$@" 2>/dev/null
    }
    # The helpers below fail this gate.
    ibus_gate=G-INPUT-SOURCE-IBUS
    # Wait for IBus's global engine $1 and the saved order $2.
    ibus_source_wait() {
        end=$(($(date +%s) + 15))
        until { [ "$(ibus_engine)" = "$1" ] &&
            [ "$(gsettings get org.gnome.desktop.input-sources mru-sources)" = "$2" ]; } ||
            [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
        [ "$(ibus_engine)" = "$1" ] ||
            fail "$ibus_gate" "$3: IBus's engine is $(ibus_engine), not $1"
        [ "$(gsettings get org.gnome.desktop.input-sources mru-sources)" = "$2" ] ||
            fail "$ibus_gate" "$3: mru-sources is $(gsettings get org.gnome.desktop.input-sources mru-sources), not $2"
    }
    # The switcher is gone and the field has the keyboard and its input
    # method again. The bridge's focus report is advisory, as in
    # G-IME-CANDIDATES; what the typing leaves in the field decides.
    ibus_source_field() {
        cstate '.focused_app_id == "tuna-ime" and (.layers | all(.namespace != "tuna-input-source-switcher"))' "IME field after $1" ||
            fail "$ibus_gate" "$1: the IME window does not have the keyboard"
        end=$(($(date +%s) + 5))
        until [ "$(grep -c 'tuna-ibus-bridge: text field focused' "$LOG")" -gt \
                "$(grep -c 'tuna-ibus-bridge: text field left' "$LOG")" ] ||
            [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
        xdotool key End
    }
    # Type "nihao " and wait for the field to hold $1.
    ibus_source_type() {
        xdotool type --delay 100 nihao
        xdotool key space
        end=$(($(date +%s) + 10))
        until [ "$(cat "$IME_OUT")" = "$1" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
        [ "$(cat "$IME_OUT")" = "$1" ] ||
            fail "$ibus_gate" "$2: the field holds '$(cat "$IME_OUT")', not '$1'"
    }
    ibus_sources_before="$(gsettings get org.gnome.desktop.input-sources sources)"
    ibus_mru_before="$(gsettings get org.gnome.desktop.input-sources mru-sources)"
    ibus_engine_before="$(ibus_engine)" || fail G-INPUT-SOURCE-IBUS "IBus names no global engine"
    ibus_keyboard_before="$(jq -c '[.keyboard.layouts, .keyboard.layout]' "$CSTATE")"
    cstate '.windows | any(.app_id == "tuna-xim") | not' "XIM window gone" ||
        fail G-INPUT-SOURCE-IBUS "the XIM window did not close"
    # Click the field, as G-IME-CANDIDATES does, and empty it.
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-ime "$ARTIFACTS/a11y-ibus-source-field.json" 20 ||
        fail G-INPUT-SOURCE-IBUS "entry dump failed"
    read -r ime_x ime_y <<EOF
$(jq -r '.windows[] | select(.app_id == "tuna-ime") | .rect | "\(.[0]) \(.[1])"' "$CSTATE")
EOF
    read -r ex ey ew eh <<EOF
$(jq -r '[.[] | select(.name == "IME Field") | .bounds] | .[0] | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$ARTIFACTS/a11y-ibus-source-field.json")
EOF
    { [ "$ex" = null ] || [ -z "$ex" ]; } && fail G-INPUT-SOURCE-IBUS "no IME Field bounds to click"
    [ -n "$ime_y" ] || fail G-INPUT-SOURCE-IBUS "the IME window is gone"
    xdotool mousemove --window "$WID" $((ime_x + ex + ew / 2)) $((ime_y + ey + eh / 2)) click 1
    ibus_source_field "clicking the field"
    xdotool key ctrl+a
    xdotool key BackSpace
    end=$(($(date +%s) + 10))
    until [ ! -s "$IME_OUT" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
    [ ! -s "$IME_OUT" ] || fail G-INPUT-SOURCE-IBUS "the field did not empty: $(cat "$IME_OUT")"
    # One source first, so that English (US) is the most recent of three.
    tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us')]"
    cstate '.keyboard.layouts == ["English (US)"]' "one source before IBus" ||
        fail G-INPUT-SOURCE-IBUS "the source list did not become one"
    tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('xkb', 'de'), ('ibus', 'tuna-test')]"
    # The keymap holds the XKB sources only.
    cstate '.keyboard.layouts == ["English (US)", "German"] and .keyboard.layout == "English (US)"' "two layouts, three sources" ||
        fail G-INPUT-SOURCE-IBUS "the XKB sources did not become the keymap"
    # An XKB source is current: the shell takes the test engine, which made
    # itself global, off the field.
    ibus_source_wait xkb:us::eng "$ibus_mru_before" "with English (US) current"
    ibus_source_field "the new sources"
    ibus_source_type "nihao " "with English (US) current"
    # Held: the third most recent source is the engine, by its name.
    xdotool keydown Super_L
    xdotool key space
    cstate '.layers | any(.namespace == "tuna-input-source-switcher")' "held switcher" ||
        { xdotool keyup Super_L; fail G-INPUT-SOURCE-IBUS "Super+Space did not open the switcher"; }
    xdotool key space
    a11y_until "$ARTIFACTS/a11y-ibus-source-popup.json" 'any(.[]; .name == "Tuna Desktop Test" and .showing)' ||
        { xdotool keyup Super_L; fail G-INPUT-SOURCE-IBUS "the held switcher did not list Tuna Desktop Test"; }
    scrot -o "$ARTIFACTS/ibus-source-popup.png" >/dev/null
    xdotool keyup Super_L
    ibus_source_wait tuna-test "[('ibus', 'tuna-test'), ('xkb', 'us'), ('xkb', 'de')]" "after the held switch"
    jq -e '.keyboard.layout == "English (US)"' "$CSTATE" >/dev/null ||
        fail G-INPUT-SOURCE-IBUS "the engine's us layout is not active"
    ibus_source_field "the held switch"
    ibus_source_type "nihao 你好" "with the IBus source current"
    # A tap flips back to the source before it.
    xdotool key super+space
    ibus_source_wait xkb:us::eng "[('xkb', 'us'), ('ibus', 'tuna-test'), ('xkb', 'de')]" "after the tap back"
    ibus_source_field "the tap back"
    ibus_source_type "nihao 你好nihao " "back on English (US)"
    # As it was: without an IBus source the shell sets the pass-through
    # engine once more and then leaves IBus alone.
    tuna_gsettings_set org.gnome.desktop.input-sources sources "$ibus_sources_before"
    cstate "[.keyboard.layouts, .keyboard.layout] == $ibus_keyboard_before" "keymap restored" ||
        fail G-INPUT-SOURCE-IBUS "the keymap did not return to $ibus_keyboard_before"
    tuna_gsettings_set org.gnome.desktop.input-sources mru-sources "$ibus_mru_before"
    ibus_source_wait xkb:us::eng "$ibus_mru_before" "with the sources restored"
    ibus_engine "$ibus_engine_before" >/dev/null || true
    ibus_source_wait "$ibus_engine_before" "$ibus_mru_before" "with the engine restored"
    pass G-INPUT-SOURCE-IBUS "Super+Space switches to an IBus source and back: its engine composes 你好 between Latin text, the held switcher shows its name, and mru-sources keeps it"
    # A password field drops the IBus sources and leaving it brings them
    # back (#346, keyboard.js _ibusSetContentType). The IME window adds the
    # field only now, so that the gates above see the window as it was.
    ibus_gate=G-INPUT-SOURCE-IBUS-PASSWORD
    # Click the IME window's field named $1, wherever it is now.
    ibus_password_click() {
        end=$(($(date +%s) + 15))
        ex=null
        until [ "$ex" != null ] || [ "$(date +%s)" -gt "$end" ]; do
            "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-ime "$ARTIFACTS/a11y-ibus-password-field.json" 20 ||
                fail G-INPUT-SOURCE-IBUS-PASSWORD "entry dump failed"
            read -r ex ey ew eh <<EOF
$(jq -r --arg name "$1" '[.[] | select(.name == $name and .showing) | .bounds | select(. != null and .[2] > 0)] | .[0] | "\(.[0]) \(.[1]) \(.[2]) \(.[3])"' "$ARTIFACTS/a11y-ibus-password-field.json")
EOF
            [ "$ex" != null ] || sleep 0.3
        done
        [ "$ex" != null ] || fail G-INPUT-SOURCE-IBUS-PASSWORD "no $1 bounds to click"
        read -r ime_x ime_y <<EOF
$(jq -r '.windows[] | select(.app_id == "tuna-ime") | .rect | "\(.[0]) \(.[1])"' "$CSTATE")
EOF
        [ -n "$ime_y" ] || fail G-INPUT-SOURCE-IBUS-PASSWORD "the IME window is gone"
        xdotool mousemove --window "$WID" $((ime_x + ex + ew / 2)) $((ime_y + ey + eh / 2)) click 1
    }
    kill -USR1 "$IME_WINDOW" || fail G-INPUT-SOURCE-IBUS-PASSWORD "the IME window is gone"
    # One source first, so that a tap picks the IBus one of two.
    tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us')]"
    cstate '.keyboard.layouts == ["English (US)"]' "one source before the password field" ||
        fail G-INPUT-SOURCE-IBUS-PASSWORD "the source list did not become one"
    tuna_gsettings_set org.gnome.desktop.input-sources sources "[('xkb', 'us'), ('ibus', 'tuna-test')]"
    ibus_source_wait xkb:us::eng "$ibus_mru_before" "with English (US) current"
    # Nothing above changes when the second source is added: the keymap and
    # the engine stay as they are. The shell lists the source only once IBus
    # has described its engine, and ignores Super+Space until it has two
    # (run 53090666986 tapped 0.5 s after the setting and nothing switched).
    # The panel's keyboard button shows exactly while there are two.
    a11y_until "$ARTIFACTS/a11y-ibus-password-sources.json" 'any(.[]; .name == "Keyboard" and .showing)' ||
        fail G-INPUT-SOURCE-IBUS-PASSWORD "the shell did not list the IBus source"
    ibus_password_click "IME Field"
    ibus_source_field "clicking the field"
    xdotool key super+space
    ibus_password_mru="[('ibus', 'tuna-test'), ('xkb', 'us')]"
    ibus_source_wait tuna-test "$ibus_password_mru" "after the tap"
    ibus_source_field "the tap"
    # The password field: the pass-through engine, the saved order as it
    # was, and the dummy text as typed. The window writes only whether its
    # text is the dummy, never the text.
    ibus_password_click "IME Password Field"
    ibus_source_wait xkb:us::eng "$ibus_password_mru" "in the password field"
    ibus_source_field "clicking the password field"
    xdotool type --delay 100 nihao
    xdotool key space
    end=$(($(date +%s) + 10))
    until [ "$(cat "$IME_PASSWORD_OUT" 2>/dev/null)" = match ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
    [ "$(cat "$IME_PASSWORD_OUT" 2>/dev/null)" = match ] ||
        fail G-INPUT-SOURCE-IBUS-PASSWORD "the password field does not hold the keys as typed"
    ibus_source_wait xkb:us::eng "$ibus_password_mru" "after typing the password"
    # The normal field: the IBus source is current again and composes.
    ibus_password_text="$(cat "$IME_OUT")"
    ibus_password_click "IME Field"
    ibus_source_wait tuna-test "$ibus_password_mru" "back in the normal field"
    ibus_source_field "leaving the password field"
    ibus_source_type "${ibus_password_text}你好" "back in the normal field"
    tuna_gsettings_set org.gnome.desktop.input-sources sources "$ibus_sources_before"
    cstate "[.keyboard.layouts, .keyboard.layout] == $ibus_keyboard_before" "keymap restored after the password field" ||
        fail G-INPUT-SOURCE-IBUS-PASSWORD "the keymap did not return to $ibus_keyboard_before"
    tuna_gsettings_set org.gnome.desktop.input-sources mru-sources "$ibus_mru_before"
    ibus_source_wait xkb:us::eng "$ibus_mru_before" "with the sources restored"
    ibus_engine "$ibus_engine_before" >/dev/null || true
    ibus_source_wait "$ibus_engine_before" "$ibus_mru_before" "with the engine restored"
    pass G-INPUT-SOURCE-IBUS-PASSWORD "a password field drops the IBus source: IBus's engine is xkb:us::eng, the keys arrive as typed and mru-sources stays; the normal field has the IBus source back and composes 你好"
    # shellcheck disable=SC2086 # two pids
    kill $IME_PIDS 2>/dev/null || true
    IME_PIDS=""
    # Back to a plain layout: later stages type straight to the apps.
    env -u DISPLAY -u IBUS_ADDRESS -u WAYLAND_SOCKET WAYLAND_DISPLAY="$SOCKET_NAME" \
        ibus engine xkb:us::eng >/dev/null 2>&1 || true
    cstate '.windows | any(.app_id == "tuna-ime") | not' "ime window gone" ||
        fail G-IME "the IME window did not close"
elif [ "${TUNA_REQUIRE_IBUS:-0}" = 1 ]; then
    fail G-IME "IBus is required (TUNA_REQUIRE_IBUS=1) but ibus-daemon or its GObject bindings are missing"
else
    echo "tuna-gtk-shell-proof: G-IME skipped (IBus not installed)"
fi

# niri's scrollable tiling (Super+Shift+T): the windows become a strip of
# columns with 16px gaps on every side, the view follows the focused
# column (whole on screen), niri's focus ring (4px of the accent) marks it,
# Super+R steps its width and Super+Left moves focus along the strip.
strip_whole() {
    cstate '((.strip_view - .strip_offset) | fabs) < 0.1' "scroll view settled" 5 || return 1
    cstate ".focused_rect[1] == 48 and .focused_rect[3] == $((HEIGHT - 32 - 32)) and
        .focused_rect[0] >= 16 and .focused_rect[0] + .focused_rect[2] <= $((WIDTH - 16))" "$1"
}
xdotool key super+shift+t
cstate '.session_mode == "scroll"' "scroll mode" || fail G-SCROLL "Super+Shift+T did not enter scroll mode"
sleep 1
strip_whole "focused column whole" || fail G-SCROLL "the focused column is not whole with gaps: $(jq -c .focused_rect "$CSTATE")"
scrot "$ARTIFACTS/24j-scroll-strip.png" >/dev/null
fx="$(jq -r '.focused_rect[0]' "$CSTATE")"
fy="$(jq -r '.focused_rect[1]' "$CSTATE")"
fw="$(jq -r '.focused_rect[2]' "$CSTATE")"
# The focused column's mark (#1497), compared against no mark at all in
# the same settled frame: PaperWM's selection (the default) changes the
# gap above and left of the column, never the window itself, and niri's
# ring (focus-indicator 'ring') changes the 4px beside it.
cstate '.focus_indicator == "paperwm" and .selection_rect == .focused_rect' "selection on the focused column" ||
    fail G-SCROLL-SELECTION "the PaperWM selection does not frame the focused column: $(jq -c '{focus_indicator, selection_rect, focused_rect}' "$CSTATE")"
tuna_gsettings_set org.tuna.shell.strip focus-indicator none
cstate '.focus_indicator == "none" and .selection_rect == null' "no indicator" ||
    fail G-SCROLL-SELECTION "focus-indicator 'none' was not applied live"
sleep 0.5
scrot "$ARTIFACTS/24j-scroll-none.png" >/dev/null
tuna_gsettings_set org.tuna.shell.strip focus-indicator ring
cstate '.focus_indicator == "ring"' "ring indicator" ||
    fail G-SCROLL-SELECTION "focus-indicator 'ring' was not applied live"
sleep 0.5
scrot "$ARTIFACTS/24j-scroll-ring.png" >/dev/null
# The ring's own keys (#2027): 8px of red reaches 6px out, where the
# default 4px ring draws nothing.
tuna_gsettings_set org.tuna.shell.strip focus-ring-width 8
tuna_gsettings_set org.tuna.shell.strip focus-ring-active-color '#ff0000'
cstate '.focus_ring == {"width": 8, "color": [255, 0, 0]}' "ring width and colour" ||
    fail G-SCROLL-FOCUS-RING "the focus-ring keys were not applied live: $(jq -c .focus_ring "$CSTATE")"
sleep 0.5
scrot "$ARTIFACTS/24j-scroll-ring-red.png" >/dev/null
ring_px="$(px "$ARTIFACTS/24j-scroll-ring-red.png" $((fx - 6)) $((fy + 200)))"
read -r ring_r ring_g ring_b <<PIXEL
$ring_px
PIXEL
{ [ "${ring_r:-0}" -ge 200 ] && [ "${ring_g:-255}" -le 60 ] && [ "${ring_b:-255}" -le 60 ]; } ||
    fail G-SCROLL-FOCUS-RING "the 8px red ring does not show 6px left of the column (pixel $ring_px)"
# By default the ring is in the accent (#3994), pinned to blue above; an
# explicit colour holds through an accent change.
if gsettings range org.gnome.desktop.interface accent-color >/dev/null 2>&1; then
    tuna_gsettings_set org.gnome.desktop.interface accent-color red
    sleep 1
    cstate '.focus_ring == {"width": 8, "color": [255, 0, 0]}' "ring override" ||
        fail G-SCROLL-FOCUS-RING "the accent replaced focus-ring-active-color: $(jq -c .focus_ring "$CSTATE")"
    tuna_gsettings_reset org.tuna.shell.strip focus-ring-width
    tuna_gsettings_reset org.tuna.shell.strip focus-ring-active-color
    cstate '.focus_ring == {"width": 4, "color": [230, 45, 66]}' "accent ring" ||
        fail G-SCROLL-FOCUS-RING "the ring did not take the red accent: $(jq -c .focus_ring "$CSTATE")"
    tuna_gsettings_set org.gnome.desktop.interface accent-color blue
fi
tuna_gsettings_reset org.tuna.shell.strip focus-ring-width
tuna_gsettings_reset org.tuna.shell.strip focus-ring-active-color
cstate '.focus_ring == {"width": 4, "color": [53, 132, 228]}' "default ring" ||
    fail G-SCROLL-FOCUS-RING "the accent ring did not come back: $(jq -c .focus_ring "$CSTATE")"
pass G-SCROLL-FOCUS-RING "focus-ring-width and focus-ring-active-color restyle the ring live, which otherwise follows the accent"
# niri's gradient (#2027): without an angle it runs down the ring, red
# beside the column's top and blue beside its bottom.
tuna_gsettings_set org.tuna.shell.strip focus-ring-width 8
tuna_gsettings_set org.tuna.shell.strip focus-ring-active-gradient '#ff0000 #0000ff'
cstate '.focus_ring.width == 8 and
    .focus_ring_gradient == {"from": [255, 0, 0], "to": [0, 0, 255], "angle": 180}' "ring gradient" ||
    fail G-SCROLL-FOCUS-RING-GRADIENT "the gradient key was not applied live: $(jq -c '{focus_ring, focus_ring_gradient}' "$CSTATE")"
sleep 0.5
gradient_png="$ARTIFACTS/24j-scroll-ring-gradient.png"
scrot "$gradient_png" >/dev/null
fh="$(jq -r '.focused_rect[3]' "$CSTATE")"
gradient_top="$(px "$gradient_png" $((fx - 6)) $((fy + 20)))"
gradient_bottom="$(px "$gradient_png" $((fx - 6)) $((fy + fh - 20)))"
read -r top_r top_g top_b bottom_r bottom_g bottom_b <<PIXELS
$gradient_top $gradient_bottom
PIXELS
echo "tuna-gtk-shell-proof: ring gradient top $gradient_top bottom $gradient_bottom"
{ [ "${top_r:-0}" -ge 200 ] && [ "${top_g:-255}" -le 60 ] && [ "${top_b:-255}" -le 60 ]; } ||
    fail G-SCROLL-FOCUS-RING-GRADIENT "the ring is not red beside the column's top (pixel $gradient_top)"
{ [ "${bottom_r:-255}" -le 60 ] && [ "${bottom_g:-255}" -le 60 ] && [ "${bottom_b:-0}" -ge 200 ]; } ||
    fail G-SCROLL-FOCUS-RING-GRADIENT "the ring is not blue beside the column's bottom (pixel $gradient_bottom)"
tuna_gsettings_reset org.tuna.shell.strip focus-ring-width
tuna_gsettings_reset org.tuna.shell.strip focus-ring-active-gradient
cstate '.focus_ring == {"width": 4, "color": [53, 132, 228]} and .focus_ring_gradient == null' "default ring" ||
    fail G-SCROLL-FOCUS-RING-GRADIENT "the default ring did not come back: $(jq -c '{focus_ring, focus_ring_gradient}' "$CSTATE")"
pass G-SCROLL-FOCUS-RING-GRADIENT "focus-ring-active-gradient runs down the ring live"
# niri's border (#2027): 8px of red just outside the focused window, which
# gives them up at its top and bottom; the gap stays outside them.
border_before="$(jq -c .focused_rect "$CSTATE")"
tuna_gsettings_set org.tuna.shell.strip focus-indicator none
tuna_gsettings_set org.tuna.shell.strip border-width 8
tuna_gsettings_set org.tuna.shell.strip border-active-color '#ff0000'
cstate ".focus_indicator == \"none\" and
    .strip_border == {\"width\": 8, \"color\": [255, 0, 0], \"gradient\": null} and
    .focused_rect[1] == ${border_before}[1] + 8 and
    .focused_rect[3] == ${border_before}[3] - 16" "strip border" ||
    fail G-SCROLL-BORDER "the border keys were not applied live: $(jq -c '{focus_indicator, strip_border, focused_rect}' "$CSTATE") (was $border_before)"
sleep 0.5
border_png="$ARTIFACTS/24j-scroll-border.png"
scrot "$border_png" >/dev/null
read -r border_x border_y <<RECT
$(jq -r '.focused_rect | "\(.[0]) \(.[1])"' "$CSTATE")
RECT
border_px="$(px "$border_png" $((border_x - 4)) $((border_y + 200)))"
read -r border_r border_g border_b <<PIXEL
$border_px
PIXEL
{ [ "${border_r:-0}" -ge 200 ] && [ "${border_g:-255}" -le 60 ] && [ "${border_b:-255}" -le 60 ]; } ||
    fail G-SCROLL-BORDER "the 8px red border does not show 4px left of the window (pixel $border_px)"
tuna_gsettings_reset org.tuna.shell.strip border-width
tuna_gsettings_reset org.tuna.shell.strip border-active-color
tuna_gsettings_set org.tuna.shell.strip focus-indicator ring
cstate ".focus_indicator == \"ring\" and .strip_border.width == 0 and
    .focused_rect == $border_before" "no border" ||
    fail G-SCROLL-BORDER "the window did not get its place back: $(jq -c '{focus_indicator, strip_border, focused_rect}' "$CSTATE") (was $border_before)"
sleep 0.5
pass G-SCROLL-BORDER "border-width makes room for a border-active-color border live"
tuna_gsettings_set org.tuna.shell.strip focus-indicator paperwm
cstate '.focus_indicator == "paperwm"' "paperwm indicator" ||
    fail G-SCROLL-SELECTION "focus-indicator 'paperwm' was not restored"
# Summed |RGB| difference between pixel $3,$4 of frame $1 and $5,$6 of $2.
px_delta() {
    read -r pd_r1 pd_g1 pd_b1 pd_r2 pd_g2 pd_b2 <<PIXELS
$(px "$1" "$3" "$4") $(px "$2" "$5" "$6")
PIXELS
    pd_abs() { if [ "$1" -gt "$2" ]; then echo $(($1 - $2)); else echo $(($2 - $1)); fi; }
    echo $(($(pd_abs "${pd_r1:-0}" "${pd_r2:-0}") + $(pd_abs "${pd_g1:-0}" "${pd_g2:-0}") + $(pd_abs "${pd_b1:-0}" "${pd_b2:-0}")))
}
strip_png="$ARTIFACTS/24j-scroll-strip.png"
none_png="$ARTIFACTS/24j-scroll-none.png"
sel_top="$(px_delta "$strip_png" "$none_png" $((fx + fw / 2)) $((fy - 5)) $((fx + fw / 2)) $((fy - 5)))"
sel_left="$(px_delta "$strip_png" "$none_png" $((fx - 5)) $((fy + 200)) $((fx - 5)) $((fy + 200)))"
sel_out="$(px_delta "$strip_png" "$none_png" $((fx - 14)) $((fy + 200)) $((fx - 14)) $((fy + 200)))"
sel_in="$(px_delta "$strip_png" "$none_png" $((fx + fw / 2)) $((fy + 200)) $((fx + fw / 2)) $((fy + 200)))"
ring_left="$(px_delta "$ARTIFACTS/24j-scroll-ring.png" "$none_png" $((fx - 2)) $((fy + 200)) $((fx - 2)) $((fy + 200)))"
echo "tuna-gtk-shell-proof: selection deltas top $sel_top left $sel_left beyond $sel_out inside $sel_in, ring $ring_left"
{ [ "$sel_top" -ge 24 ] && [ "$sel_left" -ge 24 ]; } ||
    fail G-SCROLL-SELECTION "the PaperWM selection does not show in the gap above and left of the column (deltas $sel_top, $sel_left)"
[ "$sel_out" -le 6 ] ||
    fail G-SCROLL-SELECTION "the selection reaches more than 10px past the column (delta $sel_out at 14px)"
[ "$sel_in" -eq 0 ] ||
    fail G-SCROLL-SELECTION "the selection tints the focused window itself (delta $sel_in)"
[ "$ring_left" -ge 24 ] ||
    fail G-SCROLL-SELECTION "focus-indicator 'ring' drew no ring beside the column (delta $ring_left)"
pass G-SCROLL-SELECTION "PaperWM's accent selection frames the focused column 10px out, behind it; 'ring' and 'none' apply live"
# The selection's own keys (#2027): 14px reaches 12px out, where the
# default ends at 10px, and square corners fill the outer corner that
# the rounded ones leave empty.
tuna_gsettings_set org.tuna.shell.strip selection-border-size 14
tuna_gsettings_set org.tuna.shell.strip selection-border-radius 0
cstate '.selection_style == {"size": 14, "radius": 0}' "selection size and radius" ||
    fail G-SCROLL-SELECTION-STYLE "the selection-border keys were not applied live: $(jq -c .selection_style "$CSTATE")"
sleep 0.5
style_png="$ARTIFACTS/24j-scroll-selection-style.png"
scrot "$style_png" >/dev/null
style_left="$(px_delta "$style_png" "$none_png" $((fx - 12)) $((fy + 200)) $((fx - 12)) $((fy + 200)))"
style_corner="$(px_delta "$style_png" "$none_png" $((fx - 11)) $((fy - 11)) $((fx - 11)) $((fy - 11)))"
echo "tuna-gtk-shell-proof: restyled selection deltas left $style_left corner $style_corner"
[ "$style_left" -ge 24 ] ||
    fail G-SCROLL-SELECTION-STYLE "the 14px selection does not show 12px left of the column (delta $style_left)"
[ "$style_corner" -ge 24 ] ||
    fail G-SCROLL-SELECTION-STYLE "the square selection does not fill its top-left corner (delta $style_corner)"
tuna_gsettings_reset org.tuna.shell.strip selection-border-size
tuna_gsettings_reset org.tuna.shell.strip selection-border-radius
cstate '.selection_style == {"size": 10, "radius": -1}' "default selection" ||
    fail G-SCROLL-SELECTION-STYLE "the default selection did not come back: $(jq -c .selection_style "$CSTATE")"
pass G-SCROLL-SELECTION-STYLE "selection-border-size and selection-border-radius restyle the selection live"
# Strip columns carry no tiled state (#1497), so libadwaita keeps its
# rounded corners: just inside the column's top-left corner is what lies
# behind the window, 40px along the same row is the header bar.
round="$(px_delta "$none_png" "$none_png" $((fx + 1)) $((fy + 2)) $((fx + 40)) $((fy + 2)))"
[ "$round" -ge 30 ] ||
    fail G-SCROLL-ROUNDED "the strip column's corner is square (corner and header differ by only $round)"
pass G-SCROLL-ROUNDED "strip columns keep libadwaita's rounded corners"
before_w="$(jq -r '.focused_rect[2]' "$CSTATE")"
before_id="$(jq -r '.focused' "$CSTATE")"
xdotool key super+r
cstate ".focused_rect[2] != $before_w" "preset" || fail G-SCROLL "Super+R did not change the column width"
strip_whole "widened column whole" || fail G-SCROLL "the widened column is not whole on screen"
# The walkthrough's column-widths frame: the widened column, before focus moves.
scrot "$ARTIFACTS/24k-scroll-preset.png" >/dev/null
xdotool key super+Left
cstate ".focused != $before_id" "focus moved" || fail G-SCROLL "Super+Left did not move focus along the strip"
strip_whole "newly focused column whole" || fail G-SCROLL "the view did not follow focus"
scrot "$ARTIFACTS/24k-scroll-follow.png" >/dev/null
# Insert at the focused column, move it, and close it through the GTK client.
scroll_parent="$(jq -r .focused "$CSTATE")"
scroll_parent_x="$(jq -r --argjson id "$scroll_parent" '.strip_offset as $v | .windows[] | select(.id == $id) | (.rect[0] + $v | round)' "$CSTATE")"
scroll_parent_w="$(jq -r '.focused_rect[2]' "$CSTATE")"
scroll_count="$(jq '.windows | length' "$CSTATE")"
SCROLL_REQUESTS="$ARTIFACTS/scroll-requests.json"
rm -f "$SCROLL_REQUESTS" "$SCROLL_REQUESTS.ack"
WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_REQUESTS="$SCROLL_REQUESTS" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Scroll Probe" '#00a040' >"$ARTIFACTS/scroll-probe.log" 2>&1 &
SCROLL_PROBE_PID=$!
cstate ".windows | length == $((scroll_count + 1))" "new scroll column" || fail G-SCROLL-COLUMNS "new column did not map"
scroll_probe="$(jq -r .focused "$CSTATE")"
sleep 1
probe_x="$(jq -r --argjson id "$scroll_probe" '.strip_offset as $v | .windows[] | select(.id == $id) | (.rect[0] + $v | round)' "$CSTATE")"
[ "$probe_x" -eq $((scroll_parent_x + scroll_parent_w + 16)) ] || fail G-SCROLL-COLUMNS "new column not right of focus"
strip_whole "new column whole" || fail G-SCROLL-COLUMNS "new column outside view"
# A fullscreen request covers the output, then restores its prior column.
scroll_request() {
    printf '{"generation":%s,"request":"%s"}\n' "$1" "$2" >"$SCROLL_REQUESTS"
    end=$(($(date +%s) + 5))
    until [ "$(cat "$SCROLL_REQUESTS.ack" 2>/dev/null)" = "$1" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.1; done
    [ "$(cat "$SCROLL_REQUESTS.ack" 2>/dev/null)" = "$1" ] || fail G-SCROLL-LAYOUTS "client request not acknowledged"
    sleep 0.3
}
scroll_request 1 fullscreen
cstate ".focused_rect == [0, 0, $WIDTH, $HEIGHT]" "client fullscreen covers output" ||
    fail G-SCROLL-LAYOUTS "client fullscreen did not cover the output"
cstate '.layers | any(.namespace == "tuna-panel") | not' "client fullscreen hides panel" ||
    fail G-SCROLL-LAYOUTS "client fullscreen did not hide the panel"
scroll_request 2 unfullscreen
strip_whole "client unfullscreen restored column" || fail G-SCROLL-LAYOUTS "client unfullscreen did not restore the column"
cstate '.focused_rect[2] == 616' "client unfullscreen restored preset" ||
    fail G-SCROLL-LAYOUTS "client unfullscreen changed the preset width"
cstate '.layers | any(.namespace == "tuna-panel")' "client unfullscreen restores panel" ||
    fail G-SCROLL-LAYOUTS "client unfullscreen did not restore the panel"
xdotool key super+shift+f
cstate ".focused_rect == [0, 0, $WIDTH, $HEIGHT]" "Super+Shift+F fullscreen" ||
    fail G-SCROLL-LAYOUTS "Super+Shift+F did not fullscreen the focused column"
cstate '.layers | any(.namespace == "tuna-panel") | not' "Super+Shift+F hides panel" ||
    fail G-SCROLL-LAYOUTS "Super+Shift+F did not hide the panel"
xdotool key super+shift+f
strip_whole "Super+Shift+F restored column" || fail G-SCROLL-LAYOUTS "Super+Shift+F did not restore the column"
cstate '.focused_rect[2] == 616' "Super+Shift+F restored preset" ||
    fail G-SCROLL-LAYOUTS "Super+Shift+F changed the preset width"
cstate '.layers | any(.namespace == "tuna-panel")' "Super+Shift+F restores panel" ||
    fail G-SCROLL-LAYOUTS "Super+Shift+F did not restore the panel"
# niri's toggle-windowed-fullscreen (#2029): GTK is told it is fullscreen
# while the window stays the same column and the panel stays up.
SCROLL_TOLD="$ARTIFACTS/scroll-windowed-fullscreen.txt"
scroll_told_generation=100
# Wait up to 5 s for the probe's GTK to say its window's fullscreen is $1.
scroll_told() {
    scroll_told_end=$(($(date +%s) + 5))
    while :; do
        scroll_told_generation=$((scroll_told_generation + 1))
        rm -f "$SCROLL_TOLD"
        printf '{"generation":%s,"request":"report-fullscreen","out":"%s"}\n' \
            "$scroll_told_generation" "$SCROLL_TOLD" >"$SCROLL_REQUESTS"
        sleep 0.3
        [ "$(cat "$SCROLL_TOLD" 2>/dev/null)" != "$1" ] || return 0
        [ "$(date +%s)" -lt "$scroll_told_end" ] || return 1
    done
}
windowed_rect="$(jq -c .focused_rect "$CSTATE")"
scroll_told false || fail G-SCROLL-WINDOWED-FULLSCREEN "the probe says it is fullscreen before the chord"
xdotool key super+ctrl+shift+f
cstate ".focused_windowed_fullscreen and .focused_rect == $windowed_rect" "windowed fullscreen" ||
    fail G-SCROLL-WINDOWED-FULLSCREEN "Super+Ctrl+Shift+F did not keep the column in windowed fullscreen: $(jq -c '{focused_windowed_fullscreen, focused_rect}' "$CSTATE"), was $windowed_rect"
scroll_told true || fail G-SCROLL-WINDOWED-FULLSCREEN "GTK was not told it is fullscreen"
cstate ".focused_rect == $windowed_rect and (.layers | any(.namespace == \"tuna-panel\"))" "column and panel kept" ||
    fail G-SCROLL-WINDOWED-FULLSCREEN "the fullscreen client moved its column or hid the panel"
scrot "$ARTIFACTS/24k-scroll-windowed-fullscreen.png" >/dev/null
xdotool key super+ctrl+shift+f
cstate "(.focused_windowed_fullscreen | not) and .focused_rect == $windowed_rect" "windowed fullscreen off" ||
    fail G-SCROLL-WINDOWED-FULLSCREEN "a second Super+Ctrl+Shift+F did not end windowed fullscreen"
scroll_told false || fail G-SCROLL-WINDOWED-FULLSCREEN "GTK was not told it left fullscreen"
pass G-SCROLL-WINDOWED-FULLSCREEN "Super+Ctrl+Shift+F tells the focused column's GTK client it is fullscreen and back while the column keeps its rectangle and the panel stays"
# niri's toggle-window-floating (#1668): Super+Ctrl+V lifts the probe over
# the strip at a size of its own, where moving along the strip leaves it,
# and the window menu's Tile puts it back right of the column focused last,
# its parent column.
FLOAT_RECT='(.windows[] | select(.id == $probe) | .rect)'
float_rect() { jq -c --argjson probe "$scroll_probe" "$FLOAT_RECT" "$CSTATE"; }
xdotool key super+ctrl+v
cstate ".focused == $scroll_probe and .focused_strip_floating and .focused_rect != $windowed_rect" "probe floats" ||
    fail G-SCROLL-FLOAT "Super+Ctrl+V did not float the focused column: $(jq -c '{focused, focused_strip_floating, focused_rect}' "$CSTATE")"
# The size its client picks in answer, before comparing.
sleep 1
floated_rect="$(float_rect)"
scrot "$ARTIFACTS/24k-scroll-float.png" >/dev/null
xdotool key super+ctrl+shift+v
cstate ".focused == $scroll_parent and (.focused_strip_floating | not)" "focus back in the strip" ||
    fail G-SCROLL-FLOAT "Super+Ctrl+Shift+V did not focus the strip from the floating window"
xdotool key super+Home
sleep 1
xdotool key super+End
sleep 1
[ "$(float_rect)" = "$floated_rect" ] ||
    fail G-SCROLL-FLOAT "scrolling the strip moved the floating window from $floated_rect to $(float_rect)"
for _ in 1 2 3 4 5 6 7 8; do
    [ "$(jq .focused "$CSTATE")" != "$scroll_parent" ] || break
    xdotool key super+Left
    sleep 0.5
done
cstate ".focused == $scroll_parent" "parent column focused under the floating window" ||
    fail G-SCROLL-FLOAT "Super+Left did not return to the parent column"
xdotool key super+ctrl+shift+v
cstate ".focused == $scroll_probe and .focused_strip_floating" "focus on the floating window" ||
    fail G-SCROLL-FLOAT "Super+Ctrl+Shift+V did not focus the floating window from the strip"
xdotool key alt+space
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-scroll-float-menu.json" 20 \
    --press "Tile" || fail G-SCROLL-FLOAT "the floating window's menu has no Tile"
cstate ".focused == $scroll_probe and (.focused_strip_floating | not) and .focused_rect[2:] == ($windowed_rect | .[2:])" "probe tiled again" ||
    fail G-SCROLL-FLOAT "Tile did not return the window to its column size: $(jq -c '{focused, focused_strip_floating, focused_rect}' "$CSTATE"), was $windowed_rect"
strip_whole "tiled column whole" || fail G-SCROLL-FLOAT "the tiled column is not whole on screen"
[ "$(jq -r --argjson id "$scroll_probe" '.strip_offset as $v | .windows[] | select(.id == $id) | (.rect[0] + $v | round)' "$CSTATE")" -eq "$probe_x" ] ||
    fail G-SCROLL-FLOAT "the tiled window is not right of the column focused last"
# niri's right click during a move: drag the probe with Super held from its
# middle to $1,$2, toggling on the way where it drops.
float_drag() {
    float_from="$(jq -r '.focused_rect | "\(.[0] + (.[2] / 2 | floor)) \(.[1] + (.[3] / 2 | floor))"' "$CSTATE")"
    xdotool mousemove --window "$WID" "${float_from% *}" "${float_from#* }" keydown Super_L mousedown 1
    sleep 0.3
    xdotool mousemove --window "$WID" $((${float_from% *} - 20)) $((${float_from#* } + 20))
    sleep 0.3
    xdotool click 3
    sleep 0.3
    xdotool mousemove --window "$WID" "$1" "$2"
    sleep 0.5
    xdotool mouseup 1 keyup Super_L
}
float_drag $((WIDTH / 2)) $((HEIGHT / 2))
cstate ".focused == $scroll_probe and .focused_strip_floating" "right click in a drag floats the probe" ||
    fail G-SCROLL-FLOAT "a right click during a Super+drag did not float the column: $(jq -c '{focused, focused_strip_floating, focused_rect}' "$CSTATE")"
sleep 1
scrot "$ARTIFACTS/24k-scroll-float-drag.png" >/dev/null
# Back at the parent column's edge that is in view, half its height down, so
# that it lands as a column of its own.
float_edge="$(jq -r --argjson id "$scroll_parent" '.windows[] | select(.id == $id) | .rect | if .[0] >= 48 then .[0] - 8 else .[0] + .[2] + 8 end' "$CSTATE")"
float_drag "$float_edge" $((HEIGHT / 2))
cstate ".focused == $scroll_probe and (.focused_strip_floating | not) and .focused_rect[2:] == ($windowed_rect | .[2:])" "right click in a drag tiles the probe" ||
    fail G-SCROLL-FLOAT "a right click during a Super+drag did not put the window back in the strip: $(jq -c '{focused, focused_strip_floating, focused_rect}' "$CSTATE")"
# Right of its parent again, wherever it landed, for the checks below.
xdotool key super+ctrl+v
cstate ".focused == $scroll_probe and .focused_strip_floating" "probe floats before it goes back" ||
    fail G-SCROLL-FLOAT "Super+Ctrl+V did not float the dropped column"
sleep 1
xdotool key super+ctrl+v
cstate ".focused == $scroll_probe and (.focused_strip_floating | not) and .focused_rect[2:] == ($windowed_rect | .[2:])" "probe back in the strip" ||
    fail G-SCROLL-FLOAT "Super+Ctrl+V did not put the window back in the strip"
strip_whole "probe column whole after the drags" || fail G-SCROLL-FLOAT "the column is not whole on screen after the drags"
[ "$(jq -r --argjson id "$scroll_probe" '.strip_offset as $v | .windows[] | select(.id == $id) | (.rect[0] + $v | round)' "$CSTATE")" -eq "$probe_x" ] ||
    fail G-SCROLL-FLOAT "the window is not right of its parent column after the drags"
pass G-SCROLL-FLOAT "Super+Ctrl+V floats the focused column over the strip, scrolling the strip leaves it in place, Super+Ctrl+Shift+V moves focus between them, the window menu's Tile puts it back in the strip, and a right click during a Super+drag switches it between the two"
# PaperWM's scratch layer on the floating layer (#2012). Both keys are unbound
# by default. While hidden, the chord into the floating layer finds nothing
# there; shown again, the window is where it was.
tuna_gsettings_set org.tuna.shell.keybindings toggle-floating-layer "['<Super><Ctrl>F9']"
tuna_gsettings_set org.tuna.shell.keybindings toggle-recent-floating-window "['<Super><Ctrl>F10']"
xdotool key super+ctrl+v
cstate ".focused == $scroll_probe and .focused_strip_floating" "probe floats before it hides" ||
    fail G-SCROLL-FLOAT-HIDE "Super+Ctrl+V did not float the focused column"
sleep 1
floated_rect="$(float_rect)"
# F-key chords go through fkey_tap (keysyms: ffc6 is F9, ffc7 is F10).
for float_tap in F9:ffc6 F10:ffc7; do
    float_key="${float_tap%:*}"
    fkey_tap "Super_L Control_L" "${float_tap#*:}" || fail G-SCROLL-FLOAT-HIDE "the $float_key tap failed"
    cstate ".focused == $scroll_parent" "$float_key hides the floating window" ||
        fail G-SCROLL-FLOAT-HIDE "$float_key did not hand focus to the strip: $(jq -c '{focused, focused_strip_floating}' "$CSTATE")"
    xdotool key super+ctrl+shift+v
    sleep 1
    [ "$(jq .focused "$CSTATE")" = "$scroll_parent" ] ||
        fail G-SCROLL-FLOAT-HIDE "the window hidden by $float_key still takes focus"
    scrot "$ARTIFACTS/24k-scroll-float-hidden-$float_key.png" >/dev/null
    fkey_tap "Super_L Control_L" "${float_tap#*:}" || fail G-SCROLL-FLOAT-HIDE "the second $float_key tap failed"
    # Showing the layer leaves the focus; recalling one window takes it.
    if [ "$float_key" = F9 ]; then
        sleep 1
        xdotool key super+ctrl+shift+v
    fi
    cstate ".focused == $scroll_probe and .focused_strip_floating" "$float_key brings the floating window back" ||
        fail G-SCROLL-FLOAT-HIDE "$float_key did not bring the floating window back"
    [ "$(float_rect)" = "$floated_rect" ] ||
        fail G-SCROLL-FLOAT-HIDE "$float_key moved the floating window from $floated_rect to $(float_rect)"
done
xdotool key super+ctrl+v
cstate ".focused == $scroll_probe and (.focused_strip_floating | not)" "probe tiled after it was hidden" ||
    fail G-SCROLL-FLOAT-HIDE "Super+Ctrl+V did not put the window back in the strip"
strip_whole "probe column whole after hiding" || fail G-SCROLL-FLOAT-HIDE "the column is not whole on screen"
tuna_gsettings_reset org.tuna.shell.keybindings toggle-floating-layer
tuna_gsettings_reset org.tuna.shell.keybindings toggle-recent-floating-window
pass G-SCROLL-FLOAT-HIDE "the bound toggle-floating-layer and toggle-recent-floating-window keys hide the floating window, which then takes no focus, and bring it back where it was"
scroll_preset_w="$(jq -r '.focused_rect[2]' "$CSTATE")"
scroll_request 3 maximize
strip_whole "maximize kept a column" || fail G-SCROLL-LAYOUTS "maximize escaped the strip"
cstate ".focused_rect[0] == 16 and .focused_rect[2] == $((WIDTH - 32))" "maximize widened column" ||
    fail G-SCROLL-LAYOUTS "maximize did not widen the column to the work area"
scroll_request 4 unmaximize
strip_whole "unmaximize kept a column" || fail G-SCROLL-LAYOUTS "unmaximize escaped the strip"
cstate ".focused_rect[2] == $scroll_preset_w" "unmaximize restored column" ||
    fail G-SCROLL-LAYOUTS "unmaximize did not restore the earlier column width"
# Unmaximize restores the width, not the view, which maximize scrolled to
# this column's left edge. Walk to the parent column and back so both are on
# screen again: the drag below then drops the probe before its parent, the
# column order the move, wheel, swipe and dialog gates start from.
xdotool key super+Left
cstate ".focused == $scroll_parent" "parent column focused before the drag" ||
    fail G-SCROLL-LAYOUTS "Super+Left did not reach the parent column after unmaximize"
xdotool key super+Right
cstate ".focused == $scroll_probe and any(.windows[]; .id == $scroll_parent and .rect[0] >= 16)" "parent and probe columns in view" ||
    fail G-SCROLL-LAYOUTS "the parent column is not in view beside the probe before the drag"
strip_whole "probe column whole before the drag" || fail G-SCROLL-LAYOUTS "the probe column is not whole before the drag"
fx="$(jq -r '.focused_rect[0]' "$CSTATE")"
drag $((fx + 200)) 70 2 100
strip_whole "edge tiling kept a column" || fail G-SCROLL-LAYOUTS "edge snap escaped strip"
pass G-SCROLL-LAYOUTS "fullscreen covers the output and restores its scroll column; maximize widens and restores a column; edge tiling retains strip membership"
xdotool key super+shift+Left
sleep 1
moved_x="$(jq -r --argjson id "$scroll_probe" '.strip_offset as $v | .windows[] | select(.id == $id) | (.rect[0] + $v | round)' "$CSTATE")"
[ "$moved_x" -lt "$probe_x" ] || fail G-SCROLL-COLUMNS "Super+Shift+Left did not move the column"
# niri's move-column-to-last and -first (#2019): the focused column ends
# right, then left, of every other one, and keeps the focus. Super+Shift+Right
# then takes it back to the order the gates below expect.
COLUMN_ORDER='(.active_workspace as $ws | [.windows[] | select(.workspace == $ws) | {id, x: .rect[0]}] | sort_by(.x) | map(.id))'
column_order() { jq -c "$COLUMN_ORDER" "$CSTATE"; }
# Move the focused column right, a slot at a time, back to order $1.
restore_columns() {
    for _ in 1 2 3 4 5 6 7 8; do
        order_now="$(column_order)"
        [ "$order_now" != "$1" ] || return 0
        xdotool key super+shift+Right
        cstate "$COLUMN_ORDER != $order_now" "column moved right" 5 || return 1
    done
    [ "$(column_order)" = "$1" ]
}
order_before="$(column_order)"
xdotool key super+ctrl+End
cstate ".focused == $scroll_probe and ${COLUMN_ORDER}[-1] == $scroll_probe" "column moved last" ||
    fail G-SCROLL-COLUMNS "Super+Ctrl+End did not move the column to the last place"
xdotool key super+ctrl+Home
cstate ".focused == $scroll_probe and ${COLUMN_ORDER}[0] == $scroll_probe" "column moved first" ||
    fail G-SCROLL-COLUMNS "Super+Ctrl+Home did not move the column to the first place"
restore_columns "$order_before" ||
    fail G-SCROLL-COLUMNS "the columns did not return to $order_before (now $(column_order))"
# Plain scrolling is the client's in scroll mode, as in niri: the strip
# and focus stay put. Only niri's Super wheel binds act on the strip.
wheel_before="$(jq .strip_offset "$CSTATE")"
wheel_focus="$(jq .focused "$CSTATE")"
wheel_count="$(jq '.windows | length' "$CSTATE")"
wheel_abs="$(jq '.focused_rect[0] + .strip_offset' "$CSTATE")"
xdotool mousemove --window "$WID" $((WIDTH - 10)) 400 click 5 click 5 click 4
sleep 0.5
cstate ".strip_offset == $wheel_before and .focused == $wheel_focus" "plain wheel left the strip" ||
    fail G-SCROLL-WHEEL "a plain wheel moved the strip or focus instead of reaching the client"
# Super+Shift+wheel up focuses a column to the left (niri
# focus-column-left), Super+Shift+wheel down one to the right. The nested X11
# backend's xdotool click is not one exact detent (focus ended two columns
# right after one click down, which "up" hid by stopping at the first
# column), so this gate checks the direction in strip coordinates; the exact
# one-column-per-detent rule is the compositor's unit test.
xdotool keydown super keydown shift click 4 keyup shift keyup super
cstate ".focused != $wheel_focus and (.windows | length) == $wheel_count and (.focused_rect[0] + .strip_offset) < $wheel_abs" "Super+Shift+wheel up" ||
    fail G-SCROLL-WHEEL "Super+Shift+wheel up did not focus a column to the left (focus was $wheel_focus at $wheel_abs, now $(jq -c '[.focused, .focused_rect[0], .strip_offset]' "$CSTATE"))"
strip_whole "wheel-focused column whole" || fail G-SCROLL-WHEEL "the view did not follow the wheel focus"
left_focus="$(jq .focused "$CSTATE")"
left_abs="$(jq '.focused_rect[0] + .strip_offset' "$CSTATE")"
xdotool keydown super keydown shift click 5 keyup shift keyup super
cstate ".focused != $left_focus and (.focused_rect[0] + .strip_offset) > $left_abs" "Super+Shift+wheel down" ||
    fail G-SCROLL-WHEEL "Super+Shift+wheel down did not focus a column to the right (focus was $left_focus at $left_abs, now $(jq -c '[.focused, .focused_rect[0], .strip_offset]' "$CSTATE"))"
strip_whole "wheel-focused column whole after down" || fail G-SCROLL-WHEEL "the view did not follow the wheel focus to the right"
# With Ctrl the same wheel moves the focused column instead (#2019). One
# nested click may move it several slots, so Super+Shift+Right then takes it
# back to its place for the gates below.
ctrl_focus="$(jq .focused "$CSTATE")"
ctrl_abs="$(jq '.focused_rect[0] + .strip_offset' "$CSTATE")"
order_before="$(column_order)"
xdotool keydown super keydown ctrl keydown shift click 4 keyup shift keyup ctrl keyup super
cstate ".focused == $ctrl_focus and (.focused_rect[0] + .strip_offset) < $ctrl_abs" "Super+Ctrl+Shift+wheel up" ||
    fail G-SCROLL-WHEEL "Super+Ctrl+Shift+wheel up did not move the focused column left"
restore_columns "$order_before" ||
    fail G-SCROLL-WHEEL "the columns did not return to $order_before (now $(column_order))"
pass G-SCROLL-WHEEL "a plain wheel reaches the client; Super+Shift+wheel up focuses a column to the left ($wheel_focus to $left_focus) and down one to the right, without changing membership; with Ctrl the wheel moves the column"
# niri's three-finger swipe in scroll mode (#1648), through the real
# gesture handler with synthetic phases (natural scrolling, GNOME's
# default): sideways moves the view with the fingers, then snaps to a
# column edge and focuses the furthest whole column; up and down switch
# workspaces. Event times are explicit so the release velocity never
# depends on the runner.
strip_swipe_sequence=40
strip_swipe() {
    strip_swipe_sequence=$((strip_swipe_sequence + 1))
    printf '{"phase":"%s","dx":%s,"dy":%s,"time":%s,"fingers":%s,"sequence":%s}\n' \
        "$1" "$2" "$3" "$4" "${5:-3}" "$strip_swipe_sequence" >"$TUNA_PROOF_SWIPE_INPUT.tmp"
    mv "$TUNA_PROOF_SWIPE_INPUT.tmp" "$TUNA_PROOF_SWIPE_INPUT"
    cstate ".proof_swipe_sequence == $strip_swipe_sequence" "strip swipe phase $strip_swipe_sequence" 5 ||
        fail G-SCROLL-SWIPE "the compositor never read synthetic swipe phase $strip_swipe_sequence"
    sleep 0.2
}
for _ in 1 2 3 4 5; do xdotool key super+Left; sleep 0.2; done
strip_whole "first column whole" || fail G-SCROLL-SWIPE "Super+Left did not reach the first column"
cstate '.strip_offset == 0' "strip at its start" || fail G-SCROLL-SWIPE "the view is not at the strip's start"
swipe_first="$(jq .focused "$CSTATE")"
swipe_ws="$(jq .active_workspace "$CSTATE")"
swipe_count="$(jq '.windows | length' "$CSTATE")"
# "LEFT RIGHT" of a $3 px bar drawn in picture $1 on line $4, starting up to
# 24 px right of $2, each 4 px in from the bar's rounded end. Fails when what
# is drawn there is not as wide as the bar.
bar_row() {
    ffmpeg -nostdin -loglevel error -i "$1" -vf "crop=$(($3 + 28)):1:$2:$4,format=gray" -f rawvideo - |
        od -An -v -tu1 | tr -s ' ' '\n' | awk -v from="$2" -v width="$3" '
            BEGIN { n = 0 }
            $1 == "" { next }
            $1 >= 60 && first == "" { first = n }
            $1 >= 60 { last = n }
            { n++ }
            END {
                drawn = last - first + 1
                if (first == "" || drawn < width - 2 || drawn > width) exit 1
                print from + first + 4, from + last - 4
            }'
}
# The top bar's position bar (#2010): its name says the focused column and
# the visible range the compositor reports, and the part in view is drawn
# brighter than the rest of the strip. $1 is the end of the strip in view,
# start or end, and $2 a jq condition on the reported view.
position_bar_shows() {
    cstate ".strip_view_position | .columns >= 2 and ($2)" "strip position at its $1" ||
        fail G-SCROLL-POSITION "the reported strip position is not at its $1: $(jq -c .strip_view_position "$CSTATE")"
    snapshot_state "$CSTATE" "$ARTIFACTS/scroll-position-$1.json"
    position_pattern="$(jq -r '.strip_view_position | "^Workspace [0-9]+ of [0-9]+, column \(.focused + 1) of \(.columns)$"' "$ARTIFACTS/scroll-position-$1.json")"
    a11y_until "$ARTIFACTS/a11y-scroll-position-$1.json" \
        "any(.[]; .showing and (.name | test(\"$position_pattern\")) and .bounds[2] > 0)" ||
        fail G-SCROLL-POSITION "the top bar does not show a workspace indicator matching $position_pattern"
    # The first workspace's row: the rows are centred in the indicator. Some
    # GTK builds leave the panel button's padding out of a widget's reported
    # origin (close_dialog_button), so the row's ends are read off the picture
    # there, and only its size and height are taken from the report.
    read -r position_from position_width position_y <<EOF
$(jq -r --arg re "$position_pattern" '[.[] | select(.showing and (.name | test($re)))][0].bounds |
    "\(.[0] | floor) \(.[2] | floor) \(.[1] + .[3] / 2 - 3 | floor)"' "$ARTIFACTS/a11y-scroll-position-$1.json")
EOF
    position_png="$ARTIFACTS/24l-scroll-position-$1.png"
    scrot -o "$position_png" >/dev/null
    position_row="$(bar_row "$position_png" "$position_from" "$position_width" "$position_y")" ||
        fail G-SCROLL-POSITION "no $position_width px bar is drawn at the workspace indicator ($position_from,$position_y)"
    position_left="${position_row% *}"
    position_right="${position_row#* }"
    read -r _ position_seen _ <<EOF
$(px "$position_png" "$position_left" "$position_y")
EOF
    read -r _ position_rest _ <<EOF
$(px "$position_png" "$position_right" "$position_y")
EOF
    if [ "$1" = end ]; then
        position_swap="$position_seen"
        position_seen="$position_rest"
        position_rest="$position_swap"
    fi
    [ "$position_seen" -ge $((position_rest + 40)) ] ||
        fail G-SCROLL-POSITION "the bar's $1 is not drawn in view (level $position_seen against $position_rest)"
}
position_bar_shows start '.focused == 0 and .start == 0 and .end < 1000'
strip_swipe begin 0 0 40000
strip_swipe update -150 0 40010
cstate ".strip_swipe and .strip_offset > 100 and .strip_view == .strip_offset and .focused == $swipe_first and .active_workspace == $swipe_ws" "view follows three fingers" ||
    fail G-SCROLL-SWIPE "a three-finger left swipe did not move the strip view with the fingers"
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-swipe-held.json"
strip_swipe update -150 0 40020
strip_swipe end 0 0 40020
cstate "(.strip_swipe | not) and .focused != $swipe_first and .strip_offset > 0 and (.windows | length) == $swipe_count and .active_workspace == $swipe_ws" "flick snapped and focused" ||
    fail G-SCROLL-SWIPE "a three-finger flick did not snap the strip and move focus"
strip_whole "swipe-focused column whole" || fail G-SCROLL-SWIPE "the swipe-focused column is not whole"
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-swipe-snapped.json"
full_column="$(jq '.focused' "$ARTIFACTS/scroll-swipe-snapped.json")"
for _ in 1 2 3 4 5; do xdotool key super+Right; sleep 0.2; done
position_bar_shows end '.focused == .columns - 1 and .start > 0 and .end == 1000'
# From the strip's end, focus $full_column again for the gates below.
full_column_from_end() {
    for _ in 1 2 3 4 5; do
        snapshot_state "$CSTATE" "$ARTIFACTS/scroll-position-restore.json"
        [ "$(jq .focused "$ARTIFACTS/scroll-position-restore.json")" != "$full_column" ] || break
        xdotool key super+Left
        sleep 0.5
    done
    cstate ".focused == $full_column" "focus back on column $full_column"
}
full_column_from_end ||
    fail G-SCROLL-POSITION "focus did not return to column $full_column"
pass G-SCROLL-POSITION "the top bar's workspace indicator names the workspace and the focused column of a multi-column strip, draws the part in view in its row, and follows both from one end to the other"
# The wheel over the top bar (#2010, PaperWM): down focuses a column to the
# right and up one to the left, with no key held. As in G-SCROLL-WHEEL one
# nested click may be several detents, so this checks the direction in strip
# coordinates, from the first column; one column per step is a unit test. The
# pointer goes to the empty panel just past the position bar.
for _ in 1 2 3 4 5; do xdotool key super+Left; sleep 0.2; done
cstate ".focused == $swipe_first and .strip_offset == 0" "strip at its start for the panel wheel" ||
    fail G-SCROLL-PANEL-WHEEL "the strip is not at its start before the wheel"
panel_wheel_abs="$(jq '.focused_rect[0] + .strip_offset' "$CSTATE")"
xdotool mousemove --window "$WID" $((position_right + 40)) 16
sleep 0.3
xdotool click 5
cstate ".focused != $swipe_first and (.windows | length) == $swipe_count and .active_workspace == $swipe_ws and (.focused_rect[0] + .strip_offset) > $panel_wheel_abs" "wheel down over the top bar" ||
    fail G-SCROLL-PANEL-WHEEL "a wheel down over the top bar did not focus a column to the right (focus was $swipe_first at $panel_wheel_abs, now $(jq -c '[.focused, .focused_rect[0], .strip_offset]' "$CSTATE"))"
strip_whole "panel wheel column whole" || fail G-SCROLL-PANEL-WHEEL "the view did not follow the wheel to the right"
# Any further detent of that click has arrived by now.
sleep 0.5
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-panel-wheel-down.json"
panel_wheel_right="$(jq .focused "$ARTIFACTS/scroll-panel-wheel-down.json")"
panel_wheel_abs="$(jq '.focused_rect[0] + .strip_offset' "$ARTIFACTS/scroll-panel-wheel-down.json")"
xdotool click 4
cstate ".focused != $panel_wheel_right and (.windows | length) == $swipe_count and .active_workspace == $swipe_ws and (.focused_rect[0] + .strip_offset) < $panel_wheel_abs" "wheel up over the top bar" ||
    fail G-SCROLL-PANEL-WHEEL "a wheel up over the top bar did not focus a column to the left (focus was $panel_wheel_right at $panel_wheel_abs, now $(jq -c '[.focused, .focused_rect[0], .strip_offset]' "$CSTATE"))"
strip_whole "panel wheel column whole after up" || fail G-SCROLL-PANEL-WHEEL "the view did not follow the wheel to the left"
xdotool mousemove --window "$WID" $((WIDTH - 10)) 400
for _ in 1 2 3 4 5; do xdotool key super+Right; sleep 0.2; done
full_column_from_end ||
    fail G-SCROLL-PANEL-WHEEL "focus did not return to column $full_column"
pass G-SCROLL-PANEL-WHEEL "a wheel over the top bar focuses a column to the right (down, $swipe_first to $panel_wheel_right) and one to the left (up), and the view follows"
# The workspace indicator is a scrollbar for the strip: dragging its thumb
# moves the view with the pointer and leaves focus alone, letting go settles on
# a column and focuses one shown there, and Escape during a drag gives the view
# back. The thumb is in the first row, at the strip's start.
for _ in 1 2 3 4 5; do xdotool key super+Left; sleep 0.2; done
position_bar_shows start '.focused == 0 and .start == 0 and .end < 1000'
thumb_x="$(jq -r --argjson left "$position_left" '.strip_view_position | $left - 4 + ((.start + .end) / 2000 * 40 | floor)' "$ARTIFACTS/scroll-position-start.json")"
scrollbar_drag() {
    xdotool mousemove --window "$WID" "$thumb_x" "$position_y"
    sleep 0.3
    xdotool mousedown 1
    sleep 0.3
    for step in 4 8 12 16; do
        xdotool mousemove --window "$WID" $((thumb_x + step)) "$position_y"
        sleep 0.15
    done
}
scrollbar_drag
cstate ".strip_offset > 0 and .focused == $swipe_first and .strip_view == .strip_offset" "the view follows the dragged thumb" ||
    fail G-SCROLL-STRIP-SCROLLBAR "dragging the thumb did not move the view with the pointer: $(jq -c '[.focused, .strip_offset, .strip_view]' "$CSTATE")"
xdotool key Escape
sleep 0.5
xdotool mouseup 1
cstate ".strip_offset == 0 and .focused == $swipe_first" "escape gives the view back" ||
    fail G-SCROLL-STRIP-SCROLLBAR "Escape during the drag did not give the view back: $(jq -c '[.focused, .strip_offset]' "$CSTATE")"
scrollbar_drag
xdotool mouseup 1
cstate ".focused != $swipe_first and .strip_offset > 0 and (.strip_view == .strip_offset)" "letting go settles on a column" ||
    fail G-SCROLL-STRIP-SCROLLBAR "letting go of the thumb did not focus a column: $(jq -c '[.focused, .strip_offset]' "$CSTATE")"
strip_whole "scrollbar-focused column whole" || fail G-SCROLL-STRIP-SCROLLBAR "the column the thumb settled on is not whole"
xdotool mousemove --window "$WID" $((position_left + 1)) "$position_y"
sleep 0.2
xdotool click 1
cstate ".focused == $swipe_first and .strip_offset == 0" "a click on the track jumps there" ||
    fail G-SCROLL-STRIP-SCROLLBAR "a click on the track's start did not bring the view back: $(jq -c '[.focused, .strip_offset]' "$CSTATE")"
xdotool mousemove --window "$WID" $((WIDTH - 10)) 400
pass G-SCROLL-STRIP-SCROLLBAR "dragging the workspace indicator's thumb scrolls the view with the pointer, Escape gives it back, letting go focuses the column it settles on, and a click on the track jumps there"
# PaperWM's minimap (#2010): while Super is held in a strip navigation a pill
# under the top bar shows the strip's columns. A failure lets Super go first.
minimap_fail() {
    snapshot_state "$CSTATE" "$ARTIFACTS/scroll-minimap-fail.json" || true
    scrot -o "$ARTIFACTS/24l-scroll-minimap-fail.png" >/dev/null || true
    xdotool keyup super || true
    fail G-SCROLL-MINIMAP "$1"
}
# From the first column, one step right with Super still down.
minimap_open() {
    for _ in 1 2 3 4 5; do xdotool key super+Left; sleep 0.2; done
    cstate ".focused == $swipe_first and .strip_offset == 0 and .strip_minimap == null and (.layers | any(.namespace == \"tuna-strip-minimap\") | not)" "strip at its start without a minimap" ||
        minimap_fail "the strip is not at its start, or a minimap shows, before Super is held"
    xdotool keydown super key Right
    cstate ".strip_minimap != null and .strip_minimap.view.focused == 1 and (.strip_minimap.columns | length) == .strip_minimap.view.columns and .focused == $swipe_first" "minimap with the second column selected" ||
        minimap_fail "the compositor reports no minimap with the second column selected while Super is held: $(jq -c '[.focused, .strip_minimap]' "$CSTATE")"
}
minimap_gone='.strip_minimap == null and (.overview_open | not) and (.layers | any(.namespace == "tuna-strip-minimap") | not)'
# Whether screenshot $1 shows the pill of snapshot $2: its background in the
# padding, and the selected column brighter than it and unlike the first one.
minimap_drawn() {
    read -r minimap_pad_x minimap_first_x minimap_selected_x minimap_y <<EOF
$(jq -r '.strip_minimap as $map | (.layers[] | select(.namespace == "tuna-strip-minimap") | .rect) as $rect |
    def middle: $rect[0] + 13 + (.start + .end) / 2 * ($rect[2] - 26) / 1000 | floor;
    "\($rect[0] + 7) \($map.columns[0] | middle) \($map.columns[1] | middle) \($rect[1] + $rect[3] / 2 | floor)"' "$2")
EOF
    # The columns are read near their top, over the icons in their middle.
    minimap_top="$(jq '[.layers[] | select(.namespace == "tuna-strip-minimap")][0].rect[1] + 13 + 6 + 3' "$2")"
    minimap_pad="$(px "$1" "$minimap_pad_x" "$minimap_y")"
    minimap_first="$(px "$1" "$minimap_first_x" "$minimap_top")"
    minimap_selected="$(px "$1" "$minimap_selected_x" "$minimap_top")"
    echo "$minimap_pad $minimap_first $minimap_selected" | awk '
        function abs(v) { return v < 0 ? -v : v }
        function apart(a, b) { return abs($a - $b) + abs($(a + 1) - $(b + 1)) + abs($(a + 2) - $(b + 2)) }
        { exit !(NF == 9 && abs($1 - 46) <= 6 && abs($2 - 46) <= 6 && abs($3 - 51) <= 6 &&
                 apart(1, 4) >= 40 && apart(4, 7) >= 60) }'
}
minimap_open
a11y_until "$ARTIFACTS/a11y-scroll-minimap.json" \
    'any(.[]; .showing and (.name | startswith("Strip minimap: Column 2 of ")) and .bounds[2] > 0 and .bounds[3] > 0)' ||
    minimap_fail "the accessibility tree has no strip minimap on the second column"
cstate '.layers | any(.namespace == "tuna-strip-minimap" and .rect[2] > 26 and .rect[3] > 26)' "minimap layer" ||
    minimap_fail "the minimap has no layer on screen"
minimap_seen=
for _ in 1 2 3 4 5 6 7 8 9 10; do
    snapshot_state "$CSTATE" "$ARTIFACTS/scroll-minimap.json"
    scrot -o "$ARTIFACTS/24l-scroll-minimap.png" >/dev/null
    if minimap_drawn "$ARTIFACTS/24l-scroll-minimap.png" "$ARTIFACTS/scroll-minimap.json"; then
        minimap_seen=1
        break
    fi
    sleep 0.3
done
[ -n "$minimap_seen" ] ||
    minimap_fail "the minimap is not drawn (padding $minimap_pad, first column $minimap_first, selected column $minimap_selected)"
minimap_windows="$(jq -c '.strip_minimap.columns[1].windows' "$ARTIFACTS/scroll-minimap.json")"
xdotool keyup super
cstate "$minimap_gone and (.focused as \$focused | $minimap_windows | index(\$focused) != null)" "minimap gone and the selected column focused" ||
    minimap_fail "Super's release did not hide the minimap and focus the selected column ($minimap_windows)"
minimap_open
cstate '.layers | any(.namespace == "tuna-strip-minimap")' "minimap layer before Escape" ||
    minimap_fail "the minimap has no layer on screen the second time"
xdotool key Escape
cstate "$minimap_gone and .focused == $swipe_first and .strip_offset == 0" "minimap gone after Escape" ||
    minimap_fail "Escape did not hide the minimap and keep the first column"
xdotool keyup super
cstate "$minimap_gone and .focused == $swipe_first" "first column focused after Escape" ||
    minimap_fail "focus is not on the first column after Escape and Super's release"
for _ in 1 2 3 4 5; do xdotool key super+Right; sleep 0.2; done
full_column_from_end ||
    minimap_fail "focus did not return to column $full_column"
pass G-SCROLL-MINIMAP "while Super is held after a step along the strip, a minimap under the top bar shows the columns with the selected one highlighted; Super's release hides it and focuses that column, Escape hides it and keeps the first"
# Workspaces are stacked vertically, niri's 300 units apart: 150 units hold
# the slide half way. The rest of the travel then carries it over.
swipe_half_way='((.position - .from_slot - 0.5) | . < 0.001 and . > -0.001)'
# A column on the workspace below too, so that both have a focus mark.
marks_order="$(column_order)"
xdotool key super+ctrl+Page_Down
cstate ".focused == $full_column and .active_workspace != $swipe_ws" "a column moved below" ||
    fail G-SCROLL-SWIPE "Super+Ctrl+Page_Down did not move the focused column to the next workspace"
xdotool key ctrl+alt+Left
cstate ".active_workspace == $swipe_ws and .focused != null and .workspace_slide.in_flight == null" "back above the moved column" ||
    fail G-SCROLL-SWIPE "the workspace above the moved column was not restored"
marks_upper="$(jq .focused "$CSTATE")"
cstate '(.focus_marks | length) == 1 and .focus_marks[0].window == .focused' "one focus mark at rest" ||
    fail G-SCROLL-SWIPE "at rest there is not one focus mark: $(jq -c .focus_marks "$CSTATE")"
strip_swipe begin 0 0 41000
strip_swipe update 0 -150 41010
cstate ".workspace_slide.in_flight | .following and .axis == \"vertical\" and .target_dx == 0 and .target_dy != 0 and $swipe_half_way" "three fingers half way up" ||
    fail G-SCROLL-SWIPE "150 units up did not hold the vertical slide half way: $(jq -c '.workspace_slide.in_flight' "$CSTATE")"
cstate '.focus_indicator == "paperwm" and .selection_rect[1] < .focused_rect[1] - 100 and .selection_rect[0] == .focused_rect[0]' "selection slides with its workspace" ||
    fail G-SCROLL-SWIPE "the PaperWM selection stayed behind the sliding workspace: $(jq -c '{selection_rect, focused_rect}' "$CSTATE")"
cstate "(.focus_marks | map(.window) | sort) == ([$marks_upper, $full_column] | sort) and (.focus_marks | map(.rect[1]) | max - min) > 100" "both workspaces marked half way" ||
    fail G-SCROLL-SWIPE "half way, the two workspaces' focus marks are not both drawn: $(jq -c .focus_marks "$CSTATE")"
strip_swipe update 0 -90 41020
strip_swipe end 0 0 41600
cstate ".active_workspace != $swipe_ws and .session_mode == \"scroll\" and (.overview_open | not)" "three fingers up" ||
    fail G-SCROLL-SWIPE "a three-finger up swipe did not switch workspace in scroll mode"
strip_swipe begin 0 0 42000
strip_swipe update 0 240 42010
strip_swipe end 0 0 42600
cstate ".active_workspace == $swipe_ws and (.overview_open | not)" "three fingers down" ||
    fail G-SCROLL-SWIPE "a three-finger down swipe did not return to the workspace"
# Bring the column below back to its place.
xdotool key ctrl+alt+Right
cstate ".focused == $full_column and .active_workspace != $swipe_ws and .workspace_slide.in_flight == null" "on the moved column" ||
    fail G-SCROLL-SWIPE "the moved column's workspace was not reached"
xdotool key super+ctrl+Page_Up
cstate ".focused == $full_column and .active_workspace == $swipe_ws" "moved column back" ||
    fail G-SCROLL-SWIPE "Super+Ctrl+Page_Up did not bring the column back"
xdotool key super+ctrl+Home
cstate ".focused == $full_column and ${COLUMN_ORDER}[0] == $full_column" "returned column first" ||
    fail G-SCROLL-SWIPE "the returned column did not move to the first place"
restore_columns "$marks_order" ||
    fail G-SCROLL-SWIPE "the columns did not return to $marks_order (now $(column_order))"
for _ in 1 2 3 4 5; do xdotool key super+Right; sleep 0.2; done
full_column_from_end ||
    fail G-SCROLL-SWIPE "focus did not return to column $full_column"
# Four fingers keep GNOME's overview gesture.
printf '{"phase":"begin","fingers":4,"time":43000,"sequence":%s}\n' "$((strip_swipe_sequence + 1))" >"$TUNA_PROOF_SWIPE_INPUT.tmp"
strip_swipe_sequence=$((strip_swipe_sequence + 1))
mv "$TUNA_PROOF_SWIPE_INPUT.tmp" "$TUNA_PROOF_SWIPE_INPUT"
cstate ".proof_swipe_sequence == $strip_swipe_sequence" "four-finger begin" 5 || fail G-SCROLL-SWIPE "four-finger begin not read"
strip_swipe update 0 -400 43010
strip_swipe end 0 0 43600
cstate '.overview_open and .session_mode == "scroll"' "four fingers up" ||
    fail G-SCROLL-SWIPE "a four-finger up swipe did not open the overview in scroll mode"
xdotool key Escape
cstate '.overview_open == false' "overview closed after four fingers" || fail G-SCROLL-SWIPE "overview did not close"
pass G-SCROLL-SWIPE "scroll mode's three-finger swipe moves the strip with niri's snapping and switches workspaces vertically, 300 units each, the selection sliding with its workspace and the other workspace's focus mark sliding in beside it; four fingers open the overview"
# Vertical workspace swipe release on workspace-switch-animation (#3540):
# with 'spring', the release runs on the spring at the finger velocity
# rather than GNOME's 100-400 ms ease; 'easing' keeps GNOME's release.
cstate ".focused == $full_column and .workspace_slide.in_flight == null" "ready for vertical swipe spring check" ||
    fail G-SCROLL-SWIPE-SPRING "session did not settle before checking vertical swipe spring"
# The default is a spring too: pass through 'off' so the wait below sees the
# stiffness-500 value and not the default.
tuna_gsettings_set org.tuna.shell.strip workspace-switch-animation 'off'
cstate '.workspace_slide.switch_animation == "off"' "compositor applied off switch animation" 10 ||
    fail G-SCROLL-SWIPE-SPRING "the compositor did not follow workspace-switch-animation off"
tuna_gsettings_set org.tuna.shell.strip workspace-switch-animation 'spring damping-ratio=1.0 stiffness=500 epsilon=0.0001'
cstate '.workspace_slide.switch_animation == "spring"' "compositor applied spring switch animation" 10 ||
    fail G-SCROLL-SWIPE-SPRING "the compositor did not follow workspace-switch-animation spring"
spring_history="$(jq -c '.workspace_slide.history' "$CSTATE")"
strip_swipe begin 0 0 43700
strip_swipe update 0 -150 43710
strip_swipe update 0 -90 43730
strip_swipe end 0 0 43730
cstate ".active_workspace != $swipe_ws and .workspace_slide.in_flight == null and .workspace_slide.history != $spring_history" "vertical swipe spring settled" ||
    fail G-SCROLL-SWIPE-SPRING "the vertical swipe did not settle under spring: $(jq -c '.workspace_slide' "$CSTATE")"
jq -e ".workspace_slide.history[-1] | .gesture and .motion == \"slide\" and .to != $swipe_ws and .velocity == 12 and .duration_ms == 516" "$CSTATE" >/dev/null ||
    fail G-SCROLL-SWIPE-SPRING "vertical swipe under spring did not release with spring settle time 516 ms (got $(jq -c '.workspace_slide.history[-1]' "$CSTATE"))"
tuna_gsettings_set org.tuna.shell.strip workspace-switch-animation 'easing'
cstate '.workspace_slide.switch_animation == "easing"' "compositor applied easing switch animation" 10 ||
    fail G-SCROLL-SWIPE-SPRING "the compositor did not follow workspace-switch-animation easing"
easing_history="$(jq -c '.workspace_slide.history' "$CSTATE")"
strip_swipe begin 0 0 43800
strip_swipe update 0 150 43810
strip_swipe update 0 90 43830
strip_swipe end 0 0 43830
cstate ".active_workspace == $swipe_ws and .workspace_slide.in_flight == null and .workspace_slide.history != $easing_history" "vertical swipe easing settled" ||
    fail G-SCROLL-SWIPE-SPRING "the vertical swipe did not settle back under easing: $(jq -c '.workspace_slide' "$CSTATE")"
jq -e ".workspace_slide.history[-1] | .gesture and .motion == \"slide\" and .to == $swipe_ws and .velocity == -12 and .duration_ms == 100" "$CSTATE" >/dev/null ||
    fail G-SCROLL-SWIPE-SPRING "vertical swipe under easing did not keep GNOME's 100 ms release (got $(jq -c '.workspace_slide.history[-1]' "$CSTATE"))"
tuna_gsettings_reset org.tuna.shell.strip workspace-switch-animation
cstate '.workspace_slide.switch_animation == "spring"' "the default switch animation is a spring" 10 ||
    fail G-SCROLL-SWIPE-SPRING "workspace-switch-animation does not default to a spring"
pass G-SCROLL-SWIPE-SPRING "vertical three-finger swipe releases on the workspace-switch-animation spring from finger velocity (516 ms at stiffness 500), keeps GNOME's 100 ms release under easing, and the key defaults to a spring"
# strip-swipe-fingers (#2028): the sideways swipe that scrolls the strip.
# With any other count, or 'disabled', the swipe moves nothing: workspaces
# are stacked vertically in scroll mode, so no sideways swipe slides them.
strip_fingers_start() {
    tuna_gsettings_set org.tuna.shell.strip strip-swipe-fingers "$1"
    cstate ".strip_swipe_fingers == $2" "strip-swipe-fingers $1" 10 ||
        fail G-SCROLL-SWIPE-FINGERS "the compositor did not follow strip-swipe-fingers $1"
    for _ in 1 2 3 4 5; do xdotool key super+Left; sleep 0.2; done
    cstate ".focused == $swipe_first and .strip_offset == 0 and .strip_view == 0" "strip at its start for $1" ||
        fail G-SCROLL-SWIPE-FINGERS "the strip is not at its start before the $1 swipes"
}
# strip_fingers_still SETTING FINGERS TIME: the swipe leaves the strip alone.
strip_fingers_still() {
    strip_swipe begin 0 0 "$3" "$2"
    strip_swipe update -200 0 "$(($3 + 10))"
    cstate ".workspace_slide.in_flight == null" "$2 fingers slide no workspace with $1" ||
        fail G-SCROLL-SWIPE-FINGERS "200 units sideways with $2 fingers slid workspaces with strip-swipe-fingers $1: $(jq -c '.workspace_slide.in_flight' "$CSTATE")"
    cstate ".touchpad_swipe.active and .touchpad_swipe.fingers == $2 and .touchpad_swipe.orientation == \"horizontal\" and (.strip_swipe | not) and .strip_offset == 0 and .strip_view == 0" "$2 fingers leave the strip with $1" ||
        fail G-SCROLL-SWIPE-FINGERS "a $2-finger sideways swipe scrolled the strip with strip-swipe-fingers $1"
    strip_swipe update 50 0 "$(($3 + 20))"
    strip_swipe end 0 0 "$(($3 + 600))"
    cstate ".workspace_slide.in_flight == null and (.touchpad_swipe.active | not) and .strip_offset == 0 and .focused == $swipe_first and .active_workspace == $swipe_ws" "$2 fingers lifted with $1" ||
        fail G-SCROLL-SWIPE-FINGERS "a $2-finger sideways swipe moved the strip or focus with strip-swipe-fingers $1"
}
cstate ".focused == $full_column" "focus back before the finger settings" ||
    fail G-SCROLL-SWIPE-FINGERS "focus did not return to column $full_column after the overview closed"
strip_fingers_start four 4
strip_fingers_still four 3 44000
strip_swipe begin 0 0 45000 4
strip_swipe update -150 0 45010
cstate ".strip_swipe and .touchpad_swipe.fingers == 4 and .strip_offset > 100 and .strip_view == .strip_offset and .active_workspace == $swipe_ws" "view follows four fingers" ||
    fail G-SCROLL-SWIPE-FINGERS "a four-finger left swipe did not scroll the strip with strip-swipe-fingers four"
strip_swipe end 0 0 45600
strip_fingers_start disabled null
strip_fingers_still disabled 3 46000
strip_fingers_still disabled 4 47000
# Back to the default, whose flick lands on the same column as before.
tuna_gsettings_reset org.tuna.shell.strip strip-swipe-fingers
cstate '.strip_swipe_fingers == 3' "strip-swipe-fingers default" 10 ||
    fail G-SCROLL-SWIPE-FINGERS "the compositor did not follow the strip-swipe-fingers reset"
# By default a four-finger sideways swipe moves nothing, as in niri.
strip_fingers_still default 4 47300
strip_swipe begin 0 0 48000
strip_swipe update -150 0 48010
strip_swipe update -150 0 48020
strip_swipe end 0 0 48020
cstate "(.strip_swipe | not) and .focused == $full_column and .strip_offset > 0" "default flick" ||
    fail G-SCROLL-SWIPE-FINGERS "three fingers did not scroll the strip after strip-swipe-fingers was reset"
strip_whole "column whole after the finger settings" || fail G-SCROLL-SWIPE-FINGERS "the swipe-focused column is not whole"
pass G-SCROLL-SWIPE-FINGERS "strip-swipe-fingers four scrolls the strip with four fingers and not three, disabled with neither, live; the default is three; the other sideways swipes move nothing"
# strip-swipe-sensitivity and strip-swipe-friction (#2028). The first
# column takes the full width meanwhile, so it alone is whole at the
# strip's start, and the strip is long enough for the longest held swipe.
strip_tuning_set() {
    tuna_gsettings_set org.tuna.shell.strip "strip-swipe-$1" "$2"
    cstate ".strip_swipe_$1 == $2" "strip-swipe-$1 $2" 10 ||
        fail G-SCROLL-SWIPE-TUNING "the compositor did not follow strip-swipe-$1 $2"
}
strip_tuning_start() {
    for _ in 1 2 3 4 5; do xdotool key super+Left; sleep 0.2; done
    cstate ".focused == $swipe_first and .strip_offset == 0 and .strip_view == 0" "strip at its start for $1" ||
        fail G-SCROLL-SWIPE-TUNING "the strip is not at its start before $1"
}
# strip_tuning_held SENSITIVITY TIME: 150 units held move the view by the
# sensitivity's multiple of an eighth of the work area.
strip_tuning_held() {
    strip_tuning_set sensitivity "$1"
    strip_tuning_start "the held swipe at sensitivity $1"
    strip_swipe begin 0 0 "$2"
    strip_swipe update -150 0 "$(($2 + 10))"
    cstate ".strip_swipe and .strip_view == .strip_offset and ((.strip_offset - $WIDTH / 8 * $1) | fabs) < 1" "held travel at sensitivity $1" ||
        fail G-SCROLL-SWIPE-TUNING "150 units at sensitivity $1 did not move the strip $1 eighths of the work area"
    strip_swipe end 0 0 "$(($2 + 600))"
}
# strip_tuning_flick FRICTION TIME: 60 units in 20 ms. The gesture's clock
# starts at the first update, so a single one would lift with no velocity.
strip_tuning_flick() {
    strip_tuning_set friction "$1"
    strip_tuning_start "the flick at friction $1"
    strip_swipe begin 0 0 "$2"
    strip_swipe update -30 0 "$(($2 + 10))"
    strip_swipe update -30 0 "$(($2 + 30))"
    strip_swipe end 0 0 "$(($2 + 30))"
}
cstate '.strip_swipe_sensitivity == 1 and .strip_swipe_friction == 1' "default swipe tuning" ||
    fail G-SCROLL-SWIPE-TUNING "the strip swipe multipliers are not 1 by default"
strip_tuning_start "widening the first column"
tuning_width="$(jq '.focused_rect[2]' "$CSTATE")"
xdotool key super+f
cstate ".focused == $swipe_first and .focused_rect[2] == $((WIDTH - 32))" "first column full width" ||
    fail G-SCROLL-SWIPE-TUNING "Super+F did not give the first column the full width"
strip_tuning_held 1.0 49000
strip_tuning_held 2.0 50000
strip_tuning_set sensitivity 1.0
strip_tuning_flick 1.0 51000
cstate "(.strip_swipe | not) and .focused != $swipe_first and .strip_offset > 0" "flick at default friction" ||
    fail G-SCROLL-SWIPE-TUNING "a flick at the default friction did not leave the first column"
strip_tuning_flick 10.0 52000
cstate "(.strip_swipe | not) and .focused == $swipe_first and .strip_offset == 0 and .strip_view == 0" "flick at high friction" ||
    fail G-SCROLL-SWIPE-TUNING "a flick at friction 10 did not settle back on the first column"
xdotool key super+f
cstate ".focused == $swipe_first and .focused_rect[2] == $tuning_width" "first column width back" ||
    fail G-SCROLL-SWIPE-TUNING "a second Super+F did not give the first column its width back"
# Both defaults again, whose flick lands on the same column as before.
tuna_gsettings_reset org.tuna.shell.strip strip-swipe-sensitivity
tuna_gsettings_reset org.tuna.shell.strip strip-swipe-friction
cstate '.strip_swipe_sensitivity == 1 and .strip_swipe_friction == 1' "swipe tuning reset" 10 ||
    fail G-SCROLL-SWIPE-TUNING "the compositor did not follow the swipe tuning reset"
strip_tuning_start "the default flick"
strip_swipe begin 0 0 53000
strip_swipe update -150 0 53010
strip_swipe update -150 0 53020
strip_swipe end 0 0 53020
cstate "(.strip_swipe | not) and .focused == $full_column and .strip_offset > 0" "default flick after the tuning" ||
    fail G-SCROLL-SWIPE-TUNING "the default flick did not return to column $full_column"
strip_whole "column whole after the swipe tuning" || fail G-SCROLL-SWIPE-TUNING "the swipe-focused column is not whole"
pass G-SCROLL-SWIPE-TUNING "live, strip-swipe-sensitivity 2 moves a held strip twice as far and strip-swipe-friction 10 settles a flick back on the first column; both default to 1"
# workspace-swipe-fingers (#2028): the up or down swipe that switches
# workspaces. With any other count, or 'disabled', GNOME's tracker takes
# the swipe and moves the overview.
workspace_fingers_set() {
    tuna_gsettings_set org.tuna.shell.strip workspace-swipe-fingers "$1"
    cstate ".workspace_swipe_fingers == $2" "workspace-swipe-fingers $1" 10 ||
        fail G-SCROLL-WORKSPACE-SWIPE-FINGERS "the compositor did not follow workspace-swipe-fingers $1"
}
# workspace_fingers_switch SETTING FINGERS TIME: up leaves the workspace
# and down, 800 ms later, returns to it.
workspace_fingers_switch() {
    strip_swipe begin 0 0 "$3" "$2"
    strip_swipe update 0 -240 "$(($3 + 10))"
    strip_swipe end 0 0 "$(($3 + 600))"
    cstate "(.touchpad_swipe.active | not) and .active_workspace != $swipe_ws and .session_mode == \"scroll\" and (.overview_open | not)" "$2 fingers up with $1" ||
        fail G-SCROLL-WORKSPACE-SWIPE-FINGERS "a $2-finger up swipe did not switch workspace with workspace-swipe-fingers $1"
    strip_swipe begin 0 0 "$(($3 + 800))" "$2"
    strip_swipe update 0 240 "$(($3 + 810))"
    strip_swipe end 0 0 "$(($3 + 1400))"
    cstate "(.touchpad_swipe.active | not) and .active_workspace == $swipe_ws and .focused == $full_column and (.overview_open | not)" "$2 fingers down with $1" ||
        fail G-SCROLL-WORKSPACE-SWIPE-FINGERS "a $2-finger down swipe did not return to the workspace with workspace-swipe-fingers $1"
}
# workspace_fingers_overview SETTING FINGERS TIME: up opens the overview on
# the same workspace. Closing it gives focus back asynchronously.
workspace_fingers_overview() {
    strip_swipe begin 0 0 "$3" "$2"
    strip_swipe update 0 -400 "$(($3 + 10))"
    strip_swipe end 0 0 "$(($3 + 600))"
    cstate "(.touchpad_swipe.active | not) and .overview_open and .active_workspace == $swipe_ws and .session_mode == \"scroll\"" "$2 fingers open the overview with $1" ||
        fail G-SCROLL-WORKSPACE-SWIPE-FINGERS "a $2-finger up swipe did not open the overview on the same workspace with workspace-swipe-fingers $1"
    xdotool key Escape
    cstate '.overview_open == false' "overview closed after $2 fingers with $1" ||
        fail G-SCROLL-WORKSPACE-SWIPE-FINGERS "the overview did not close after $2 fingers with workspace-swipe-fingers $1"
    cstate ".focused == $full_column and .active_workspace == $swipe_ws" "focus back after $2 fingers with $1" ||
        fail G-SCROLL-WORKSPACE-SWIPE-FINGERS "focus did not return to column $full_column after the overview closed"
}
cstate '.workspace_swipe_fingers == 3' "default workspace-swipe-fingers" ||
    fail G-SCROLL-WORKSPACE-SWIPE-FINGERS "workspaces do not switch with three fingers by default"
workspace_fingers_set four 4
workspace_fingers_switch four 4 54000
workspace_fingers_overview four 3 55600
workspace_fingers_set disabled null
workspace_fingers_overview disabled 3 56400
workspace_fingers_overview disabled 4 57200
tuna_gsettings_reset org.tuna.shell.strip workspace-swipe-fingers
cstate '.workspace_swipe_fingers == 3' "workspace-swipe-fingers reset" 10 ||
    fail G-SCROLL-WORKSPACE-SWIPE-FINGERS "the compositor did not follow the workspace-swipe-fingers reset"
workspace_fingers_switch three 3 58000
pass G-SCROLL-WORKSPACE-SWIPE-FINGERS "workspace-swipe-fingers four switches workspaces with four fingers and leaves three to the overview, disabled leaves both to it, live; the default is three"
# niri's Mod+F maximize-column and Mod+C center-column (#1648). Closing
# the overview gives focus back asynchronously ("overview focus
# restored"), so wait for the column the swipe snapped to before reading
# the width Super+F must give back.
cstate ".focused == $full_column and .focused_rect != null" "focus back after the overview" ||
    fail G-SCROLL-FULL-CENTER "focus did not return to column $full_column after the overview closed"
full_before="$(jq '.focused_rect[2]' "$CSTATE")"
xdotool key super+f
cstate ".focused_rect[2] == $((WIDTH - 32)) and .focused_rect[0] == 16" "Super+F full width" ||
    fail G-SCROLL-FULL-CENTER "Super+F did not give the column the full work-area width"
xdotool key super+f
cstate ".focused_rect[2] == $full_before" "Super+F width back" ||
    fail G-SCROLL-FULL-CENTER "a second Super+F did not give the column its width back"
xdotool key super+c
strip_whole "Super+C column whole" || fail G-SCROLL-FULL-CENTER "Super+C left the column partly hidden"
cstate "((.focused_rect[0] + .focused_rect[2] / 2 - $((WIDTH / 2))) | fabs) <= 1 or .strip_offset == 0 or .focused_rect[0] + .focused_rect[2] == $((WIDTH - 16))" "Super+C centered" ||
    fail G-SCROLL-FULL-CENTER "Super+C did not center the column within the strip's ends"
pass G-SCROLL-FULL-CENTER "Super+F toggles the focused column's full width and Super+C centers it, as niri's Mod+F and Mod+C"
cstate '.strip_animating == false' "strip at rest after Super+C" 10 ||
    fail G-SCROLL-KEYBINDINGS "the strip did not come to rest after Super+C"
full_offset="$(jq .strip_offset "$CSTATE")"
# Scroll mode's shortcuts are settings (#2002): the full width moves to
# Super+Y and off Super+F, a cleared key leaves it no chord, and a reset
# brings Super+F back.
tuna_gsettings_set org.tuna.shell.strip.keybindings toggle-full-width "['<Super>y']"
cstate '.strip_keybindings_changed == {"toggle-full-width": ["<Super>y"]}' "rebound strip key" 10 ||
    fail G-SCROLL-KEYBINDINGS "the compositor did not follow toggle-full-width"
xdotool key super+f
sleep 1
cstate ".focused_rect[2] == $full_before" "Super+F unbound" ||
    fail G-SCROLL-KEYBINDINGS "Super+F still changed the width after its action moved to Super+Y"
xdotool key super+y
cstate ".focused_rect[2] == $((WIDTH - 32))" "Super+Y full width" ||
    fail G-SCROLL-KEYBINDINGS "the rebound Super+Y did not give the column the full width"
xdotool key super+y
cstate ".focused_rect[2] == $full_before" "Super+Y width back" ||
    fail G-SCROLL-KEYBINDINGS "a second Super+Y did not give the column its width back"
tuna_gsettings_set org.tuna.shell.strip.keybindings toggle-full-width "[]"
cstate '.strip_keybindings_changed == {"toggle-full-width": []}' "cleared strip key" 10 ||
    fail G-SCROLL-KEYBINDINGS "the compositor did not follow the cleared toggle-full-width"
xdotool key super+y
sleep 1
cstate ".focused_rect[2] == $full_before" "Super+Y unbound" ||
    fail G-SCROLL-KEYBINDINGS "Super+Y still changed the width after toggle-full-width was cleared"
tuna_gsettings_reset org.tuna.shell.strip.keybindings toggle-full-width
cstate '.strip_keybindings_changed == {}' "strip keys reset" 10 ||
    fail G-SCROLL-KEYBINDINGS "the compositor did not follow the reset of toggle-full-width"
xdotool key super+f
cstate ".focused_rect[2] == $((WIDTH - 32))" "Super+F full width again" ||
    fail G-SCROLL-KEYBINDINGS "Super+F did not work again after the reset"
xdotool key super+f
cstate ".focused_rect[2] == $full_before" "Super+F width back again" ||
    fail G-SCROLL-KEYBINDINGS "Super+F did not give the column its width back after the reset"
# An action without a default chord works once it has one: PaperWM's
# switch-second, pressed on the first column. Then back to the gate's own.
tuna_gsettings_set org.tuna.shell.strip.keybindings focus-column-second "['<Super>y']"
cstate '.strip_keybindings_changed == {"focus-column-second": ["<Super>y"]}' "bound focus-column-second" 10 ||
    fail G-SCROLL-KEYBINDINGS "the compositor did not follow focus-column-second"
xdotool key super+Home
cstate "($COLUMN_ORDER | length) >= 2 and .focused == ${COLUMN_ORDER}[0]" "first column focused before Super+Y" ||
    fail G-SCROLL-KEYBINDINGS "Super+Home did not focus the first of two or more columns: $(column_order)"
xdotool key super+y
cstate ".focused == ${COLUMN_ORDER}[1]" "Super+Y second column" ||
    fail G-SCROLL-KEYBINDINGS "Super+Y did not focus the second column of $(column_order)"
tuna_gsettings_reset org.tuna.shell.strip.keybindings focus-column-second
cstate '.strip_keybindings_changed == {}' "focus-column-second reset" 10 ||
    fail G-SCROLL-KEYBINDINGS "the compositor did not follow the reset of focus-column-second"
for _ in 1 2 3 4 5 6 7 8; do
    keys_focus="$(jq .focused "$CSTATE")"
    [ "$keys_focus" != "$full_column" ] || break
    xdotool key super+Right
    cstate ".focused != $keys_focus" "focus one column right" 5 || break
done
cstate ".focused == $full_column" "focus back after focus-column-second" ||
    fail G-SCROLL-KEYBINDINGS "focus did not return to column $full_column after focus-column-second"
# The full width and the focus moved the view: center the column again, as
# G-SCROLL-FULL-CENTER left it for the gates below.
xdotool key super+c
strip_whole "column whole after the shortcuts gate" ||
    fail G-SCROLL-KEYBINDINGS "the column is not whole after the gate"
cstate ".strip_animating == false and .focused == $full_column and .strip_offset == $full_offset" "strip back after the shortcuts gate" 10 ||
    fail G-SCROLL-KEYBINDINGS "the strip is not back where G-SCROLL-FULL-CENTER left it"
pass G-SCROLL-KEYBINDINGS "org.tuna.shell.strip.keybindings toggle-full-width moves from Super+F to Super+Y live, does nothing cleared, and a reset brings Super+F back; focus-column-second, unbound by default, focuses the second column once bound to Super+Y"
# niri's remaining width and height binds (#1666), on three columns of the
# gate's own right of the focused one: P1 and P2 at the 1/3 preset, P3 at
# the default half, too wide to be whole beside them. The height preset
# leaves P2 235px, so their lists may shrink below the usual 150px: header,
# title and list would need about 230px, too close for another font.
sizes_third=$(((WIDTH - 16) / 3 - 16))
sizes_even=$(((HEIGHT - 32 - 3 * 16) / 2))
sizes_count="$(jq '.windows | length' "$CSTATE")"
sizes_ids=""
SIZES_PIDS=""
for sizes_n in 1 2 3; do
    WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_LIST_HEIGHT=50 "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Sizes $sizes_n" '#613583' >"$ARTIFACTS/scroll-sizes-$sizes_n.log" 2>&1 &
    SIZES_PIDS="$SIZES_PIDS $!"
    cstate "(.windows | length) == $((sizes_count + sizes_n)) and .focused != $full_column and (.focused | IN(${sizes_ids:-null}) | not)" "sizes column $sizes_n" ||
        fail G-SCROLL-SIZES "column $sizes_n of the gate did not map with focus"
    sizes_ids="${sizes_ids:+$sizes_ids, }$(jq .focused "$CSTATE")"
done
sizes_p1="${sizes_ids%%,*}"
sizes_p2="${sizes_ids#*, }"
sizes_p2="${sizes_p2%%,*}"
# $1, a jq condition over P1's and P2's rectangles as $a and $b, holds
# once the strip has settled: the state names the new rectangles before the
# windows are drawn there, and a click lands on what is drawn (#2307).
sizes_are() {
    cstate ".strip_animating == false and
        ([.windows[] | select(.id == $sizes_p1) | .rect][0] as \$a |
         [.windows[] | select(.id == $sizes_p2) | .rect][0] as \$b | $1)" "$2" 10 && return 0
    fail G-SCROLL-SIZES "$3: $(jq -c '[.focused, .strip_offset, [.windows[] | [.id, .rect]]]' "$CSTATE")"
}
sizes_focus() {
    xdotool key "super+$1"
    cstate ".focused == $2" "sizes column focused" || fail G-SCROLL-SIZES "Super+$1 did not focus column $2"
}
sizes_focus Left "$sizes_p2"
sizes_focus Left "$sizes_p1"
xdotool key super+alt+r
sizes_are "\$a[2] == $sizes_third" "P1 a third" "Super+Alt+R did not make P1 a third wide"
sizes_focus Right "$sizes_p2"
xdotool key super+alt+r
sizes_are "\$b[2] == $sizes_third" "P2 a third" "Super+Alt+R did not make P2 a third wide"
sizes_focus Left "$sizes_p1"
sizes_are "\$a[0] == 16 and \$b[0] == $((sizes_third + 32))" "P1 at the left edge" "P1 and P2 are not at the left edge"
# set-column-width by a tenth of the work area.
xdotool key super+equal
sizes_are "\$a[2] == $((sizes_third + WIDTH / 10))" "wider" "Super+= did not widen the column by a tenth"
xdotool key super+minus
sizes_are "\$a[2] == $sizes_third" "narrower" "Super+- did not narrow the column by a tenth"
# expand-column-to-available-width, from a view drifted left by an eighth:
# P1 takes what P2 leaves and goes back to the left edge, so P2 stays whole.
xdotool key super+bracketleft
sizes_are "\$a[0] == $((16 + WIDTH / 8)) and \$a[2] == $sizes_third" "drifted" "Super+[ did not drift the view"
xdotool key super+ctrl+f
sizes_are "\$a[0] == 16 and \$a[2] == $((WIDTH - 48 - sizes_third)) and \$b[0] + \$b[2] == $((WIDTH - 16)) and \$b[2] == $sizes_third" "expanded" \
    "Super+Ctrl+F did not expand the column to the width its whole neighbor leaves"
# center-visible-columns: P1 and P2, both a third again, move from the left
# edge to equal margins. Super+R wraps to the first preset.
xdotool key super+r
sizes_are "\$a[0] == 16 and \$a[2] == $sizes_third" "P1 a third again" "Super+R did not wrap to the first preset"
xdotool key super+ctrl+c
sizes_are "((\$a[0] - $(((WIDTH - 2 * sizes_third - 16) / 2))) | fabs) <= 1 and \$b[0] == \$a[0] + $((sizes_third + 16))" "group centered" \
    "Super+Ctrl+C did not center the two whole columns together"
scrot "$ARTIFACTS/24k-scroll-centered-group.png" >/dev/null
# Heights in a shared column: P1 takes P2 in, then sends it out again.
xdotool key super+i
sizes_are "\$a[0] == \$b[0] and \$a[3] == $sizes_even and \$b[3] == $sizes_even" "shared column" "Super+I did not make an evenly shared column"
xdotool key super+shift+equal
sizes_are "\$a[3] == $((sizes_even + (HEIGHT - 32) / 10)) and \$a[3] + \$b[3] == $((2 * sizes_even))" "taller" "Super+Shift+= did not grow the window by a tenth"
xdotool key super+shift+minus
sizes_are "\$a[3] == $sizes_even and \$b[3] == $sizes_even" "shorter" "Super+Shift+- did not shrink the window by a tenth"
# niri's double click on a resize edge, with GNOME's Super+middle resize: in
# P1's right third it toggles the full width, in its bottom third it resets
# the height. $1, $2: jq expressions over P1's rectangle for the point.
sizes_double_click() {
    read -r sizes_x sizes_y <<EOF
$(jq -r ".windows[] | select(.id == $sizes_p1) | .rect | \"\($1 | floor) \($2 | floor)\"" "$CSTATE")
EOF
    xdotool mousemove --window "$WID" "$sizes_x" "$sizes_y" keydown super click 2 click 2 keyup super
}
sizes_double_click '.[0] + .[2] - 40' '.[1] + .[3] / 2'
sizes_are "\$a[2] == $((WIDTH - 32)) and \$b[2] == $((WIDTH - 32)) and \$a[3] == $sizes_even" "full width by double click" \
    "a Super+middle double click on the right side did not give the column the full width"
# Past the 400ms in which another press would still belong to this one.
sleep 1
sizes_double_click '.[0] + .[2] - 40' '.[1] + .[3] / 2'
sizes_are "\$a[2] == $sizes_third and \$b[2] == $sizes_third and \$a[3] == $sizes_even" "width back by double click" \
    "a second Super+middle double click did not give the column its width back"
xdotool key super+shift+equal
sizes_are "\$a[3] == $((sizes_even + (HEIGHT - 32) / 10))" "taller again" "Super+Shift+= did not grow the window before the double click"
sizes_double_click '.[0] + .[2] / 2' '.[1] + .[3] - 30'
sizes_are "\$a[2] == $sizes_third and \$a[3] == $sizes_even and \$b[3] == $sizes_even" "height reset by double click" \
    "a Super+middle double click on the bottom did not reset the window's height"
# switch-preset-window-height: past the even half is 2/3 of the work area.
xdotool key super+ctrl+shift+r
sizes_are "\$a[3] == $(((HEIGHT - 32 - 16) * 2 / 3 - 16)) and \$a[3] + \$b[3] == $((2 * sizes_even))" "height preset" "Super+Ctrl+Shift+R did not step to the next height preset"
xdotool key super+ctrl+r
sizes_are "\$a[3] == $sizes_even and \$b[3] == $sizes_even" "height reset" "Super+Ctrl+R did not reset the window's height"
xdotool key super+o
sizes_are "\$b[0] == \$a[0] + \$a[2] + 16 and \$a[3] == $((HEIGHT - 64)) and \$b[3] == $((HEIGHT - 64))" "column split" "Super+O did not send P2 out again"
# Alone in its column P1 shortens too, and the reset fills the column again.
cstate ".focused == $sizes_p1" "P1 focused alone" || fail G-SCROLL-SIZES "Super+O did not leave the focus on P1"
xdotool key super+shift+minus
sizes_are "\$a[3] == $((HEIGHT - 64 - (HEIGHT - 32) / 10)) and \$b[3] == $((HEIGHT - 64))" "lone window shorter" "Super+Shift+- did not shorten the lone window by a tenth"
xdotool key super+ctrl+r
sizes_are "\$a[3] == $((HEIGHT - 64)) and \$b[3] == $((HEIGHT - 64))" "lone window full height" "Super+Ctrl+R did not give the lone window its full height back"
# Close them and leave the strip as the gate found it.
for sizes_pid in $SIZES_PIDS; do kill "$sizes_pid" 2>/dev/null || true; done
SIZES_PIDS=""
cstate "(.windows | length) == $sizes_count and .focused == $full_column" "sizes columns closed" ||
    fail G-SCROLL-SIZES "closing the gate's columns did not return focus to column $full_column"
xdotool key super+c
strip_whole "focused column whole after the sizes gate" || fail G-SCROLL-SIZES "the focused column is not whole after the gate"
cstate ".focused_rect[2] == $full_before" "width kept" || fail G-SCROLL-SIZES "the gate changed another column's width"
pass G-SCROLL-SIZES "niri's Super+-/= and Super+Shift+-/= step width and height by a tenth, Super+Ctrl+F expands a column to the width its whole neighbor leaves, Super+Ctrl+C centers the whole columns together, Super+Ctrl+Shift+R steps the height presets, Super+Ctrl+R resets the height, a window alone in its column shortens and resets too, and a Super+middle double click toggles the full width on a side and resets the height on the bottom"
# niri's Mod+W tabbed display (#1667): the focused window stays the shown
# tab, and the display survives a Super+Shift+T round trip.
xdotool key super+w
cstate '.focused as $f | .focused_column_tabbed == true and (.tab_hidden | index($f)) == null' "Super+W tabs the focused column" ||
    fail G-SCROLL-TABS "Super+W did not tab the focused column: $(jq -c '{focused, focused_column_tabbed, tab_hidden}' "$CSTATE")"
xdotool key super+shift+t
cstate '.session_mode == "gnome"' "gnome mode for the tab round trip" || fail G-SCROLL-TABS "Super+Shift+T did not leave scroll mode"
xdotool key super+shift+t
cstate '.session_mode == "scroll" and .focused_column_tabbed == true' "tabbed column after the round trip" ||
    fail G-SCROLL-TABS "the tabbed display did not survive Super+Shift+T"
xdotool key super+w
cstate '.focused_column_tabbed == false and .tab_hidden == []' "Super+W restores the column" ||
    fail G-SCROLL-TABS "a second Super+W did not restore the column"
# The tab indicator: tab the first two columns' windows together and click
# the hidden one's segment in the gap left of the column.
for _ in 1 2 3 4 5; do xdotool key super+Left; sleep 0.2; done
cstate '.strip_offset == 0 and .tab_indicators == []' "no tab indicator without tabs" ||
    fail G-SCROLL-TABS "a tab indicator shows without a tabbed column: $(jq -c .tab_indicators "$CSTATE")"
xdotool key super+i
sleep 0.5
xdotool key super+w
cstate '.focused as $f | (.tab_hidden | length) == 1 and (.tab_indicators | length) == 2 and any(.tab_indicators[]; .active and .window == $f)' "two tabs indicated" ||
    fail G-SCROLL-TABS "two tabbed windows show no two-tab indicator: $(jq -c '{focused, tab_hidden, tab_indicators}' "$CSTATE")"
strip_whole "tabbed column whole" || fail G-SCROLL-TABS "the tabbed column is not whole"
sleep 1
tab_id="$(jq -r '.tab_hidden[0]' "$CSTATE")"
read -r tab_x tab_y <<EOF
$(jq -r '.tab_indicators[] | select(.active | not) | .rect | "\(.[0] + 2) \(.[1] + (.[3] / 2 | floor))"' "$CSTATE")
EOF
read -r shown_x shown_y <<EOF
$(jq -r '.tab_indicators[] | select(.active) | .rect | "\(.[0] + 2) \(.[1] + (.[3] / 2 | floor))"' "$CSTATE")
EOF
tabs_png="$ARTIFACTS/24l-scroll-tabs.png"
scrot -o "$tabs_png" >/dev/null
tab_contrast="$(px_delta "$tabs_png" "$tabs_png" "$shown_x" "$shown_y" "$tab_x" "$tab_y")"
[ "$tab_contrast" -ge 24 ] ||
    fail G-SCROLL-TABS "the shown tab's segment does not stand out from the other (delta $tab_contrast)"
xdotool mousemove --window "$WID" "$tab_x" "$tab_y" click 1
cstate ".focused == $tab_id and (.tab_hidden | length) == 1 and (.tab_hidden | index($tab_id)) == null and any(.tab_indicators[]; .active and .window == $tab_id)" "clicked tab shown" ||
    fail G-SCROLL-TABS "clicking tab $tab_id did not show it: $(jq -c '{focused, tab_hidden, tab_indicators}' "$CSTATE")"
# Put the strip back: the taken window is the column's bottom one again.
xdotool key super+w
cstate '.focused_column_tabbed == false and .tab_indicators == []' "tabs gone" ||
    fail G-SCROLL-TABS "the tab indicator outlived the tabbed display"
xdotool key super+o
sleep 0.5
for _ in 1 2 3 4 5; do
    snapshot_state "$CSTATE" "$ARTIFACTS/scroll-tabs-restore.json"
    [ "$(jq .focused "$ARTIFACTS/scroll-tabs-restore.json")" != "$full_column" ] || break
    xdotool key super+Right
    sleep 0.5
done
cstate ".focused == $full_column" "focus back on its column after the tabs" ||
    fail G-SCROLL-TABS "focus did not return to column $full_column after the tab click"
strip_whole "column whole after the tabs" || fail G-SCROLL-TABS "the strip was not restored after the tab click"
pass G-SCROLL-TABS "Super+W toggles the focused column's tabbed display, its focused window stays the shown tab, the display survives Super+Shift+T, and clicking a segment of the drawn tab indicator shows that tab"
# PaperWM's Super+Ctrl+B (#2030): the top bar goes and comes back, and no
# window, view, focus or workspace changes with it.
top_bar_layout() {
    snapshot_state "$CSTATE" "$ARTIFACTS/scroll-top-bar.json"
    jq -c '[.active_workspace, .focused, .strip_offset, ([.windows[] | [.id, .rect]] | sort)]' "$ARTIFACTS/scroll-top-bar.json"
}
cstate '.layers | any(.namespace == "tuna-panel")' "top bar up before the toggle" ||
    fail G-SCROLL-TOP-BAR "the top bar is not up in scroll mode"
top_bar_before="$(top_bar_layout)"
xdotool key super+ctrl+b
cstate '.layers | any(.namespace == "tuna-panel") | not' "Super+Ctrl+B hides the top bar" ||
    fail G-SCROLL-TOP-BAR "Super+Ctrl+B did not hide the top bar"
[ "$(top_bar_layout)" = "$top_bar_before" ] ||
    fail G-SCROLL-TOP-BAR "hiding the top bar moved the strip: $top_bar_before then $(top_bar_layout)"
xdotool key super+ctrl+b
cstate '.layers | any(.namespace == "tuna-panel")' "Super+Ctrl+B shows the top bar" ||
    fail G-SCROLL-TOP-BAR "a second Super+Ctrl+B did not bring the top bar back"
[ "$(top_bar_layout)" = "$top_bar_before" ] ||
    fail G-SCROLL-TOP-BAR "showing the top bar moved the strip: $top_bar_before then $(top_bar_layout)"
pass G-SCROLL-TOP-BAR "Super+Ctrl+B hides the top bar in scroll mode and shows it again, without moving the strip"
xdotool key Super_L
cstate '.overview_open and .session_mode == "scroll" and (.previews | length) > 0' "occupied scroll overview previews" || fail G-SCROLL-OVERVIEW "overview changed mode"
sleep 1
scrot "$ARTIFACTS/24l-scroll-overview.png" >/dev/null
xdotool key Escape
cstate '.overview_open == false' "scroll overview closed" || fail G-SCROLL-OVERVIEW "overview did not close"
scroll_workspace="$(jq .active_workspace "$CSTATE")"
xdotool key ctrl+alt+Right
cstate ".active_workspace != $scroll_workspace and .session_mode == \"scroll\"" "scroll workspace" || fail G-SCROLL-WORKSPACES "workspace switch failed"
xdotool key Super_L
cstate ".overview_open and any(.workspace_cards[]; .active and .workspace != $scroll_workspace) and any(.workspace_cards[]; (.active | not) and .workspace == $scroll_workspace and .rect[2] > 0 and .rect[3] > 0)" "scroll workspace cards" || fail G-SCROLL-WORKSPACES "active and occupied neighbor workspace cards missing"
# Scroll mode stacks the workspaces in a column, in order (#2004).
cstate '.overview_progress == 1 and (.workspace_cards | sort_by(.workspace) | length > 1 and (([.[].rect[1]] | . == (sort | unique)) and ([.[].rect | .[0] + .[2] / 2] | max - min <= 1)))
    and (.thumbnails | sort_by(.workspace) | ([.[].rect[1]] | . == (sort | unique)) and ([.[].rect[0]] | unique | length <= 1))' "scroll workspace column" ||
    fail G-SCROLL-OVERVIEW "the overview does not stack scroll mode's workspaces in a column"
sleep 1
scrot "$ARTIFACTS/24m-scroll-workspaces.png" >/dev/null
xdotool key Escape
cstate '.overview_open == false' "scroll thumbnails closed" || fail G-SCROLL-WORKSPACES "overview did not close"
xdotool key ctrl+alt+Left
cstate ".active_workspace == $scroll_workspace" "scroll workspace restored" || fail G-SCROLL-WORKSPACES "workspace not restored"
# niri's focus-workspace-previous (#2003), without a chord by default: twice
# returns to the start. Then back to the gate's workspace.
other_workspace=$((scroll_workspace + 1))
tuna_gsettings_set org.tuna.shell.strip.keybindings focus-workspace-previous "['<Super>y']"
cstate '.strip_keybindings_changed == {"focus-workspace-previous": ["<Super>y"]}' "bound focus-workspace-previous" 10 ||
    fail G-SCROLL-WORKSPACES "the compositor did not follow focus-workspace-previous"
xdotool key ctrl+alt+Right
cstate ".active_workspace == $other_workspace" "next workspace before Super+Y" ||
    fail G-SCROLL-WORKSPACES "Ctrl+Alt+Right did not reach workspace $other_workspace"
xdotool key super+y
cstate ".active_workspace == $scroll_workspace" "previous workspace" ||
    fail G-SCROLL-WORKSPACES "focus-workspace-previous did not return to workspace $scroll_workspace"
xdotool key super+y
cstate ".active_workspace == $other_workspace" "previous workspace again" ||
    fail G-SCROLL-WORKSPACES "a second focus-workspace-previous did not go back to workspace $other_workspace"
tuna_gsettings_reset org.tuna.shell.strip.keybindings focus-workspace-previous
cstate '.strip_keybindings_changed == {}' "focus-workspace-previous reset" 10 ||
    fail G-SCROLL-WORKSPACES "the compositor did not follow the reset of focus-workspace-previous"
xdotool key ctrl+alt+Left
cstate ".active_workspace == $scroll_workspace and .focused != null" "scroll workspace after focus-workspace-previous" ||
    fail G-SCROLL-WORKSPACES "workspace not restored after focus-workspace-previous"
# niri's move-column-to-workspace-down and -up (#2003). Back up, the column
# lands right of the one focused last there, so take it back to its place.
order_before="$(column_order)"
moved_column="$(jq .focused "$CSTATE")"
xdotool key super+ctrl+Page_Down
cstate ".focused == $moved_column and .active_workspace != $scroll_workspace and (.active_workspace as \$ws | any(.windows[]; .id == $moved_column and .workspace == \$ws))" "column on the next workspace" ||
    fail G-SCROLL-WORKSPACES "Super+Ctrl+Page_Down did not move the focused column to the next workspace"
xdotool key super+ctrl+Page_Up
cstate ".focused == $moved_column and .active_workspace == $scroll_workspace and any(.windows[]; .id == $moved_column and .workspace == $scroll_workspace)" "column back on its workspace" ||
    fail G-SCROLL-WORKSPACES "Super+Ctrl+Page_Up did not bring the focused column back"
xdotool key super+ctrl+Home
cstate ".focused == $moved_column and ${COLUMN_ORDER}[0] == $moved_column" "returned column first" ||
    fail G-SCROLL-WORKSPACES "the returned column did not move to the first place"
restore_columns "$order_before" ||
    fail G-SCROLL-WORKSPACES "the columns did not return to $order_before (now $(column_order))"
# niri's move-column-to-workspace with a number, counted from 1 and without
# a chord by default: the next workspace's, 2 from the first workspace.
numbered_key="move-column-to-workspace-$((other_workspace + 1))"
tuna_gsettings_set org.tuna.shell.strip.keybindings "$numbered_key" "['<Super>y']"
cstate ".strip_keybindings_changed == {\"$numbered_key\": [\"<Super>y\"]}" "bound $numbered_key" 10 ||
    fail G-SCROLL-WORKSPACES "the compositor did not follow $numbered_key"
xdotool key super+y
cstate ".focused == $moved_column and .active_workspace == $other_workspace and any(.windows[]; .id == $moved_column and .workspace == $other_workspace)" "column on the numbered workspace" ||
    fail G-SCROLL-WORKSPACES "$numbered_key did not move the focused column to workspace $other_workspace"
tuna_gsettings_reset org.tuna.shell.strip.keybindings "$numbered_key"
cstate '.strip_keybindings_changed == {}' "$numbered_key reset" 10 ||
    fail G-SCROLL-WORKSPACES "the compositor did not follow the reset of $numbered_key"
xdotool key super+ctrl+Page_Up
cstate ".focused == $moved_column and .active_workspace == $scroll_workspace and any(.windows[]; .id == $moved_column and .workspace == $scroll_workspace)" "column back from the numbered workspace" ||
    fail G-SCROLL-WORKSPACES "the column did not return from the numbered workspace"
xdotool key super+ctrl+Home
cstate ".focused == $moved_column and ${COLUMN_ORDER}[0] == $moved_column" "column first after the numbered workspace" ||
    fail G-SCROLL-WORKSPACES "the column back from the numbered workspace did not move to the first place"
restore_columns "$order_before" ||
    fail G-SCROLL-WORKSPACES "the columns did not return to $order_before after the numbered workspace (now $(column_order))"
# niri's move-workspace-up and -down (#2003), with the shell's keys grabbed.
# GNOME's Super+Shift+Alt+Right still moves one window, which puts windows on
# two workspaces; the swap then trades every window's workspace.
WINDOW_WORKSPACES='([.windows[] | {key: (.id | tostring), value: .workspace}] | from_entries)'
next_workspace=$((scroll_workspace + 1))
workspaces_before="$(jq -c "$WINDOW_WORKSPACES" "$CSTATE")"
xdotool key super+shift+alt+Right
workspaces_split="$(jq -cn --argjson w "$workspaces_before" --arg id "$moved_column" --argjson to "$next_workspace" '$w | .[$id] = $to')"
cstate ".focused == $moved_column and .active_workspace == $next_workspace and $WINDOW_WORKSPACES == $workspaces_split" "one window on the next workspace" ||
    fail G-SCROLL-WORKSPACES "Super+Shift+Alt+Right did not move the focused window alone: $workspaces_before then $(jq -c "$WINDOW_WORKSPACES" "$CSTATE")"
workspaces_swapped="$(jq -cn --argjson w "$workspaces_split" --argjson a "$scroll_workspace" --argjson b "$next_workspace" '$w | map_values(if . == $a then $b elif . == $b then $a else . end)')"
xdotool key super+shift+Page_Up
cstate ".focused == $moved_column and .active_workspace == $scroll_workspace and $WINDOW_WORKSPACES == $workspaces_swapped" "workspaces swapped" ||
    fail G-SCROLL-WORKSPACES "Super+Shift+Page_Up did not swap the workspaces: $workspaces_split then $(jq -c "$WINDOW_WORKSPACES" "$CSTATE")"
xdotool key super+shift+Page_Down
cstate ".focused == $moved_column and .active_workspace == $next_workspace and $WINDOW_WORKSPACES == $workspaces_split" "workspaces swapped back" ||
    fail G-SCROLL-WORKSPACES "Super+Shift+Page_Down did not swap the workspaces back: $workspaces_swapped then $(jq -c "$WINDOW_WORKSPACES" "$CSTATE")"
xdotool key super+ctrl+Page_Up
cstate ".focused == $moved_column and .active_workspace == $scroll_workspace and $WINDOW_WORKSPACES == $workspaces_before" "window back on its workspace" ||
    fail G-SCROLL-WORKSPACES "the moved window did not return to its workspace"
xdotool key super+ctrl+Home
cstate ".focused == $moved_column and ${COLUMN_ORDER}[0] == $moved_column" "returned window first" ||
    fail G-SCROLL-WORKSPACES "the returned window's column did not move to the first place"
restore_columns "$order_before" ||
    fail G-SCROLL-WORKSPACES "the columns did not return to $order_before after the swaps (now $(column_order))"
# move-column-to-new-workspace-below (#2003), without a chord by default: the
# focused column gets a new workspace to itself, and later ones shift by one.
# It needs another column here, since a lone one stays. Back up, the empty
# workspace goes away again.
new_workspace_key="move-column-to-new-workspace-below"
cstate "($COLUMN_ORDER | length) >= 2 and .focused == $moved_column and $WINDOW_WORKSPACES == $workspaces_before" "two columns before the new workspace" ||
    fail G-SCROLL-WORKSPACES "no second column before $new_workspace_key: $(column_order)"
tuna_gsettings_set org.tuna.shell.strip.keybindings "$new_workspace_key" "['<Super>y']"
cstate ".strip_keybindings_changed == {\"$new_workspace_key\": [\"<Super>y\"]}" "bound $new_workspace_key" 10 ||
    fail G-SCROLL-WORKSPACES "the compositor did not follow $new_workspace_key"
workspaces_inserted="$(jq -cn --argjson w "$workspaces_before" --arg id "$moved_column" --argjson from "$scroll_workspace" '$w | map_values(if . > $from then . + 1 else . end) | .[$id] = $from + 1')"
xdotool key super+y
cstate ".focused == $moved_column and .active_workspace == $next_workspace and $COLUMN_ORDER == [$moved_column] and $WINDOW_WORKSPACES == $workspaces_inserted" "column alone on a new workspace" ||
    fail G-SCROLL-WORKSPACES "$new_workspace_key did not give the focused column a new workspace: $workspaces_before then $(jq -c "$WINDOW_WORKSPACES" "$CSTATE")"
tuna_gsettings_reset org.tuna.shell.strip.keybindings "$new_workspace_key"
cstate '.strip_keybindings_changed == {}' "$new_workspace_key reset" 10 ||
    fail G-SCROLL-WORKSPACES "the compositor did not follow the reset of $new_workspace_key"
xdotool key super+ctrl+Page_Up
cstate ".focused == $moved_column and .active_workspace == $scroll_workspace and $WINDOW_WORKSPACES == $workspaces_before" "column back from the new workspace" ||
    fail G-SCROLL-WORKSPACES "the column did not return from the new workspace: $workspaces_before then $(jq -c "$WINDOW_WORKSPACES" "$CSTATE")"
xdotool key super+ctrl+Home
cstate ".focused == $moved_column and ${COLUMN_ORDER}[0] == $moved_column" "column first after the new workspace" ||
    fail G-SCROLL-WORKSPACES "the column back from the new workspace did not move to the first place"
restore_columns "$order_before" ||
    fail G-SCROLL-WORKSPACES "the columns did not return to $order_before after the new workspace (now $(column_order))"
pass G-SCROLL-WORKSPACES "workspace switching and overview thumbnails preserve scroll mode; Super+Ctrl+Page_Down and Page_Up move the focused column between workspaces, Super+Shift+Page_Up and Page_Down swap the workspace with its neighbour, windows and all, Super+Shift+Alt+Right moves one window, and once bound focus-workspace-previous toggles between two workspaces, a numbered move-column-to-workspace takes the focused column there and move-column-to-new-workspace-below gives it a new one"
pass G-SCROLL-OVERVIEW "overview previews coexist with the strip, and its workspaces stack in a column"
# The overview of scroll mode keeps the strip's order: its previews stand
# in one row, left to right as the columns do, and a wheel over the empty
# card steps the workspace column one workspace without moving a window
# (#3513, #4159). Enough windows to run past the card make the row pan: a
# sideways wheel over it shifts the previews and selects the next one, and
# the workspace stays.
cstate '.active_workspace != null and (.overview_open | not) and .session_mode == "scroll"' "scroll overview order start" ||
    fail G-SCROLL-OVERVIEW-ORDER "the overview was open before the order check"
scroll_order_ws="$(jq .active_workspace "$CSTATE")"
scroll_order_next=$((scroll_order_ws + 1))
scroll_order_count="$(jq '.windows | length' "$CSTATE")"
scroll_order_cols_before="$(column_order)"
# Open temporary columns, which GNOME's spread would wrap into rows and
# which are too many for one card at the least preview width, and move the
# newest one to the front so strip order differs from window-id order.
SCROLL_ORDER_PIDS=""
for order_n in 1 2 3 4 5 6; do
    WAYLAND_DISPLAY="$SOCKET_NAME" TUNA_TEST_APP_ID="tuna-test-overview-order-$order_n" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Overview Order $order_n" '#2ec27e' >"$ARTIFACTS/scroll-overview-order-$order_n.log" 2>&1 &
    SCROLL_ORDER_PIDS="$SCROLL_ORDER_PIDS $!"
    cstate "(.windows | length) == $((scroll_order_count + order_n)) and .focused_app_id == \"tuna-test-overview-order-$order_n\"" "overview order column $order_n" ||
        fail G-SCROLL-OVERVIEW-ORDER "column $order_n for the overview order check did not map"
done
order_moved="$(jq .focused "$CSTATE")"
xdotool key super+ctrl+Home
cstate ".focused == $order_moved and ${COLUMN_ORDER}[0] == $order_moved and (.strip_animating | not)" "overview order column moved first" ||
    fail G-SCROLL-OVERVIEW-ORDER "Super+Ctrl+Home did not move column $order_moved to the first place"
# The strip's order on the active workspace, and the previews' reading
# order (rows by their vertical centre, which a single row shares).
scroll_order_strip='[.windows[] | select(.workspace == '"$scroll_order_ws"')] | sort_by(.rect[0], .rect[1]) | map(.id)'
scroll_order_rows='.previews | map(select(.active)) | map({id, b: (2 * .rect[1] + .rect[3]), x: .rect[0]}) | sort_by(.b)
    | reduce .[] as $p ([]; if length > 0 and ($p.b - .[-1][-1].b) <= 4 then .[-1] += [$p] else . + [[$p]] end)'
scroll_order_previews="$scroll_order_rows | map(sort_by(.x)) | flatten | map(.id)"
scroll_order_windows='[.windows[] | [.id, .workspace, .rect]] | sort'
scroll_order_settled='(.overview_motion.scroll | . == null or ((.held | not) and .position == .to))'
xdotool mousemove --window "$WID" $((WIDTH - 10)) 400
xdotool key Super_L
cstate ".overview_open and .overview_progress == 1 and .session_mode == \"scroll\" and .active_workspace == $scroll_order_ws and
    (.previews | length) >= 2 and $scroll_order_settled and .overview_motion.morph == null" "scroll overview order" ||
    fail G-SCROLL-OVERVIEW-ORDER "the scroll-mode overview did not open with two or more previews"
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-overview-order.json"
jq -e '.overview_row != null and .overview_row.offset == 0 and .overview_row.max > 0 and (.overview_row.ids | length) >= 6' "$ARTIFACTS/scroll-overview-order.json" >/dev/null ||
    fail G-SCROLL-OVERVIEW-ORDER "the row of previews did not run past the card and rest at its left end: $(jq -c .overview_row "$ARTIFACTS/scroll-overview-order.json")"
jq -e "($scroll_order_rows | length) == 1 and (.previews | map(select(.active)) | length) >= 3" "$ARTIFACTS/scroll-overview-order.json" >/dev/null ||
    fail G-SCROLL-OVERVIEW-ORDER "the previews did not stand in one row: $(jq -c "$scroll_order_rows" "$ARTIFACTS/scroll-overview-order.json")"
jq -e "($scroll_order_strip) != ($scroll_order_strip | sort)" "$ARTIFACTS/scroll-overview-order.json" >/dev/null ||
    fail G-SCROLL-OVERVIEW-ORDER "the strip order already matched window-id order: $(jq -c "$scroll_order_strip" "$ARTIFACTS/scroll-overview-order.json")"
[ "$(jq -c "$scroll_order_previews" "$ARTIFACTS/scroll-overview-order.json")" = "$(jq -c "$scroll_order_strip" "$ARTIFACTS/scroll-overview-order.json")" ] ||
    fail G-SCROLL-OVERVIEW-ORDER "the previews do not follow the strip's order: strip $(jq -c "$scroll_order_strip" "$ARTIFACTS/scroll-overview-order.json"), previews $(jq -c "$scroll_order_previews" "$ARTIFACTS/scroll-overview-order.json")"
scroll_order_before="$(jq -c "$scroll_order_windows" "$ARTIFACTS/scroll-overview-order.json")"
scroll_order_selected="$(jq .overview_row.selected "$ARTIFACTS/scroll-overview-order.json")"
# A point on the active card that no preview covers.
scroll_order_point="$(jq -r '(.workspace_cards[] | select(.active) | .rect) as $c | .previews as $p
    | [range(0; 9) as $i | range(0; 9) as $j | [($c[0] + 8 + ($c[2] - 16) * $i / 8 | floor), ($c[1] + 8 + ($c[3] - 16) * $j / 8 | floor)]]
    | map(select(. as $pt | $p | all(.rect as $r | ($pt[0] >= $r[0] and $pt[0] < $r[0] + $r[2] and $pt[1] >= $r[1] and $pt[1] < $r[1] + $r[3]) | not)))
    | (.[0] // empty) | "\(.[0]) \(.[1])"' "$ARTIFACTS/scroll-overview-order.json")"
[ -n "$scroll_order_point" ] ||
    fail G-SCROLL-OVERVIEW-ORDER "no empty spot on the active card to scroll over"
scroll_order_x=${scroll_order_point%% *}
scroll_order_y=${scroll_order_point##* }
xdotool mousemove --window "$WID" "$scroll_order_x" "$scroll_order_y"
sleep 0.3
xdotool click 5
cstate ".overview_open and .overview_progress == 1 and .active_workspace == $scroll_order_next and
    $scroll_order_settled and .overview_motion.morph == null and
    ($scroll_order_windows) == $scroll_order_before" "scroll overview wheel down" ||
    fail G-SCROLL-OVERVIEW-ORDER "a wheel step down did not move the column one workspace and leave the windows alone: $(jq -c "{active_workspace, scroll: .overview_motion.scroll, morph: .overview_motion.morph}" "$CSTATE")"
# Clear WheelSteps::COOLDOWN_MS (150 ms) and any duplicate X11 detent before stepping back up.
sleep 0.5
xdotool click 4
cstate ".overview_open and .overview_progress == 1 and .active_workspace == $scroll_order_ws and
    $scroll_order_settled and .overview_motion.morph == null and
    ($scroll_order_windows) == $scroll_order_before" "scroll overview wheel up" ||
    fail G-SCROLL-OVERVIEW-ORDER "a wheel step up did not return the column to the workspace and leave the windows alone: $(jq -c "{active_workspace, scroll: .overview_motion.scroll, morph: .overview_motion.morph}" "$CSTATE")"
# A sideways wheel over the active card pans its row: the previews shift, the
# next preview is selected, and the workspace and the windows stay.
scroll_order_pan='[.previews[] | select(.active) | .rect[0]]'
sleep 0.5
xdotool click 7
cstate ".overview_open and .overview_progress == 1 and .active_workspace == $scroll_order_ws and
    $scroll_order_settled and .overview_motion.morph == null and
    .overview_row.offset > 0 and .overview_row.selected != $scroll_order_selected and
    .preview_hovered == .overview_row.selected and
    ($scroll_order_windows) == $scroll_order_before" "scroll overview pan right" ||
    fail G-SCROLL-OVERVIEW-ORDER "a sideways wheel did not pan the row, select and hover another preview and leave the workspace and windows alone: $(jq -c "{active_workspace, preview_hovered, overview_row}" "$CSTATE")"
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-overview-order-panned.json"
[ "$(jq -c "$scroll_order_pan" "$ARTIFACTS/scroll-overview-order-panned.json")" != "$(jq -c "$scroll_order_pan" "$ARTIFACTS/scroll-overview-order.json")" ] ||
    fail G-SCROLL-OVERVIEW-ORDER "the previews did not shift with the pan"
jq -e "($scroll_order_rows | length) == 1" "$ARTIFACTS/scroll-overview-order-panned.json" >/dev/null ||
    fail G-SCROLL-OVERVIEW-ORDER "the panned previews no longer stood in one row"
[ "$(jq -c "$scroll_order_previews" "$ARTIFACTS/scroll-overview-order-panned.json")" = "$(jq -c "$scroll_order_strip" "$ARTIFACTS/scroll-overview-order-panned.json")" ] ||
    fail G-SCROLL-OVERVIEW-ORDER "the panned previews lost the strip's order"
# The shell draws chrome and hit targets from the published rectangles without
# a clip, so none may reach past the active card.
jq -e '(.workspace_cards[] | select(.active) | .rect) as $c
    | (.preview_published | length) > 0 and (.preview_published | all(. as $p
        | $p[1] >= $c[0] and $p[2] >= $c[1] and $p[1] + $p[3] <= $c[0] + $c[2] and $p[2] + $p[4] <= $c[1] + $c[3]))' \
    "$ARTIFACTS/scroll-overview-order-panned.json" >/dev/null ||
    fail G-SCROLL-OVERVIEW-ORDER "a panned preview published to the shell reached past the card: $(jq -c '{preview_published, cards: [.workspace_cards[] | select(.active) | .rect]}' "$ARTIFACTS/scroll-overview-order-panned.json")"
sleep 0.5
xdotool click 6
cstate ".overview_open and .overview_progress == 1 and .active_workspace == $scroll_order_ws and
    $scroll_order_settled and .overview_motion.morph == null and
    .overview_row.offset == 0 and .overview_row.selected == $scroll_order_selected and
    .preview_hovered == .overview_row.selected and
    ($scroll_order_windows) == $scroll_order_before" "scroll overview pan left" ||
    fail G-SCROLL-OVERVIEW-ORDER "a sideways wheel back did not return the row to where it began: $(jq -c "{active_workspace, overview_row}" "$CSTATE")"
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-overview-order-after.json"
jq -e "($scroll_order_rows | length) == 1" "$ARTIFACTS/scroll-overview-order-after.json" >/dev/null ||
    fail G-SCROLL-OVERVIEW-ORDER "the previews no longer stood in one row after the wheel steps: $(jq -c "$scroll_order_rows" "$ARTIFACTS/scroll-overview-order-after.json")"
[ "$(jq -c "$scroll_order_previews" "$ARTIFACTS/scroll-overview-order-after.json")" = "$(jq -c "$scroll_order_strip" "$ARTIFACTS/scroll-overview-order-after.json")" ] ||
    fail G-SCROLL-OVERVIEW-ORDER "the previews lost the strip's order after the wheel steps: strip $(jq -c "$scroll_order_strip" "$ARTIFACTS/scroll-overview-order-after.json"), previews $(jq -c "$scroll_order_previews" "$ARTIFACTS/scroll-overview-order-after.json")"
xdotool key Escape
cstate '.overview_open == false' "scroll overview order closed" ||
    fail G-SCROLL-OVERVIEW-ORDER "the overview did not close after the order check"
for order_pid in $SCROLL_ORDER_PIDS; do kill "$order_pid" 2>/dev/null || true; done
SCROLL_ORDER_PIDS=""
cstate "(.windows | length) == $scroll_order_count and .active_workspace == $scroll_order_ws and .focused != null and
    $COLUMN_ORDER == $scroll_order_cols_before and (.strip_animating | not)" "overview order columns closed" ||
    fail G-SCROLL-OVERVIEW-ORDER "closing the gate's columns did not restore $scroll_order_cols_before"
pass G-SCROLL-OVERVIEW-ORDER "in scroll mode's overview the previews stand in one row in the strip's left-to-right order, a wheel step moves the workspace column one workspace down or up without moving any window, and a row that runs past the card is clipped to it and pans with a sideways wheel, which selects the preview that comes to the middle and leaves the workspace alone"
xdotool keydown Alt_L key Tab
cstate '.session_mode == "scroll" and any(.layers[]; .namespace == "tuna-shell-switcher")' "scroll switcher" || fail G-SCROLL-SWITCHER "switcher changed mode"
sleep 1
scrot "$ARTIFACTS/24n-scroll-switcher.png" >/dev/null
xdotool keyup Alt_L
cstate 'all(.layers[]; .namespace != "tuna-shell-switcher")' "scroll switcher closed" || fail G-SCROLL-SWITCHER "switcher did not close"
strip_whole "switcher selected column whole" || fail G-SCROLL-SWITCHER "switcher did not follow focus"
pass G-SCROLL-SWITCHER "Alt+Tab selects a column and follows it"
# Dialogs stay out of the strip (#1493): a real GTK "Save changes?" and a
# modal file chooser float centered over their parent, no column moves,
# and moving the parent's column from the dialog takes the dialog along.
scroll_parent="$scroll_probe"
columns_now() {
    jq -c --argjson p "$scroll_parent" '[.windows[] | select(.parent_window_id != $p) | [.id, .rect]] | sort' "$CSTATE"
}
# The dialog is centered on the parent, below the top bar; one wider than
# the column stays on screen while its parent is.
dialog_centered() {
    cstate "(.windows[] | select(.id == $scroll_parent) | .rect) as \$p |
        .windows[] | select(.parent_window_id == $scroll_parent) | .rect as \$d |
        (\$d[0] - ([\$p[0] + (\$p[2] - \$d[2]) / 2, ([\$p[0] + \$p[2], $WIDTH] | max) - \$d[2]] | min |
            [., ([\$p[0], 0] | min)] | max) | fabs) <= 1 and
        (\$d[1] - ([32, \$p[1] + (\$p[3] - \$d[3]) / 2] | max) | fabs) <= 1 and
        \$d[3] < \$p[3]" "$1" 10
}
# Alt+Tab above follows recent focus, so it may have left another column
# focused and this one off screen; opening a dialog there rightly scrolls
# to it. Start from the parent focused and whole.
for scroll_direction in Left Right; do
    for _ in 1 2 3 4 5 6; do
        snapshot_state "$CSTATE" "$ARTIFACTS/scroll-dialog-parent.json"
        [ "$(jq .focused "$ARTIFACTS/scroll-dialog-parent.json")" != "$scroll_parent" ] || break 2
        xdotool key "super+$scroll_direction"
        sleep 0.5
    done
done
cstate ".focused == $scroll_parent" "dialog parent focused" ||
    fail G-SCROLL-DIALOG "the dialogs' parent column did not take focus"
strip_whole "dialog parent whole" || fail G-SCROLL-DIALOG "the dialogs' parent column is not whole"
scroll_dialog_generation=4
for scroll_dialog in alert chooser; do
    scroll_columns="$(columns_now)"
    scroll_dialog_generation=$((scroll_dialog_generation + 1))
    printf '{"generation":%s,"request":"%s"}\n' "$scroll_dialog_generation" "$scroll_dialog" >"$SCROLL_REQUESTS"
    cstate ".focused != $scroll_parent and any(.windows[]; .parent_window_id == $scroll_parent)" "$scroll_dialog mapped" ||
        fail G-SCROLL-DIALOG "the $scroll_dialog did not map with focus"
    sleep 1
    dialog_centered "$scroll_dialog centered" ||
        fail G-SCROLL-DIALOG "the $scroll_dialog is not floating over its parent: $(jq -c '[.windows[] | {id, parent_window_id, rect}]' "$CSTATE")"
    [ "$(columns_now)" = "$scroll_columns" ] ||
        fail G-SCROLL-DIALOG "the $scroll_dialog moved the strip: $scroll_columns then $(columns_now)"
    scrot "$ARTIFACTS/24n-scroll-$scroll_dialog.png" >/dev/null
    parent_before="$(jq --argjson p "$scroll_parent" '.strip_offset as $v | .windows[] | select(.id == $p) | .rect[0] + $v | round' "$CSTATE")"
    # Move toward whichever side has a column to swap with.
    if jq -e --argjson p "$scroll_parent" '(.windows[] | select(.id == $p) | .rect[0]) as $x |
        any(.windows[]; .parent_window_id == null and .rect[0] > $x)' "$CSTATE" >/dev/null; then
        move=Right back=Left
    else
        move=Left back=Right
    fi
    xdotool key "super+shift+$move"
    cstate ".strip_offset as \$v | any(.windows[]; .id == $scroll_parent and (.rect[0] + \$v | round) != $parent_before)" "parent column moved" ||
        fail G-SCROLL-DIALOG "Super+Shift+$move from the $scroll_dialog did not move its parent's column"
    dialog_centered "$scroll_dialog followed" || fail G-SCROLL-DIALOG "the $scroll_dialog did not follow its parent"
    xdotool key "super+shift+$back"
    cstate ".strip_offset as \$v | any(.windows[]; .id == $scroll_parent and (.rect[0] + \$v | round) == $parent_before)" "parent column back" ||
        fail G-SCROLL-DIALOG "Super+Shift+$back did not move the column back"
    xdotool key Escape
    cstate ".focused == $scroll_parent and all(.windows[]; .parent_window_id != $scroll_parent)" "$scroll_dialog closed" ||
        fail G-SCROLL-DIALOG "closing the $scroll_dialog did not return focus to its parent"
done
pass G-SCROLL-DIALOG "a GTK alert and file chooser float over their parent in the strip and follow its column"
kill "$SCROLL_PROBE_PID" 2>/dev/null || true
SCROLL_PROBE_PID=""
cstate ".windows | length == $scroll_count" "scroll column closed" || fail G-SCROLL-COLUMNS "column did not close"
pass G-SCROLL-COLUMNS "new columns insert right of focus, move with Super+Shift+Left, go to either end with Super+Ctrl+Home and End, and close"
xdotool key super+shift+t
cstate '.session_mode == "gnome"' "floating again" || fail G-SCROLL "Super+Shift+T did not leave scroll mode"
pass G-SCROLL "Super+Shift+T makes niri's strip: gaps, the view following focus, the focus mark, presets and focus moves"
sleep 1

# The scroll-mode setting (#1492, #1497): Super+Shift+T saved its last
# switch in org.tuna.shell.wm layout-mode; the key moves the session live,
# and Quick Settings' "Window Layout" tile shows it and sets it.
layout_key() {
    end=$(($(date +%s) + 5))
    until [ "$(gsettings get org.tuna.shell.wm layout-mode)" = "'$1'" ]; do
        [ "$(date +%s)" -lt "$end" ] || return 1
        sleep 0.2
    done
}
layout_key windowed || fail G-SCROLL-SETTING "Super+Shift+T did not save the floating mode: $(gsettings get org.tuna.shell.wm layout-mode)"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate '.session_mode == "scroll"' "scroll from the key" ||
    fail G-SCROLL-SETTING "layout-mode scrolling did not enter scroll mode"
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate '.session_mode == "gnome"' "floating from the key" ||
    fail G-SCROLL-SETTING "layout-mode windowed did not leave scroll mode"
xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-scrolling.json" 20 --press "Window Layout" ||
    fail G-SCROLL-SETTING "could not press the Window Layout quick-settings tile"
cstate '.session_mode == "scroll"' "scroll from quick settings" ||
    fail G-SCROLL-SETTING "the Window Layout tile did not go back to scroll mode"
layout_key scrolling || fail G-SCROLL-SETTING "the Window Layout tile did not set the key"
sleep 1
scrot "$ARTIFACTS/24o-scroll-quick-settings.png" >/dev/null
xdotool key Escape
sleep 0.5
xdotool key super+shift+t
cstate '.session_mode == "gnome"' "floating after the toggle" ||
    fail G-SCROLL-SETTING "Super+Shift+T did not leave scroll mode after the toggle"
layout_key windowed || fail G-SCROLL-SETTING "Super+Shift+T did not save the floating mode after the toggle"
pass G-SCROLL-SETTING "org.tuna.shell.wm layout-mode moves the session live; Super+Shift+T and the Quick Settings Window Layout tile write it"
sleep 1

# Scripts on the session bus (#2014): org.tuna.Shell.Strip is refused until
# `scripting` is on, then drives this session's strip. Only the probe moves
# or is resized, and focus only visits it and the window it opened beside, so
# closing it leaves the columns, the focus and the stacking as they were.
strip_call() {
    strip_method=$1
    shift
    gdbus call --session --dest org.tuna.Shell.Strip --object-path /org/tuna/Shell/Strip \
        --method "org.tuna.Shell.Strip1.$strip_method" "$@" 2>&1
}
# The compositor reads the key on its own tick: poll until GetLayout's answer
# contains $1.
strip_answers() {
    end=$(($(date +%s) + 10))
    until strip_answer="$(strip_call GetLayout)"; case $strip_answer in *"$1"*) true ;; *) false ;; esac; do
        [ "$(date +%s)" -lt "$end" ] || return 1
        sleep 0.2
    done
}
strip_do() {
    strip_want=$1
    shift
    strip_answer="$(strip_call "$@")" || true
    [ "$strip_answer" = "($strip_want,)" ] ||
        fail G-SCROLL-SCRIPTING "$* answered $strip_answer, not $strip_want"
}
# GetLayout satisfies the jq filter $1, where $probe and $parent are windows.
strip_layout_is() {
    strip_answer="$(strip_call GetLayout)" || true
    printf '%s\n' "$strip_answer" | sed -n "s/^('\(.*\)',)$/\1/p" |
        jq -e --argjson probe "$strip_probe" --argjson parent "$strip_parent" "$1" >/dev/null ||
        fail G-SCROLL-SCRIPTING "$2: GetLayout answered $strip_answer"
}
# RunAction runs a binding by its key name, as its chord does.
strip_run() {
    strip_answer="$(strip_call RunAction org.tuna.shell.strip.keybindings "$1")" || true
    [ "$strip_answer" = "()" ] ||
        fail G-SCROLL-SCRIPTING "RunAction $1 answered $strip_answer, not ()"
}
strip_run_refused() {
    strip_answer="$(strip_call RunAction "$1" "$2")" || true
    case $strip_answer in *"org.tuna.Shell.Strip.Error.$3"*) true ;; *)
        fail G-SCROLL-SCRIPTING "RunAction $2 answered $strip_answer, not $3" ;;
    esac
}
strip_answers "org.tuna.Shell.Strip.Error.Disabled" ||
    fail G-SCROLL-SCRIPTING "GetLayout with the key off answered $strip_answer, not Disabled"
tuna_gsettings_set org.tuna.shell.strip scripting true
strip_answers "('null',)" ||
    fail G-SCROLL-SCRIPTING "GetLayout with the key on, outside scroll mode, answered $strip_answer, not null"
strip_do false FocusColumnLeft
strip_run_refused org.tuna.shell.strip.keybindings focus-column-left WrongLayout
strip_run_refused org.tuna.shell.strip.keybindings no-such-key UnknownAction
strip_run_refused org.tuna.shell.keybindings no-such-key UnknownAction
strip_run_refused org.tuna.shell.keybindings toggle-mosaic-float WrongLayout
strip_run_refused org.tuna.shell.keybindings toggle-floating-layer WrongLayout
strip_run_refused org.tuna.shell.clipboard no-such-key UnknownAction
strip_run_refused org.tuna.shell.mosaic.actions focus-left WrongLayout
strip_run_refused org.tuna.shell.mosaic.actions no-such-key UnknownAction
strip_run_refused org.tuna.shell.wm.actions no-such-key UnknownAction
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate '.session_mode == "scroll"' "scroll mode for scripts" ||
    fail G-SCROLL-SCRIPTING "layout-mode scrolling did not enter scroll mode"
strip_parent="$(jq -r .focused "$CSTATE")"
strip_count="$(jq '.windows | length' "$CSTATE")"
WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" Scripted '#00a040' >"$ARTIFACTS/strip-script.log" 2>&1 &
SCROLL_PROBE_PID=$!
cstate "(.windows | length) == $((strip_count + 1)) and .focused_app_id == \"tuna-test-scripted\"" "strip script window" ||
    fail G-SCROLL-SCRIPTING "the probe window did not open focused"
strip_probe="$(jq -r .focused "$CSTATE")"
sleep 1
strip_layout_is '(.columns | length) >= 2 and .columns[.focused_column].windows == [$probe] and
    (.columns[.focused_column - 1].windows | index($parent)) != null' "the probe is not the focused column right of its parent"
strip_do true FocusColumnLeft
strip_layout_is '.columns[.focused_column].windows | index($parent) != null' "FocusColumnLeft did not focus the parent"
cstate ".focused == $strip_parent" "script focused the parent" ||
    fail G-SCROLL-SCRIPTING "the session's focus did not follow FocusColumnLeft"
strip_do true FocusColumnRight
strip_layout_is '.columns[.focused_column].windows == [$probe]' "FocusColumnRight did not focus the probe"
strip_run focus-column-left
strip_layout_is '.columns[.focused_column].windows | index($parent) != null' "RunAction focus-column-left did not focus the parent"
strip_run focus-column-right
strip_layout_is '.columns[.focused_column].windows == [$probe]' "RunAction focus-column-right did not focus the probe"
# The layout switch runs by name too, and back again as Super+Shift+T does.
strip_answer="$(strip_call RunAction org.tuna.shell.wm.actions toggle-scrolling)" || true
[ "$strip_answer" = "()" ] ||
    fail G-SCROLL-SCRIPTING "RunAction toggle-scrolling answered $strip_answer, not ()"
cstate '.session_mode != "scroll"' "layout toggled by name" ||
    fail G-SCROLL-SCRIPTING "RunAction toggle-scrolling did not leave scroll mode"
strip_run_refused org.tuna.shell.strip.keybindings focus-column-left WrongLayout
strip_answer="$(strip_call RunAction org.tuna.shell.wm.actions set-layout-scrolling)" || true
[ "$strip_answer" = "()" ] ||
    fail G-SCROLL-SCRIPTING "RunAction set-layout-scrolling answered $strip_answer, not ()"
cstate '.session_mode == "scroll"' "scroll mode set by name" ||
    fail G-SCROLL-SCRIPTING "RunAction set-layout-scrolling did not enter scroll mode"
strip_do true MoveColumnLeft
strip_layout_is '.columns[.focused_column].windows == [$probe] and
    (.columns[.focused_column + 1].windows | index($parent)) != null' "MoveColumnLeft did not move the probe"
# As a script does: right until nothing changes.
strip_moves=0
while strip_answer="$(strip_call MoveColumnRight)" && [ "$strip_answer" = "(true,)" ]; do
    strip_moves=$((strip_moves + 1))
    [ "$strip_moves" -le "$strip_count" ] ||
        fail G-SCROLL-SCRIPTING "MoveColumnRight still answers true after $strip_moves moves in a strip of $((strip_count + 1)) windows"
done
{ [ "$strip_answer" = "(false,)" ] && [ "$strip_moves" -ge 1 ]; } ||
    fail G-SCROLL-SCRIPTING "MoveColumnRight answered $strip_answer after $strip_moves moves"
strip_do false FocusColumnRight
strip_layout_is '.focused_column == (.columns | length) - 1 and .columns[-1].windows == [$probe]' "the probe is not the last column, focused"
strip_width="$(strip_call GetLayout | sed -n "s/^('\(.*\)',)$/\1/p" | jq '.columns[-1].width - 40')"
strip_do true SetColumnWidth "$strip_width"
strip_do false SetColumnWidth "$strip_width"
strip_layout_is ".columns[-1].width == $strip_width" "SetColumnWidth did not make the probe $strip_width wide"
cstate ".focused == $strip_probe and .focused_rect[2] == $strip_width" "probe resized" ||
    fail G-SCROLL-SCRIPTING "the window did not follow SetColumnWidth $strip_width: $(jq -c .focused_rect "$CSTATE")"
kill "$SCROLL_PROBE_PID" 2>/dev/null || true
SCROLL_PROBE_PID=""
cstate "(.windows | length) == $strip_count and .focused == $strip_parent" "strip script window closed" ||
    fail G-SCROLL-SCRIPTING "closing the probe did not give its parent the focus back"
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate '.session_mode == "gnome"' "floating after the scripts" ||
    fail G-SCROLL-SCRIPTING "layout-mode windowed did not leave scroll mode"
tuna_gsettings_reset org.tuna.shell.strip scripting
strip_answers "org.tuna.Shell.Strip.Error.Disabled" ||
    fail G-SCROLL-SCRIPTING "GetLayout with the key off again answered $strip_answer, not Disabled"
pass G-SCROLL-SCRIPTING "with org.tuna.shell.strip scripting on, D-Bus calls focus, move and resize the live session's columns and answer false at the strip's end and for an unchanged width; with it off they are refused"
sleep 1

# The Window Layout tile (#2016): its menu picks Mosaic, which closes the
# panel, and presses then go to Windowed and back to Mosaic, not to the
# scroll mode used before it.
qs_layout_press() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-window-layout.json" 20 --press "$1" ||
        fail G-QS-WINDOW-LAYOUT "could not press $1"
}
xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
sleep 2
qs_layout_press "Window Layout Menu"
a11y_until "$ARTIFACTS/a11y-window-layout-menu.json" \
    '[.[] | select(.showing and (.role | test("button")) and (.name == "Windowed" or .name == "Mosaic" or .name == "Scrolling")) | .name] == ["Windowed", "Mosaic", "Scrolling"]' ||
    fail G-QS-WINDOW-LAYOUT "the menu does not list Windowed, Mosaic and Scrolling"
scrot "$ARTIFACTS/24o-window-layout-menu.png" >/dev/null
qs_layout_press "Mosaic"
layout_key mosaic || fail G-QS-WINDOW-LAYOUT "the Mosaic item did not set the key"
cstate '.mosaic.active and .session_mode == "gnome"' "mosaic from quick settings" ||
    fail G-QS-WINDOW-LAYOUT "the Mosaic item did not start Mosaic"
a11y_until "$ARTIFACTS/a11y-window-layout-closed.json" 'any(.[]; .showing and .name == "Window Layout") | not' ||
    fail G-QS-WINDOW-LAYOUT "choosing a layout did not close the panel"
xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
sleep 2
qs_layout_press "Window Layout"
layout_key windowed || fail G-QS-WINDOW-LAYOUT "pressing the tile did not go back to Windowed"
qs_layout_press "Window Layout"
layout_key mosaic || fail G-QS-WINDOW-LAYOUT "pressing the tile again did not go back to Mosaic"
qs_layout_press "Window Layout"
layout_key windowed || fail G-QS-WINDOW-LAYOUT "the tile did not leave Mosaic"
cstate '.mosaic.active | not' "mosaic off from quick settings" ||
    fail G-QS-WINDOW-LAYOUT "Windowed did not stop Mosaic"
# The menu's last item opens the Extensions window's page (#2017). A
# stand-in records how it was launched; the page itself is proved by
# `cargo test -p tuna-extensions-app --test extension_settings`.
cat >"$ARTIFACTS/bin/tuna-extensions" <<EXTENSIONS
#!/bin/sh
printf '%s\n' "\$*" >>"$ARTIFACTS/window-layout-settings-calls"
EXTENSIONS
chmod +x "$ARTIFACTS/bin/tuna-extensions"
qs_layout_press "Window Layout Menu"
a11y_until "$ARTIFACTS/a11y-window-layout-settings.json" \
    'any(.[]; .showing and (.role | test("button")) and .name == "Window Layout Settings")' ||
    fail G-QS-WINDOW-LAYOUT "the menu has no Window Layout Settings"
qs_layout_press "Window Layout Settings"
settings_end=$(($(date +%s) + 5))
until [ "$(cat "$ARTIFACTS/window-layout-settings-calls" 2>/dev/null)" = "--extension=builtin:window-layout" ]; do
    [ "$(date +%s)" -lt "$settings_end" ] ||
        fail G-QS-WINDOW-LAYOUT "Window Layout Settings did not open its page: $(cat "$ARTIFACTS/window-layout-settings-calls" 2>&1)"
    sleep 0.2
done
a11y_until "$ARTIFACTS/a11y-window-layout-closed.json" 'any(.[]; .showing and .name == "Window Layout") | not' ||
    fail G-QS-WINDOW-LAYOUT "Window Layout Settings did not close the panel"
rm "$ARTIFACTS/bin/tuna-extensions"
tuna_gsettings_reset org.tuna.shell.wm last-selected-layout-mode
pass G-QS-WINDOW-LAYOUT "the Window Layout tile's menu picks Mosaic and opens its settings page; pressing it switches between Windowed and Mosaic"
sleep 1

# The Scrolling tour (#2015), started from the same menu. Its card names the
# current step, which goes on when the compositor reports it done, and never
# takes the keyboard. It practises on two windows of its own on an empty
# workspace, and leaves the user's window where it is. The shortcuts
# overlay's footer button starts it too.
tour_start() {
    xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
    sleep 2
    for tour_item in "Window Layout Menu" "Take the Scrolling Tour"; do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-scroll-tour.json" 20 --press "$tour_item" ||
            fail G-SCROLL-TOUR "could not press $tour_item"
    done
    tour_started "the menu item"
}
# The tour that $1 started is up.
tour_started() {
    # Two new windows on the active workspace, which is not the user's; one
    # of them has the focus, not the card.
    cstate ".session_mode == \"scroll\" and .active_workspace != $tour_ws and
        ([.layers[] | select(.namespace == \"tuna-layout-tour\")] | length) == 1 and
        (.active_workspace as \$there | [.windows[] | select(.id as \$id | $tour_ids | index(\$id) | not)] as \$new |
            (\$new | length) == 2 and all(\$new[]; .workspace == \$there) and
            (.focused as \$focused | any(\$new[]; .id == \$focused))) and
        any(.windows[]; .id == $tour_window and .workspace == $tour_ws)" "tour started" ||
        fail G-SCROLL-TOUR "$1 did not turn Scrolling on, show one card and open two practice windows on an empty workspace, leaving window $tour_window on its own"
    a11y_until "$ARTIFACTS/a11y-scroll-tour-windows.json" \
        'any(.[]; .showing and .name == "Practice Window 1") and any(.[]; .showing and .name == "Practice Window 2") and
            any(.[]; .showing and .name == "This tour opens two practice windows on an empty workspace.")' ||
        fail G-SCROLL-TOUR "the practice windows are not named, or the card does not say the tour uses them"
}
# The card is at step $1, whose prompt starts with $2.
tour_step() {
    a11y_until "$ARTIFACTS/a11y-scroll-tour-$1.json" \
        "any(.[]; .showing and .name == \"Step $1 of 12\") and any(.[]; .showing and (.name | startswith(\"$2\"))) and
            any(.[]; .showing and (.role | test(\"button\")) and .name == \"Skip the Scrolling Tour\")" ||
        fail G-SCROLL-TOUR "the card does not show step $1, \"$2\", and Skip"
}
# The tour ended by $1, leaving $2 windows: the practice ones are gone, and
# the user is back on their workspace and window.
tour_gone() {
    cstate '.session_mode == "gnome" and all(.layers[]; .namespace != "tuna-layout-tour")' "tour closed by $1" ||
        fail G-SCROLL-TOUR "$1 did not close the card and leave scroll mode"
    layout_key windowed || fail G-SCROLL-TOUR "$1 did not set the layout back to Windowed"
    cstate "(.windows | length) == $2 and .active_workspace == $tour_ws and .focused == $tour_window" "back after $1" ||
        fail G-SCROLL-TOUR "$1 did not close the practice windows and go back to window $tour_window on workspace $tour_ws"
}
cstate '.session_mode == "gnome" and .focused != null' "windowed before the tour" ||
    fail G-SCROLL-TOUR "no focused window in the Windowed layout to start from"
tour_window="$(jq -r .focused "$CSTATE")"
tour_ws="$(jq -r .active_workspace "$CSTATE")"
tour_ids="$(jq -c '[.windows[].id]' "$CSTATE")"
tour_count="$(jq '.windows | length' "$CSTATE")"
tuna_gsettings_reset org.tuna.shell.wm scrolling-tour-offer
tour_start
# Taken from the menu with no offer made: it counts as the answer.
[ "$(gsettings get org.tuna.shell.wm scrolling-tour-offer)" = "'tour'" ] ||
    fail G-SCROLL-TOUR "starting the tour did not answer its offer: $(gsettings get org.tuna.shell.wm scrolling-tour-offer)"
tour_step 1 "Open a window: Super+Enter"
scrot -o "$ARTIFACTS/24o-scroll-tour.png" >/dev/null
tour_practice="$(jq -r .focused "$CSTATE")"
# The shortcut the card names, on a practice window, which has no app.
xdotool key super+Return
cstate "(.windows | length) == $((tour_count + 3)) and .focused != $tour_practice and
    (.focused as \$new | $tour_ids | index(\$new) | not)" "third practice window" ||
    fail G-SCROLL-TOUR "Super+Return on a practice window opened no window"
a11y_until "$ARTIFACTS/a11y-scroll-tour-third.json" 'any(.[]; .showing and .name == "Practice Window 3")' ||
    fail G-SCROLL-TOUR "Super+Return did not open a third practice window"
tour_step 2 "Focus the column to the left or right"
# It opened right of the column that was focused.
xdotool key super+Left
cstate ".focused == $tour_practice" "column on the left focused" ||
    fail G-SCROLL-TOUR "Super+Left did not focus the column on the left"
tour_step 3 "Move the column left or right"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-scroll-tour.json" 20 --press "Skip the Scrolling Tour" ||
    fail G-SCROLL-TOUR "could not press Skip"
tour_gone "Skip" "$tour_count"
tour_start
tour_step 1 "Open a window"
xdotool key super+shift+t
tour_gone "Super+Shift+T" "$tour_count"
xdotool key Super_L
cstate '.overview_open' "overview for the tour search" ||
    fail G-TOUR-SEARCH "the overview did not open"
xdotool type --delay 40 "scrolling tour"
a11y_until "$ARTIFACTS/a11y-tour-search.json" \
    'any(.[]; .showing and .name == "Scrolling Tour") and all(.[]; (.showing and .name == "Mosaic Tour") | not)' ||
    fail G-TOUR-SEARCH "typing scrolling tour in the overview did not list the Scrolling Tour alone"
scrot -o "$ARTIFACTS/24o-tour-search.png" >/dev/null
xdotool key Return
tour_started "the overview search"
tour_step 1 "Open a window"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-scroll-tour.json" 20 --press "Skip the Scrolling Tour" ||
    fail G-TOUR-SEARCH "could not press Skip"
tour_gone "Skip after the overview search" "$tour_count"
pass G-TOUR-SEARCH "typing scrolling tour in the overview lists the Scrolling Tour, and Return on it turns Scrolling on and shows the tour's card; Skip puts the layout back"
# From the shortcuts overlay, by keyboard alone: Shift+Tab goes from the
# search entry round to the footer's button.
tour_from_overlay() {
    # A failure keeps where Super+? got to (#3084): the compositor's grab, the
    # shell's binding, the overlay.
    tour_overlay_fail() {
        scrot -o "$ARTIFACTS/24o-scroll-tour-shortcuts.png" >/dev/null || true
        grep -E 'accelerator|keybindings:|show-keyboard-shortcuts key|shortcuts overlay|session mode now' "$LOG" |
            tail -40 >"$ARTIFACTS/scroll-tour-overlay-keys.log" || true
        cat "$ARTIFACTS/scroll-tour-overlay-keys.log" >&2
        notify_fail G-SCROLL-TOUR "$1"
    }
    overlay_mark="$(log_mark)"
    xdotool key super+question
    # Apart from the button (#3084): a key that opened nothing is another fault.
    cstate 'any(.layers[]; .namespace == "tuna-shortcuts")' "shortcuts overlay for the tour" || {
        # Which step was lost (#2980): the key or the opening.
        overlay_keys="$(tail -c +"$((overlay_mark + 1))" "$LOG" | grep -c 'show-keyboard-shortcuts key' || true)"
        overlay_opens="$(tail -c +"$((overlay_mark + 1))" "$LOG" | grep -c 'keyboard shortcuts overlay open' || true)"
        tour_overlay_fail "Super+? did not open the shortcuts overlay (since Super+?: key lines $overlay_keys, open lines $overlay_opens)"
    }
    a11y_until "$ARTIFACTS/a11y-scroll-tour-shortcuts.json" \
        'any(.[]; .showing and .name == "Keyboard Shortcuts") and any(.[]; .showing and .name == "Take the Scrolling Tour")' || {
        overlay_keys="$(tail -c +"$((overlay_mark + 1))" "$LOG" | grep -c 'show-keyboard-shortcuts key' || true)"
        overlay_opens="$(tail -c +"$((overlay_mark + 1))" "$LOG" | grep -c 'keyboard shortcuts overlay open' || true)"
        overlay_title="$(jq 'any(.[]; .showing and .name == "Keyboard Shortcuts")' "$ARTIFACTS/a11y-scroll-tour-shortcuts.json" || true)"
        overlay_button="$(jq 'any(.[]; .showing and .name == "Take the Scrolling Tour")' "$ARTIFACTS/a11y-scroll-tour-shortcuts.json" || true)"
        tour_overlay_fail "the shortcuts overlay does not show Take the Scrolling Tour (since Super+?: key lines $overlay_keys, open lines $overlay_opens, Keyboard Shortcuts showing $overlay_title, button showing $overlay_button)"
    }
    xdotool key shift+Tab
    a11y_until "$ARTIFACTS/a11y-scroll-tour-shortcuts-focus.json" \
        'any(.[]; .name == "Take the Scrolling Tour" and .focused)' ||
        fail G-SCROLL-TOUR "Shift+Tab did not focus the overlay's Take the Scrolling Tour"
    scrot -o "$ARTIFACTS/24o-scroll-tour-shortcuts.png" >/dev/null
    xdotool key Return
    cstate 'all(.layers[]; .namespace != "tuna-shortcuts")' "shortcuts overlay closed for the tour" ||
        fail G-SCROLL-TOUR "Take the Scrolling Tour did not close the shortcuts overlay"
    tour_started "the shortcuts overlay"
}
tour_from_overlay
tour_step 1 "Open a window"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-scroll-tour.json" 20 --press "Skip the Scrolling Tour" ||
    fail G-SCROLL-TOUR "could not press Skip"
tour_gone "Skip after the overlay" "$tour_count"
# The whole tour by keyboard alone, from the overlay to its last step. Each
# key is a default of the row the card names (SCROLLING in layout_tour.rs).
# A step is pressed only once the card shows it.
tour_places="$(jq -c '[.windows[] | {id, workspace}] | sort_by(.id)' "$CSTATE")"
tour_from_overlay
tour_step 1 "Open a window"
tour_practice="$(jq -r .focused "$CSTATE")"
xdotool key super+Return
cstate "(.windows | length) == $((tour_count + 3)) and .focused != $tour_practice" "third window for the whole tour" ||
    fail G-SCROLL-TOUR "Super+Return opened no window in the whole tour"
tour_step 2 "Focus the column to the left or right"
xdotool key super+Left
cstate ".focused == $tour_practice" "left column in the whole tour" ||
    fail G-SCROLL-TOUR "Super+Left did not focus the column on the left"
tour_step 3 "Move the column left or right"
# The third window is to its right, so there is room that way.
tour_order="$(column_order)"
xdotool key super+shift+Right
cstate ".focused == $tour_practice and $COLUMN_ORDER != $tour_order" "column moved" ||
    fail G-SCROLL-TOUR "Super+Shift+Right did not move the column: $tour_order then $(column_order)"
tour_step 4 "Step the column through its widths"
tour_width="$(jq '.focused_rect[2]' "$CSTATE")"
xdotool key super+r
cstate ".focused_rect[2] != $tour_width" "width cycled" ||
    fail G-SCROLL-TOUR "Super+R did not change the column's width from $tour_width"
tour_step 5 "Make the column a little wider or narrower"
tour_width="$(jq '.focused_rect[2]' "$CSTATE")"
xdotool key super+equal
cstate ".focused_rect[2] > $tour_width" "column grown" ||
    fail G-SCROLL-TOUR "Super+= did not widen the column from $tour_width"
tour_step 6 "Put two windows in one column"
# From the first column, which has one to its right to take from.
xdotool key super+Home
cstate ".focused == ($COLUMN_ORDER | first)" "first column focused" ||
    fail G-SCROLL-TOUR "Super+Home did not focus the first column: $(column_order)"
tour_moved="$(jq -r .focused "$CSTATE")"
tour_next="$(column_order | jq '.[1]')"
xdotool key super+i
cstate ".focused == $tour_moved and (.focused_rect[0] as \$x | any(.windows[]; .id == $tour_next and .rect[0] == \$x))" "two windows in one column" ||
    fail G-SCROLL-TOUR "Super+I did not take window $tour_next into the column"
tour_step 7 "Take a window out of the column"
xdotool key super+o
cstate ".focused == $tour_moved and (.focused_rect[0] as \$x | any(.windows[]; .id == $tour_next and .rect[0] != \$x))" "window out of the column" ||
    fail G-SCROLL-TOUR "Super+O did not move window $tour_next out of the column"
tour_step 8 "Slide the view along the strip"
# Three columns, the first two over half the screen, leave room to slide.
tour_offset="$(jq .strip_offset "$CSTATE")"
xdotool key super+bracketright
cstate ".focused == $tour_moved and .strip_offset > $tour_offset" "view slid" ||
    fail G-SCROLL-TOUR "Super+] did not slide the view from $tour_offset"
tour_step 9 "Switch to another workspace"
tour_there="$(jq .active_workspace "$CSTATE")"
# Up to the user's, where the card asks them back before they move a window
# of their own (#3889).
xdotool key super+Page_Up
cstate ".active_workspace == $tour_ws" "workspace switched" ||
    fail G-SCROLL-TOUR "Super+Page_Up did not switch to the user's workspace $tour_ws"
tour_step 10 "Go back to a practice window first: Super+"
xdotool key super+Page_Down
cstate ".active_workspace == $tour_there and .focused == $tour_moved" "back to the practice workspace" ||
    fail G-SCROLL-TOUR "Super+Page_Down did not go back to window $tour_moved on workspace $tour_there"
tour_step 10 "Move the window to another workspace: Super+Alt+Shift+"
xdotool key super+shift+alt+Right
cstate ".focused == $tour_moved and .active_workspace != $tour_there and
    (.active_workspace as \$here | any(.windows[]; .id == $tour_moved and .workspace == \$here))" "window moved to another workspace" ||
    fail G-SCROLL-TOUR "Super+Shift+Alt+Right did not move window $tour_moved to another workspace"
tour_step 11 "Open the overview"
xdotool key Super_L
cstate '.overview_open' "tour overview" || fail G-SCROLL-TOUR "Super did not open the overview"
tour_step 12 "Turn Scrolling off"
xdotool key Escape
cstate '.overview_open | not' "tour overview closed" || fail G-SCROLL-TOUR "Escape did not close the overview"
xdotool key super+shift+t
# The practice window moved away in step 10 goes too.
tour_gone "the last step" "$tour_count"
cstate "([.windows[] | {id, workspace}] | sort_by(.id)) == $tour_places" "user windows in place" ||
    fail G-SCROLL-TOUR "the whole tour moved a user window: $tour_places then $(jq -c '[.windows[] | {id, workspace}]' "$CSTATE")"
tuna_gsettings_reset org.tuna.shell.wm last-selected-layout-mode
pass G-SCROLL-TOUR "Take the Scrolling Tour turns Scrolling on and opens two practice windows on an empty workspace, with one card; starting it answers the offer; Super+Return opens a third practice window and, with Super+Left, moves it on; Skip and Super+Shift+T close the practice windows, go back to Windowed and to the user's workspace and window; the shortcuts overlay's button, reached by keyboard, closes the overlay and starts it too; by keyboard alone all 12 steps go on in turn to the end, step 10 asking the user back from their own workspace first, which closes every practice window and leaves the user's windows where they were"
sleep 1

# The offer of the tour (#2015), made once, on the first switch to Scrolling.
tour_offer_scrolling() {
    tuna_gsettings_set org.tuna.shell.wm layout-mode "$1"
    cstate ".session_mode == \"$2\"" "tour offer $1" ||
        fail G-SCROLL-TOUR-OFFER "layout-mode $1 did not reach the compositor"
}
tuna_gsettings_reset org.tuna.shell.wm scrolling-tour-offer
tour_offer_scrolling scrolling scroll
cstate ".focused == $tour_window and ([.layers[] | select(.namespace == \"tuna-layout-tour\")] | length) == 1" "tour offered" ||
    fail G-SCROLL-TOUR-OFFER "turning Scrolling on did not show one card and leave window $tour_window focused"
a11y_until "$ARTIFACTS/a11y-scroll-tour-offer.json" \
    '[.[] | select(.showing and (.role | test("button")) and (.name == "Start the Scrolling Tour" or .name == "Skip the Scrolling Tour")) | .name] | sort == ["Skip the Scrolling Tour", "Start the Scrolling Tour"]' ||
    fail G-SCROLL-TOUR-OFFER "the card does not have Take the tour and Skip"
a11y_until "$ARTIFACTS/a11y-scroll-tour-offer-note.json" \
    'any(.[]; .showing and .name == "This tour opens two practice windows on an empty workspace.")' ||
    fail G-SCROLL-TOUR-OFFER "the offer does not say the tour uses practice windows"
cstate "(.windows | length) == $tour_count and .active_workspace == $tour_ws" "offer alone" ||
    fail G-SCROLL-TOUR-OFFER "the offer opened a window or left the workspace before it was taken"
scrot -o "$ARTIFACTS/24o-scroll-tour-offer.png" >/dev/null
# The offer's note follows the workspaces. A fixed number without the empty
# last one, which moves no window, leaves none to practise on.
tour_fixed="$(($(jq '.workspaces | length' "$CSTATE") - 1))"
tuna_gsettings_set org.gnome.desktop.wm.preferences num-workspaces "$tour_fixed"
tuna_gsettings_set org.gnome.mutter dynamic-workspaces false
a11y_until "$ARTIFACTS/a11y-scroll-tour-offer-own.json" \
    'any(.[]; .showing and .name == "This tour uses your own open windows.")' ||
    fail G-SCROLL-TOUR-OFFER "with no empty workspace left, the offer does not say the tour uses your own windows"
tuna_gsettings_reset org.gnome.mutter dynamic-workspaces
tuna_gsettings_reset org.gnome.desktop.wm.preferences num-workspaces
a11y_until "$ARTIFACTS/a11y-scroll-tour-offer-practice.json" \
    'any(.[]; .showing and .name == "This tour opens two practice windows on an empty workspace.")' ||
    fail G-SCROLL-TOUR-OFFER "with an empty workspace again, the offer does not say the tour uses practice windows"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-scroll-tour-offer-skip.json" 20 --press "Skip the Scrolling Tour" ||
    fail G-SCROLL-TOUR-OFFER "could not press Skip"
cstate '.session_mode == "scroll" and all(.layers[]; .namespace != "tuna-layout-tour")' "tour offer closed" ||
    fail G-SCROLL-TOUR-OFFER "Skip did not close the card and leave Scrolling on"
[ "$(gsettings get org.tuna.shell.wm scrolling-tour-offer)" = "'skip'" ] ||
    fail G-SCROLL-TOUR-OFFER "Skip was not remembered: $(gsettings get org.tuna.shell.wm scrolling-tour-offer)"
tour_offer_scrolling windowed gnome
tour_offer_scrolling scrolling scroll
sleep 2
cstate 'all(.layers[]; .namespace != "tuna-layout-tour")' "no second offer" ||
    fail G-SCROLL-TOUR-OFFER "the tour was offered a second time"
tour_offer_scrolling windowed gnome
tuna_gsettings_reset org.tuna.shell.wm last-selected-layout-mode
pass G-SCROLL-TOUR-OFFER "the first switch to Scrolling offers its tour on one card without taking focus, whose note follows the workspaces; Skip is remembered, leaves Scrolling on, and the next switch offers nothing"
sleep 1

# The Mosaic tour (#2015), started from the same menu. Super+Return, which
# is scroll mode's key, opens its windows while it runs.
tuna_gsettings_reset org.tuna.shell.wm mosaic-tour-offer
tour_count="$(jq '.windows | length' "$CSTATE")"
tour_window="$(jq -r .focused "$CSTATE")"
tour_ws="$(jq -r .active_workspace "$CSTATE")"
tour_ids="$(jq -c '[.windows[].id]' "$CSTATE")"
xdotool mousemove --window "$WID" $((WIDTH - 50)) 16 click 1
sleep 2
for tour_item in "Window Layout Menu" "Take the Mosaic Tour"; do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-mosaic-tour.json" 20 --press "$tour_item" ||
        fail G-MOSAIC-TOUR "could not press $tour_item"
done
cstate ".mosaic.active and .active_workspace != $tour_ws and
    ([.layers[] | select(.namespace == \"tuna-layout-tour\")] | length) == 1 and
    (.active_workspace as \$there | [.windows[] | select(.id as \$id | $tour_ids | index(\$id) | not)] as \$new |
        (\$new | length) == 2 and all(\$new[]; .workspace == \$there) and
        (.focused as \$focused | any(\$new[]; .id == \$focused)))" "Mosaic tour started" ||
    fail G-MOSAIC-TOUR "the menu item did not turn Mosaic on, show one card and open two practice windows on an empty workspace"
a11y_until "$ARTIFACTS/a11y-mosaic-tour-1.json" \
    'any(.[]; .showing and .name == "Mosaic Tour") and any(.[]; .showing and .name == "Step 1 of 5") and
        any(.[]; .showing and (.name | startswith("Open a window and watch the windows arrange: Super+Enter"))) and
        any(.[]; .showing and (.role | test("button")) and .name == "Skip the Mosaic Tour") and
        any(.[]; .showing and .name == "Practice Window 1") and any(.[]; .showing and .name == "Practice Window 2")' ||
    fail G-MOSAIC-TOUR "the card does not show the Mosaic tour's first step and Skip beside the practice windows"
[ "$(gsettings get org.tuna.shell.wm mosaic-tour-offer)" = "'tour'" ] ||
    fail G-MOSAIC-TOUR "starting the tour was not remembered: $(gsettings get org.tuna.shell.wm mosaic-tour-offer)"
scrot -o "$ARTIFACTS/24o-mosaic-tour.png" >/dev/null
xdotool key super+Return
cstate "(.windows | length) == $((tour_count + 3))" "third practice window in Mosaic" ||
    fail G-MOSAIC-TOUR "Super+Return on a practice window opened no window"
a11y_until "$ARTIFACTS/a11y-mosaic-tour-2.json" \
    'any(.[]; .showing and .name == "Step 2 of 5") and any(.[]; .showing and (.name | startswith("Close a window")))' ||
    fail G-MOSAIC-TOUR "opening a window did not move the card to step 2"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-mosaic-tour.json" 20 --press "Skip the Mosaic Tour" ||
    fail G-MOSAIC-TOUR "could not press Skip"
cstate '(.mosaic.active | not) and .session_mode == "gnome" and all(.layers[]; .namespace != "tuna-layout-tour")' "Mosaic tour closed" ||
    fail G-MOSAIC-TOUR "Skip did not close the card and leave Mosaic"
layout_key windowed || fail G-MOSAIC-TOUR "Skip did not set the layout back to Windowed"
cstate "(.windows | length) == $tour_count and .active_workspace == $tour_ws and .focused == $tour_window" "back after the Mosaic tour" ||
    fail G-MOSAIC-TOUR "Skip did not close the practice windows and go back to window $tour_window on workspace $tour_ws"
tuna_gsettings_reset org.tuna.shell.wm last-selected-layout-mode
pass G-MOSAIC-TOUR "Take the Mosaic Tour turns Mosaic on and opens two practice windows on an empty workspace, with one card; Super+Return opens a third and moves the card to step 2; Skip closes the practice windows and goes back to Windowed and to the user's workspace and window"
sleep 1

# The offer of Mosaic's tour (#2015), made once, on the first switch to Mosaic.
tour_offer_mosaic() {
    tuna_gsettings_set org.tuna.shell.wm layout-mode "$1"
    cstate ".mosaic.active == $2" "Mosaic tour offer $1" ||
        fail G-MOSAIC-TOUR-OFFER "layout-mode $1 did not reach the compositor"
}
tuna_gsettings_reset org.tuna.shell.wm mosaic-tour-offer
tour_offer_mosaic mosaic true
cstate ".focused == $tour_window and ([.layers[] | select(.namespace == \"tuna-layout-tour\")] | length) == 1" "Mosaic tour offered" ||
    fail G-MOSAIC-TOUR-OFFER "turning Mosaic on did not show one card and leave window $tour_window focused"
a11y_until "$ARTIFACTS/a11y-mosaic-tour-offer.json" \
    '[.[] | select(.showing and (.role | test("button")) and (.name == "Start the Mosaic Tour" or .name == "Skip the Mosaic Tour")) | .name] | sort == ["Skip the Mosaic Tour", "Start the Mosaic Tour"]' ||
    fail G-MOSAIC-TOUR-OFFER "the card does not have Take the tour and Skip"
scrot -o "$ARTIFACTS/24o-mosaic-tour-offer.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-mosaic-tour-offer-skip.json" 20 --press "Skip the Mosaic Tour" ||
    fail G-MOSAIC-TOUR-OFFER "could not press Skip"
cstate '.mosaic.active and all(.layers[]; .namespace != "tuna-layout-tour")' "Mosaic tour offer closed" ||
    fail G-MOSAIC-TOUR-OFFER "Skip did not close the card and leave Mosaic on"
[ "$(gsettings get org.tuna.shell.wm mosaic-tour-offer)" = "'skip'" ] ||
    fail G-MOSAIC-TOUR-OFFER "Skip was not remembered: $(gsettings get org.tuna.shell.wm mosaic-tour-offer)"
tour_offer_mosaic windowed false
tour_offer_mosaic mosaic true
sleep 2
cstate 'all(.layers[]; .namespace != "tuna-layout-tour")' "no second Mosaic offer" ||
    fail G-MOSAIC-TOUR-OFFER "the tour was offered a second time"
tour_offer_mosaic windowed false
# Taken from the card, with Mosaic already on: no setting changes, and the
# tour still grabs Super+Return, and gives it back when it ends.
tuna_gsettings_reset org.tuna.shell.wm mosaic-tour-offer
tour_offer_mosaic mosaic true
a11y_until "$ARTIFACTS/a11y-mosaic-tour-offer-again.json" 'any(.[]; .showing and .name == "Start the Mosaic Tour")' ||
    fail G-MOSAIC-TOUR-OFFER "the reset offer was not made again"
tour_grabs="$(grep -o 'tuna-shell-gtk: keybindings: [0-9]* grabs' "$LOG" | tail -1 | tr -dc '0-9')"
tour_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-mosaic-tour-offer-take.json" 20 --press "Start the Mosaic Tour" ||
    fail G-MOSAIC-TOUR-OFFER "could not press Start the Mosaic Tour"
cstate ".mosaic.active and .active_workspace != $tour_ws and (.windows | length) == $((tour_count + 2))" "Mosaic tour from the offer" ||
    fail G-MOSAIC-TOUR-OFFER "Take the tour did not open two practice windows on an empty workspace"
a11y_until "$ARTIFACTS/a11y-mosaic-tour-taken.json" \
    'any(.[]; .showing and .name == "Step 1 of 5") and
        any(.[]; .showing and .name == "Practice Window 1") and any(.[]; .showing and .name == "Practice Window 2")' ||
    fail G-MOSAIC-TOUR-OFFER "the card from the offer does not show the Mosaic tour's first step"
log_wait "$tour_mark" "tuna-shell-gtk: keybindings: $((tour_grabs + 1)) grabs" 10 ||
    fail G-MOSAIC-TOUR-OFFER "the tour taken from the offer did not grab Super+Return"
sleep 1
xdotool key super+Return
cstate "(.windows | length) == $((tour_count + 3))" "third practice window from the offer" ||
    fail G-MOSAIC-TOUR-OFFER "Super+Return in the tour taken from the offer opened no window"
tour_mark="$(log_mark)"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-mosaic-tour.json" 20 --press "Skip the Mosaic Tour" ||
    fail G-MOSAIC-TOUR-OFFER "could not press Skip in the tour taken from the offer"
cstate ".mosaic.active and all(.layers[]; .namespace != \"tuna-layout-tour\") and
    (.windows | length) == $tour_count and .active_workspace == $tour_ws and .focused == $tour_window" "tour from the offer closed" ||
    fail G-MOSAIC-TOUR-OFFER "Skip did not close the tour taken from the offer and leave Mosaic on"
log_wait "$tour_mark" "tuna-shell-gtk: keybindings: $tour_grabs grabs" 10 ||
    fail G-MOSAIC-TOUR-OFFER "Skip did not give Super+Return back"
tour_offer_mosaic windowed false
# From the shortcuts overlay, by keyboard alone: Shift+Tab goes from the
# search entry to Scrolling's footer button, then to Mosaic's.
xdotool key super+question
a11y_until "$ARTIFACTS/a11y-mosaic-tour-shortcuts.json" \
    'any(.[]; .showing and .name == "Keyboard Shortcuts") and any(.[]; .showing and .name == "Take the Mosaic Tour")' ||
    fail G-MOSAIC-TOUR-OFFER "the shortcuts overlay does not show Take the Mosaic Tour"
xdotool key shift+Tab shift+Tab
a11y_until "$ARTIFACTS/a11y-mosaic-tour-shortcuts-focus.json" \
    'any(.[]; .name == "Take the Mosaic Tour" and .focused)' ||
    fail G-MOSAIC-TOUR-OFFER "Shift+Tab twice did not focus the overlay's Take the Mosaic Tour"
xdotool key Return
cstate ".mosaic.active and .active_workspace != $tour_ws and
    all(.layers[]; .namespace != \"tuna-shortcuts\") and
    ([.layers[] | select(.namespace == \"tuna-layout-tour\")] | length) == 1 and
    (.windows | length) == $((tour_count + 2))" "Mosaic tour from the overlay" ||
    fail G-MOSAIC-TOUR-OFFER "the overlay's button did not close the overlay and start the Mosaic tour"
a11y_until "$ARTIFACTS/a11y-mosaic-tour-overlay.json" 'any(.[]; .showing and .name == "Step 1 of 5")' ||
    fail G-MOSAIC-TOUR-OFFER "the card does not show the Mosaic tour's first step"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-mosaic-tour.json" 20 --press "Skip the Mosaic Tour" ||
    fail G-MOSAIC-TOUR-OFFER "could not press Skip"
cstate '(.mosaic.active | not) and all(.layers[]; .namespace != "tuna-layout-tour")' "tour from the overlay closed" ||
    fail G-MOSAIC-TOUR-OFFER "Skip did not close the card and leave Mosaic"
layout_key windowed || fail G-MOSAIC-TOUR-OFFER "Skip did not set the layout back to Windowed"
cstate "(.windows | length) == $tour_count and .active_workspace == $tour_ws and .focused == $tour_window" "back after the overlay's Mosaic tour" ||
    fail G-MOSAIC-TOUR-OFFER "Skip did not close the practice windows and go back to window $tour_window"
tuna_gsettings_set org.tuna.shell.wm mosaic-tour-offer skip
tuna_gsettings_reset org.tuna.shell.wm last-selected-layout-mode
pass G-MOSAIC-TOUR-OFFER "the first switch to Mosaic offers its tour on one card without taking focus; Skip is remembered, leaves Mosaic on, and the next switch offers nothing; the tour taken from the card grabs Super+Return, which opens a window, and Skip gives it back; the shortcuts overlay's button, reached by keyboard, closes the overlay and starts the Mosaic tour"
sleep 1

# The whole Mosaic tour (#2015) by keyboard alone, from the shortcuts overlay
# to its last step. Each key is a default of the row the card names (MOSAIC in
# layout_tour.rs). A step is pressed only once the card shows it.
# The card and the layout as they are now.
tour_state() {
    printf 'layout-mode %s ' "$(gsettings get org.tuna.shell.wm layout-mode || echo unknown)"
    jq -c '{session_mode, mosaic: .mosaic.active, card: any(.layers[]; .namespace == "tuna-layout-tour"),
        windows: (.windows | length), active_workspace, focused}' "$CSTATE" || echo unknown
}
# For a last step that did not end its tour: which of the two failed, and the
# state $1 from before the step beside the one now (#3337).
tour_end_report() {
    tour_failed="$(jq -r 'any(.layers[]; .namespace == "tuna-layout-tour") as $card
        | (.session_mode != "gnome" or .mosaic.active) as $layout
        | if $card and $layout then "card and layout" elif $card then "card"
          elif $layout then "layout" else "neither by now" end' "$CSTATE" || echo unknown)"
    printf '(failed: %s; before: %s; after: %s)' "$tour_failed" "$1" "$(tour_state)"
}
mosaic_step() {
    a11y_until "$ARTIFACTS/a11y-mosaic-tour-end-$1.json" \
        "any(.[]; .showing and .name == \"Step $1 of 5\") and any(.[]; .showing and (.name | startswith(\"$2\")))" ||
        fail G-MOSAIC-TOUR-END "the card does not show step $1, \"$2\""
}
tour_count="$(jq '.windows | length' "$CSTATE")"
tour_window="$(jq -r .focused "$CSTATE")"
tour_ws="$(jq -r .active_workspace "$CSTATE")"
tour_places="$(jq -c '[.windows[] | {id, workspace, rect}] | sort_by(.id)' "$CSTATE")"
tour_grabs="$(grep -o 'tuna-shell-gtk: keybindings: [0-9]* grabs' "$LOG" | tail -1 | tr -dc '0-9')"
tour_mark="$(log_mark)"
xdotool key super+question
a11y_until "$ARTIFACTS/a11y-mosaic-tour-end-shortcuts.json" \
    'any(.[]; .showing and .name == "Keyboard Shortcuts") and any(.[]; .showing and .name == "Take the Mosaic Tour")' ||
    fail G-MOSAIC-TOUR-END "the shortcuts overlay does not show Take the Mosaic Tour"
xdotool key shift+Tab shift+Tab
a11y_until "$ARTIFACTS/a11y-mosaic-tour-end-focus.json" \
    'any(.[]; .name == "Take the Mosaic Tour" and .focused)' ||
    fail G-MOSAIC-TOUR-END "Shift+Tab twice did not focus the overlay's Take the Mosaic Tour"
xdotool key Return
cstate ".mosaic.active and .active_workspace != $tour_ws and (.windows | length) == $((tour_count + 2))" "whole Mosaic tour started" ||
    fail G-MOSAIC-TOUR-END "the overlay's button did not start the Mosaic tour"
mosaic_step 1 "Open a window and watch the windows arrange: Super+Enter"
log_wait "$tour_mark" "tuna-shell-gtk: keybindings: $((tour_grabs + 1)) grabs" 10 ||
    fail G-MOSAIC-TOUR-END "the tour did not grab Super+Return"
sleep 1
xdotool key super+Return
cstate "(.windows | length) == $((tour_count + 3))" "third window for the whole Mosaic tour" ||
    fail G-MOSAIC-TOUR-END "Super+Return opened no window"
mosaic_step 2 "Close a window"
xdotool key alt+F4
cstate "(.windows | length) == $((tour_count + 2))" "practice window closed" ||
    fail G-MOSAIC-TOUR-END "Alt+F4 closed no window"
mosaic_step 3 "Keep opening windows"
# How many it takes depends on the screen: open until the card goes on.
tour_opened=0
until a11y_until "$ARTIFACTS/a11y-mosaic-tour-end-4.json" 'any(.[]; .showing and .name == "Step 4 of 5")' 3; do
    [ "$tour_opened" -lt 30 ] ||
        fail G-MOSAIC-TOUR-END "$tour_opened more windows all fit"
    tour_opened=$((tour_opened + 1))
    xdotool key super+Return
    cstate "(.windows | length) == $((tour_count + 2 + tour_opened))" "window $tour_opened to overflow" ||
        fail G-MOSAIC-TOUR-END "Super+Return opened no window $tour_opened"
done
mosaic_step 4 "Drag or swap a window to a new place: Super+Ctrl+Shift+"
scrot -o "$ARTIFACTS/24o-mosaic-tour-swap.png" >/dev/null
# The focus is on the window that did not fit, which has no place to swap:
# move to a tiled one, then swap it with whichever neighbour it has.
MOSAIC_TILED='([.mosaic.outputs[].tiled[]])'
for tour_arrow in Left Up Right Down; do
    jq -e ".focused as \$f | $MOSAIC_TILED | index(\$f)" "$CSTATE" >/dev/null && break
    xdotool key "super+ctrl+$tour_arrow"
    cstate ".focused as \$f | $MOSAIC_TILED | index(\$f)" "a tiled window $tour_arrow" 3 && break
done
cstate ".focused as \$f | $MOSAIC_TILED | index(\$f)" "a tiled window focused" ||
    fail G-MOSAIC-TOUR-END "Super+Ctrl+arrows focused no tiled window"
tour_order="$(jq -c "$MOSAIC_TILED" "$CSTATE")"
for tour_arrow in Left Right Up Down; do
    xdotool key "super+ctrl+shift+$tour_arrow"
    # No window that way changes nothing: try the next.
    cstate "$MOSAIC_TILED != $tour_order" "a swap $tour_arrow" 3 && break
done
cstate "$MOSAIC_TILED != $tour_order" "windows swapped" ||
    fail G-MOSAIC-TOUR-END "Super+Ctrl+Shift+arrows swapped no windows: $tour_order"
mosaic_step 5 "Turn Mosaic off"
tour_before="$(tour_state)"
xdotool key super+shift+t
cstate '(.mosaic.active | not) and .session_mode == "gnome" and all(.layers[]; .namespace != "tuna-layout-tour")' "whole Mosaic tour closed" ||
    fail G-MOSAIC-TOUR-END "the last step did not close the card and restore the layout $(tour_end_report "$tour_before")"
layout_key windowed || fail G-MOSAIC-TOUR-END "the last step did not set the layout back to Windowed"
cstate "(.windows | length) == $tour_count and .active_workspace == $tour_ws and .focused == $tour_window" "back after the whole Mosaic tour" ||
    fail G-MOSAIC-TOUR-END "the last step did not close the practice windows and go back to window $tour_window"
cstate "([.windows[] | {id, workspace, rect}] | sort_by(.id)) == $tour_places" "user windows in place" ||
    fail G-MOSAIC-TOUR-END "the whole tour moved a user window: $tour_places then $(jq -c '[.windows[] | {id, workspace, rect}]' "$CSTATE")"
tuna_gsettings_reset org.tuna.shell.wm last-selected-layout-mode
pass G-MOSAIC-TOUR-END "from the shortcuts overlay, by keyboard alone, all 5 steps of the Mosaic tour go on in turn, the drag step with a keyboard swap; the end closes the card and every practice window, restores Windowed and leaves the user's windows where they were"
sleep 1

# The whole Mosaic tour (#2015) with the pointer alone, from the Window
# Layout menu to its last step: no key or chord is sent. Each step is done
# the way the card's pointer text says (MOSAIC in layout_tour.rs).
mtp_gate=G-MOSAIC-TOUR-POINTER
mtp_fail() {
    # What each menu click was aimed at and what came of it: a click that
    # misses fails only at a later wait (#3164).
    if [ -n "${mtp_record:-}" ]; then
        mtp_trace="$(tail -c +"$((mtp_mark + 1))" "$LOG" | grep -a 'qs-trace:' || true)"
        case "$mtp_trace" in
        *'qs-trace: press'*) ;;
        *) mtp_trace="no press reached the popover since the last menu click${mtp_trace:+
$mtp_trace}" ;;
        esac
        printf '%s\n' "$mtp_record" "$mtp_trace" >&2
    fi
    fail "$mtp_gate" "$1"
}
mtp_popups() {
    jq -c '[.layers[] | select(.namespace == "tuna-panel") | .popups[].rect]' "$CSTATE" 2>/dev/null || echo unknown
}
# Click Quick Settings at the point mtp_menu_click found for the button $1,
# keeping a record of the click for mtp_fail.
mtp_recorded_click() {
    mtp_clicks=$((${mtp_clicks:-0} + 1))
    mtp_under="$(jq -r --argjson root "$mtp_root" --argjson x "$mtp_x" --argjson y "$mtp_y" \
        --argjson ox "$mtp_ox" --argjson oy "$mtp_oy" '. as $all
        | ([range($root + 1; length) | select($all[.].depth <= $all[$root].depth)][0] // length) as $end
        | ($x - $ox) as $px | ($y - $oy) as $py
        | [$all[$root:$end][] | select(.showing and .bounds != null and .bounds[2] > 0)
            | select($px >= .bounds[0] and $px < .bounds[0] + .bounds[2] and $py >= .bounds[1] and $py < .bounds[1] + .bounds[3])]
        | last | if . == null then "nothing" else "\(.role) \(.name | tojson) \(.bounds | tojson)" end' \
        "$mtp_dump" || echo unknown)"
    mtp_before="$(mtp_popups)"
    scrot -o "$ARTIFACTS/mosaic-tour-pointer-click-$mtp_clicks.png" >/dev/null 2>&1 || true
    mtp_mark="$(wc -c <"$LOG")"
    xdotool mousemove --window "$WID" "$mtp_x" "$mtp_y" click 1
    sleep 0.5
    mtp_record="${mtp_record:+$mtp_record
}menu click $mtp_clicks on \"$1\": point $mtp_x $mtp_y; X pointer $(xdotool getmouselocation || echo unknown); screen $(xdotool getdisplaygeometry || echo unknown), outputs $(jq -c '[.outputs[]?.rect]' "$CSTATE" || echo unknown)
  popups before $mtp_before, after $(mtp_popups); popover box $mtp_box, margin $mtp_margin, inset $mtp_inset
  compositor after: $(jq -c '{pointer_focus, pointer_position}' "$CSTATE" || echo unknown)
  element under the point (computed from the accessibility dump, not observed): $mtp_under"
}
mtp_step() {
    a11y_until "$ARTIFACTS/a11y-mosaic-tour-pointer-$1.json" \
        "any(.[]; .showing and .name == \"Step $1 of 5\") and any(.[]; .showing and (.name | startswith(\"$2\")))" ||
        mtp_fail "the card does not show step $1, \"$2\""
}
# Click the button named $2 on the shell's layer surface $1, at its
# accessibility bounds in the compositor's place for that surface.
mtp_layer_click() {
    mtp_dump="$ARTIFACTS/a11y-$mtp_gate-click.json"
    a11y_until "$mtp_dump" "any(.[]; .showing and .name == \"$2\" and (.role | test(\"button\")) and .bounds[2] > 0)" ||
        mtp_fail "no $2 button on screen"
    cstate ".layers | any(.namespace == \"$1\")" "$1 surface" || mtp_fail "no $1 surface for $2"
    mtp_point="$(jq -er --arg name "$2" --arg ns "$1" --slurpfile state "$CSTATE" '
        ([$state[0].layers[] | select(.namespace == $ns) | .rect][0]) as $at
        | [.[] | select(.showing and .name == $name and (.role | test("button")) and .bounds[2] > 0)][0].bounds
        | "\($at[0] + .[0] + .[2] / 2 | floor) \($at[1] + .[1] + .[3] / 2 | floor)"' "$mtp_dump")" ||
        mtp_fail "$2 has no place on screen"
    xdotool mousemove --window "$WID" "${mtp_point% *}" "${mtp_point#* }" click 1
}
# Click the button named $1 in Quick Settings, a popover of the panel. GTK
# reports a popover's bounds in its own frame: the nearest ancestor about as
# large as a mapped popup is the popover, its shadow margin included. Inside
# it, some GTK builds leave each ancestor's CSS padding and border out of
# the bounds (#3164): add back half of what an ancestor is wider than its
# children, where they start at its own left edge (the padding is the same
# all round). Others count it, as CI's does: then the popover's child sits
# that much further in than centred, and nothing is added.
# The menu scrolls with the wheel when the button is below it.
mtp_menu_click() {
    mtp_dump="$ARTIFACTS/a11y-$mtp_gate-menu.json"
    a11y_until "$mtp_dump" "any(.[]; .showing and .name == \"$1\" and (.role | test(\"button\")) and .bounds[2] > 0)" ||
        mtp_fail "Quick Settings does not show $1"
    # Time for the menu to finish unfolding.
    sleep 1
    mtp_scrolls=0
    while :; do
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$mtp_dump" 20 >/dev/null ||
            mtp_fail "accessibility dump failed"
        mtp_point="$(jq -er --arg name "$1" --slurpfile state "$CSTATE" '
            . as $all
            | [$state[0].layers[] | select(.namespace == "tuna-panel") | .popups[].rect] as $popups
            | ([range(length) | select($all[.] | .showing and .name == $name and (.role | test("button")) and .bounds[2] > 0)][0]) as $i
            | $all[$i] as $button
            | (reduce range($i - 1; -1; -1) as $j ({depth: $button.depth, up: []};
                if $all[$j].depth < .depth then .depth = $all[$j].depth | .up += [$j] else . end) | .up) as $up
            | def inset($p): $all[$p] as $parent
                | (first(range($p + 1; $all | length) | select($all[.].depth <= $parent.depth)) // ($all | length)) as $end
                | [$all[$p + 1:$end][] | select(.depth == $parent.depth + 1 and .showing and .bounds[2] > 0) | .bounds]
                | if length > 0 and (map(.[0]) | min) == $parent.bounds[0]
                  then ($parent.bounds[0] + $parent.bounds[2] - (map(.[0] + .[2]) | max)) / 2
                  else 0 end;
              [range($up | length) as $k | $all[$up[$k]].bounds | select(. != null) as $box | $popups[] as $popup
                | [$box[2] - $popup[2], $box[3] - $popup[3]] as $margin
                | select($margin | all(. >= 0 and . <= 64))
                | (if $k == 0 then false else
                    $all[$up[$k - 1]].bounds as $child | inset($up[$k - 1]) as $pad
                    | $pad > 0 and $child[0] - $box[0] >= ($box[2] - $child[2]) / 2 + $pad end) as $counted
                | (if $counted then 0 else [$up[0:$k][] as $p | inset($p)] | add // 0 end) as $inset
                | {$popup, $box, $margin, $inset, root: $up[$k],
                   ox: ($popup[0] - $margin[0] / 2 + $inset - $box[0]),
                   oy: ($popup[1] - $margin[1] / 2 + $inset - $box[1]),
                   x: ($popup[0] - $margin[0] / 2 + $inset + $button.bounds[0] - $box[0] + $button.bounds[2] / 2 | floor),
                   y: ($popup[1] - $margin[1] / 2 + $inset + $button.bounds[1] - $box[1] + $button.bounds[3] / 2 | floor)}][0]
            | select(. != null)
            | "\(.x) \(.y) \(if .y < .popup[1] + .popup[3] then "in" else "below" end) \(.popup[0] + .popup[2] / 2 | floor) \(.popup[1] + .popup[3] / 2 | floor) \(.root) \(.box | tojson) \(.margin | tojson) \(.inset) \(.ox) \(.oy)"' \
            "$mtp_dump")" || mtp_fail "$1 has no place on screen"
        read -r mtp_x mtp_y mtp_where mtp_mid_x mtp_mid_y mtp_root mtp_box mtp_margin mtp_inset mtp_ox mtp_oy <<PLACE
$mtp_point
PLACE
        [ "$mtp_where" = below ] || break
        [ "$mtp_scrolls" -lt 10 ] || mtp_fail "could not scroll to $1"
        mtp_scrolls=$((mtp_scrolls + 1))
        xdotool mousemove --window "$WID" "$mtp_mid_x" "$mtp_mid_y" click 5
        sleep 0.5
    done
    mtp_recorded_click "$1"
}
# Click Activities in the panel. In scroll mode the workspace rows in it are a
# scrollbar, and only the space before them opens the overview.
mtp_activities_click() {
    mtp_dump="$ARTIFACTS/a11y-$mtp_gate-click.json"
    jq -e '.session_mode == "scroll"' "$CSTATE" >/dev/null || {
        mtp_layer_click tuna-panel Activities
        return
    }
    MTP_ROWS='. as $all | [range(length) | select($all[.] | .showing and .name == "Activities" and .bounds[2] > 0)][0] as $i
        | select($i != null)
        | [$all[$i + 1:][] | select(.showing and .role == "slider" and (.name | startswith("Workspace ")))][0].bounds as $rows
        | select($rows != null) | $rows[0] - $all[$i].bounds[0]'
    a11y_until "$mtp_dump" "$MTP_ROWS" || mtp_fail "no workspace rows in Activities on screen"
    mtp_point="$(jq -er --slurpfile state "$CSTATE" "($MTP_ROWS) as \$space"'
        | ([$state[0].layers[] | select(.namespace == "tuna-panel") | .rect][0]) as $at
        | "\($at[0] + $space / 2 | floor) \($at[1] + $at[3] / 2 | floor)"' "$mtp_dump")" ||
        mtp_fail "Activities has no place on screen"
    xdotool mousemove --window "$WID" "${mtp_point% *}" "${mtp_point#* }" click 1
}
# For a click on Activities that left the overview as it was: where it went
# and the state it met (#3337).
mtp_overview_report() {
    printf '(clicked %s; %s)' "$mtp_point" "$(jq -c '{overview_open, session_mode,
        panel: [.layers[] | select(.namespace == "tuna-panel") | .rect][0]}' "$CSTATE" || echo unknown)"
}
# Open the app $1 as the card says: Activities, then its icon in the dash.
mtp_open_app() {
    mtp_windows="$(jq '.windows | length' "$CSTATE")"
    mtp_activities_click
    cstate '.overview_open' "overview for $1" || mtp_fail "clicking Activities did not open the overview $(mtp_overview_report)"
    # Time for the dash to slide into place.
    sleep 1
    mtp_layer_click tuna-shell-dash "$1"
    cstate "(.windows | length) == $((mtp_windows + 1)) and (.overview_open | not)" "$1 opened" ||
        mtp_fail "clicking $1 in the dash did not open its window"
    sleep 1
}
# An app of a gate's own, "Tour App $1", whose test window has the
# environment $2.
mtp_app() {
    cat >"$ARTIFACTS/bin/tuna-tour-app-$1" <<APP
#!/bin/sh
echo \$\$ >>"$ARTIFACTS/tour-app-pids"
TUNA_TEST_APP_ID=tuna-tour-app-$1 $2 exec "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Tour Window $1"
APP
    chmod +x "$ARTIFACTS/bin/tuna-tour-app-$1"
    printf '[Desktop Entry]\nName=Tour App %s\nExec=%s\nType=Application\n' "$1" "$ARTIFACTS/bin/tuna-tour-app-$1" \
        >"$XDG_DATA_HOME/applications/tuna-tour-app-$1.desktop"
}
# Close the gate's apps and put the dash's favorites back.
mtp_apps_remove() {
    while read -r mtp_pid; do kill "$mtp_pid" 2>/dev/null || true; done <"$ARTIFACTS/tour-app-pids"
    cstate "(.windows | length) == $tour_count and .active_workspace == $tour_ws and .focused == $tour_window" "the gate's apps closed" ||
        mtp_fail "the gate's apps did not close"
    tuna_gsettings_set org.gnome.shell favorite-apps "$mtp_favorites"
    rm -f "$XDG_DATA_HOME"/applications/tuna-tour-app-*.desktop "$ARTIFACTS"/bin/tuna-tour-app-*
}
# Apps of the gate's own: one that fits beside the practice windows, and
# fixed-size ones too large to, so that the overflow comes soon.
mtp_favorites="$(gsettings get org.gnome.shell favorite-apps)"
: >"$ARTIFACTS/tour-app-pids"
mtp_app 1 "TUNA_TEST_SIZE=640x420"
for mtp_n in 2 3 4; do
    mtp_app "$mtp_n" "TUNA_TEST_SIZE=600x660 TUNA_TEST_FIXED=1"
done
tuna_gsettings_set org.gnome.shell favorite-apps \
    "['tuna-tour-app-1.desktop', 'tuna-tour-app-2.desktop', 'tuna-tour-app-3.desktop', 'tuna-tour-app-4.desktop']"
tour_count="$(jq '.windows | length' "$CSTATE")"
tour_window="$(jq -r .focused "$CSTATE")"
tour_ws="$(jq -r .active_workspace "$CSTATE")"
tour_ids="$(jq -c '[.windows[].id]' "$CSTATE")"
tour_places="$(jq -c '[.windows[] | {id, workspace, rect}] | sort_by(.id)' "$CSTATE")"
mtp_layer_click tuna-panel System
mtp_menu_click "Window Layout Menu"
mtp_menu_click "Take the Mosaic Tour"
cstate ".mosaic.active and .active_workspace != $tour_ws and (.windows | length) == $((tour_count + 2))" "pointer Mosaic tour started" ||
    mtp_fail "the menu item did not start the Mosaic tour"

mtp_step 1 "Open a window and watch the windows arrange"
mtp_open_app "Tour App 1"

mtp_step 2 "Close a window"
# A practice window: the one furthest right, clear of the card. A click
# gives it the focus, which tells its title bar apart from the other's.
MTP_PRACTICE="[.windows[] | select((.id as \$id | $tour_ids | index(\$id) | not) and ((.app_id // \"\") | startswith(\"tuna-tour-app-\") | not))]"
read -r mtp_id mtp_x mtp_y <<EOF2
$(jq -r "$MTP_PRACTICE | max_by(.rect[0]) | \"\\(.id) \\(.rect[0] + .rect[2] / 2 | floor) \\(.rect[1] + .rect[3] / 2 | floor)\"" "$CSTATE")
EOF2
xdotool mousemove --window "$WID" "$mtp_x" "$mtp_y" click 1
cstate ".focused == $mtp_id" "practice window focused" || mtp_fail "clicking a practice window did not focus it"
MTP_CLOSE='. as $all
    | ([range(length) | select($all[.] | .showing and .active and (.name | startswith("Practice Window")))][0]) as $i
    | $all[$i] as $frame
    | ([range($i + 1; length) | select($all[.].depth <= $frame.depth)][0] // length) as $end
    | [$all[$i + 1:$end][] | select(.showing and .name == "Close" and (.role | test("button")) and .bounds[2] > 0)][0].bounds
    | select(. != null)'
a11y_until "$ARTIFACTS/a11y-mosaic-tour-pointer-close.json" "$MTP_CLOSE" ||
    mtp_fail "the focused practice window has no close button in its title bar"
# A window's bounds are relative to its window geometry.
mtp_point="$(jq -r --argjson id "$mtp_id" --slurpfile state "$CSTATE" "([\$state[0].windows[] | select(.id == \$id) | .rect][0]) as \$at
    | $MTP_CLOSE | \"\\(\$at[0] + .[0] + .[2] / 2 | floor) \\(\$at[1] + .[1] + .[3] / 2 | floor)\"" \
    "$ARTIFACTS/a11y-mosaic-tour-pointer-close.json")"
xdotool mousemove --window "$WID" "${mtp_point% *}" "${mtp_point#* }" click 1
cstate "all(.windows[]; .id != $mtp_id)" "practice window closed by its button" ||
    mtp_fail "clicking the close button did not close the practice window"

mtp_step 3 "Keep opening windows"
mtp_n=1
until a11y_until "$ARTIFACTS/a11y-mosaic-tour-pointer-4.json" 'any(.[]; .showing and .name == "Step 4 of 5")' 3; do
    [ "$mtp_n" -lt 4 ] || mtp_fail "$mtp_n apps all fit"
    mtp_n=$((mtp_n + 1))
    mtp_open_app "Tour App $mtp_n"
done

mtp_step 4 "Drag or swap a window to a new place"
scrot -o "$ARTIFACTS/24o-mosaic-tour-pointer-drag.png" >/dev/null
MOSAIC_TILED='([.mosaic.outputs[].tiled[]])'
tour_order="$(jq -c "$MOSAIC_TILED" "$CSTATE")"
# Each tiled window's title bar, where neither the floating window nor the
# card covers it, onto the middle of each other tile, until one drop moves.
jq -r "$MOSAIC_TILED as \$tiled | .active_workspace as \$here
    | [.windows[] | select(.workspace == \$here)] as \$windows
    | ([\$windows[] | select(.id as \$id | \$tiled | index(\$id) | not) | .rect]
        + [.layers[] | select(.namespace == \"tuna-layout-tour\") | .rect]) as \$covers
    | \$windows[] | select(.id as \$id | \$tiled | index(\$id)) | . as \$from
    | ([(\$from.rect[0] + 90), (\$from.rect[0] + \$from.rect[2] - 110)]
        | map([., \$from.rect[1] + 18])
        | map(select(. as \$p | all(\$covers[];
            \$p[0] < .[0] or \$p[0] >= .[0] + .[2] or \$p[1] < .[1] or \$p[1] >= .[1] + .[3])))
        | .[0] // empty) as \$grab
    | \$windows[] | select(.id != \$from.id and (.id as \$id | \$tiled | index(\$id)))
    | \"\\(\$grab[0]) \\(\$grab[1]) \\(.rect[0] + .rect[2] / 2 | floor) \\(.rect[1] + .rect[3] / 2 | floor)\"" \
    "$CSTATE" >"$ARTIFACTS/mosaic-tour-pointer-drags"
[ -s "$ARTIFACTS/mosaic-tour-pointer-drags" ] ||
    mtp_fail "no tiled window's title bar is clear to drag: $(jq -c '{mosaic, windows: [.windows[] | {id, rect}]}' "$CSTATE")"
while read -r mtp_x mtp_y mtp_to_x mtp_to_y; do
    drag "$mtp_x" "$mtp_y" "$mtp_to_x" "$mtp_to_y"
    cstate "$MOSAIC_TILED != $tour_order" "a tile dragged" 3 && break
done <"$ARTIFACTS/mosaic-tour-pointer-drags"
cstate "$MOSAIC_TILED != $tour_order" "tiles rearranged" ||
    mtp_fail "dragging a title bar onto another tile moved no window: $tour_order"

mtp_step 5 "Turn Mosaic off"
tour_before="$(tour_state)"
mtp_layer_click tuna-panel System
mtp_menu_click "Window Layout Menu"
mtp_menu_click "Windowed"
cstate '(.mosaic.active | not) and .session_mode == "gnome" and all(.layers[]; .namespace != "tuna-layout-tour")' "pointer Mosaic tour closed" ||
    mtp_fail "the last step did not close the card and restore the layout $(tour_end_report "$tour_before")"
layout_key windowed || mtp_fail "the last step did not set the layout back to Windowed"
# Only the apps the gate opened are left beside the user's windows.
cstate "all(.windows[]; (.id as \$id | $tour_ids | index(\$id)) or ((.app_id // \"\") | startswith(\"tuna-tour-app-\"))) and .active_workspace == $tour_ws and .focused == $tour_window" "back after the pointer Mosaic tour" ||
    mtp_fail "the last step did not close the practice windows and go back to window $tour_window"
cstate "([.windows[] | select(.id as \$id | $tour_ids | index(\$id)) | {id, workspace, rect}] | sort_by(.id)) == $tour_places" "user windows in place after the pointer tour" ||
    mtp_fail "the whole tour moved a user window: $tour_places then $(jq -c '[.windows[] | {id, workspace, rect}]' "$CSTATE")"
mtp_apps_remove
tuna_gsettings_reset org.tuna.shell.wm last-selected-layout-mode
pass G-MOSAIC-TOUR-POINTER "from the Window Layout menu, with the pointer alone, all 5 steps of the Mosaic tour go on in turn: an app clicked in the overview, a title bar's close button, more apps until one overflows, a title bar dragged to another tile and Windowed in Quick Settings; the end closes the card and every practice window and leaves the user's windows where they were"
sleep 1

# The whole Scrolling tour (#2015) with the pointer alone, from the Window
# Layout menu to its last step: no key or chord is sent. Each step is done
# the way the card's pointer text says (SCROLLING in layout_tour.rs).
mtp_gate=G-SCROLL-TOUR-POINTER
sp_step() {
    a11y_until "$ARTIFACTS/a11y-scroll-tour-pointer-$1.json" \
        "any(.[]; .showing and .name == \"Step $1 of 12\") and any(.[]; .showing and (.name | startswith(\"$2\")))" ||
        mtp_fail "the card does not show step $1, \"$2\""
}
sp_click() { xdotool mousemove --window "$WID" "$1" "$2" click 1; }
# The active workspace's windows, left to right.
SP_ROW='(.active_workspace as $here | [.windows[] | select(.workspace == $here)] | sort_by(.rect[0], .rect[1]))'
sp_ids() { jq -r "${SP_ROW}[].id" "$CSTATE"; }
# A point of window $1's title bar that is on screen, clear of the card and
# of the title bar's buttons.
sp_title() {
    jq -er --argjson id "$1" --argjson w "$WIDTH" '
        [.layers[] | select(.namespace == "tuna-layout-tour") | .rect] as $cards
        | .windows[] | select(.id == $id) | .rect as $r | ($r[1] + 18) as $y
        | [$r[0] + 90, ((([$r[0], 0] | max) + ([$r[0] + $r[2], $w] | min)) / 2 | floor), $r[0] + $r[2] - 110]
        | map(select(. >= 14 and . <= $w - 14 and . >= $r[0] + 20 and . <= $r[0] + $r[2] - 60))
        | map(select(. as $x | all($cards[]; $x < .[0] or $x >= .[0] + .[2] or $y < .[1] or $y >= .[1] + .[3])))
        | .[0] // empty | "\(.) \($y)"' "$CSTATE"
}
# Click window $1's title bar, and wait for the view to follow.
sp_focus() {
    sp_point="$(sp_title "$1")" || return 1
    sp_click "${sp_point% *}" "${sp_point#* }"
    cstate ".focused == $1" "window $1 clicked" 5 || return 1
    sleep 1
}
# Drag focused window $1 by its title bar to $2,$3.
sp_drag() {
    sp_point="$(sp_title "$1")" || return 1
    drag "${sp_point% *}" "${sp_point#* }" "$2" "$3"
}
# "x y way" just outside the focused window's right edge, or its left one
# (way -1) when the right one is off screen: its resize border.
sp_edge() {
    jq -er --argjson w "$WIDTH" '.focused_rect as $r
        | (if $r[0] + $r[2] + 3 <= $w - 4 then [$r[0] + $r[2] + 3, 1] else [$r[0] - 3, -1] end) as $edge
        | select($edge[0] >= 4) | "\($edge[0]) \($r[1] + $r[3] / 2 | floor) \($edge[1])"' "$CSTATE"
}
# What is at $1,$2: the shell's surfaces and the active workspace's windows.
sp_under() {
    jq -c --argjson x "$1" --argjson y "$2" '
        def here: .rect as $r | $x >= $r[0] and $x < $r[0] + $r[2] and $y >= $r[1] and $y < $r[1] + $r[3];
        .active_workspace as $ws
        | {layers: [.layers[] | select(here) | .namespace],
           windows: [.windows[] | select(.workspace == $ws and here) | {id, app_id, rect}]}' "$CSTATE"
}
# Activities opens or closes the overview: $1 is true or false.
sp_overview() {
    jq -e ".overview_open == $1" "$CSTATE" >/dev/null && return 0
    mtp_activities_click
    cstate ".overview_open == $1" "overview open: $1" || mtp_fail "clicking Activities did not set the overview open: $1 $(mtp_overview_report)"
    # Time for the overview to settle.
    sleep 1
}
# The middle of workspace $1's thumbnail in the overview.
sp_thumbnail() {
    cstate "any(.thumbnails[]; .workspace == $1)" "workspace $1 thumbnail" || mtp_fail "the overview has no thumbnail of workspace $1"
    jq -r "[.thumbnails[] | select(.workspace == $1) | .rect][0] | \"\\(.[0] + .[2] / 2 | floor) \\(.[1] + .[3] / 2 | floor)\"" "$CSTATE"
}
mtp_favorites="$(gsettings get org.gnome.shell favorite-apps)"
: >"$ARTIFACTS/tour-app-pids"
mtp_app 1 "TUNA_TEST_SIZE=640x420"
tuna_gsettings_set org.gnome.shell favorite-apps "['tuna-tour-app-1.desktop']"
tour_count="$(jq '.windows | length' "$CSTATE")"
tour_window="$(jq -r .focused "$CSTATE")"
tour_ws="$(jq -r .active_workspace "$CSTATE")"
tour_ids="$(jq -c '[.windows[].id]' "$CSTATE")"
tour_places="$(jq -c '[.windows[] | {id, workspace, rect}] | sort_by(.id)' "$CSTATE")"
mtp_layer_click tuna-panel System
mtp_menu_click "Window Layout Menu"
mtp_menu_click "Take the Scrolling Tour"
cstate ".session_mode == \"scroll\" and .active_workspace != $tour_ws and (.windows | length) == $((tour_count + 2))" "pointer Scrolling tour started" ||
    mtp_fail "the menu item did not start the Scrolling tour"
sp_here="$(jq .active_workspace "$CSTATE")"

sp_step 1 "Open a window"
mtp_open_app "Tour App 1"

sp_step 2 "Focus the column to the left or right"
sp_from="$(jq .focused "$CSTATE")"
for sp_id in $(sp_ids); do
    [ "$sp_id" != "$sp_from" ] || continue
    ! sp_focus "$sp_id" || break
done
cstate ".focused != $sp_from" "another column clicked" || mtp_fail "no other column could be clicked"

sp_step 3 "Move the column left or right"
sp_order="$(column_order)"
for sp_id in $(sp_ids); do
    sp_focus "$sp_id" || continue
    # The gap before the column on the left, or after the one on the right,
    # which closes up to where the dragged one was.
    sp_to="$(jq -er --argjson id "$sp_id" --argjson w "$WIDTH" "$SP_ROW"' as $row
        | ($row | map(.id) | index($id)) as $i | $row[$i].rect as $a
        | [(if $i > 0 then $row[$i - 1].rect[0] + 20 else empty end),
           (if $i + 1 < ($row | length) then $a[0] + $row[$i + 1].rect[2] + 8 else empty end)]
        | map(select(. >= 14 and . <= $w - 14)) | .[0] // empty' "$CSTATE")" || continue
    sp_drag "$sp_id" "$sp_to" $((HEIGHT / 2)) || continue
    ! cstate "$COLUMN_ORDER != $sp_order" "column dragged" 3 || break
done
cstate "$COLUMN_ORDER != $sp_order" "column moved by its title bar" ||
    mtp_fail "dragging a title bar to another gap moved no column: $sp_order"

sp_step 4 "Step the column through its widths"
sp_width="$(jq '.focused_rect[2]' "$CSTATE")"
read -r sp_x sp_y sp_way <<EOF2
$(sp_edge)
EOF2
[ -n "$sp_way" ] || mtp_fail "neither side edge of the focused window is on screen"
# Each press is held, as a hand holds it: the window asks for the resize only
# once it gets the press, and after the release it is too late
# (`xdotool click` releases at once).
xdotool mousemove --window "$WID" "$sp_x" "$sp_y" sleep 0.3 \
    mousedown 1 sleep 0.15 mouseup 1 sleep 0.08 mousedown 1 sleep 0.15 mouseup 1
cstate ".focused_rect[2] != $sp_width" "width cycled by double click" ||
    mtp_fail "double-clicking the window's edge did not change its width from $sp_width"

sp_step 5 "Make the column a little wider or narrower"
# Past the time in which another press would still be a double click.
sleep 1
sp_width="$(jq '.focused_rect[2]' "$CSTATE")"
read -r sp_x sp_y sp_way <<EOF2
$(sp_edge)
EOF2
[ -n "$sp_way" ] || mtp_fail "neither side edge of the widened window is on screen"
# The double click made a full-width column. Its window is not told it is
# maximized, so it keeps its resize border and shows its own cursor there, as
# a picture without a name or as a named shape.
sp_cursor=e-resize
[ "$sp_way" = 1 ] || sp_cursor=w-resize
xdotool mousemove --window "$WID" "$sp_x" "$sp_y"
cstate ".cursor.source == \"client\" and (.cursor.kind == \"surface\" or .cursor.name == \"$sp_cursor\")" "resize cursor beside the column" ||
    mtp_fail "the window shows no $sp_cursor cursor at $sp_x,$sp_y beside the column: $(jq -c .cursor "$CSTATE"); under the pointer there: $(sp_under "$sp_x" "$sp_y")"
drag "$sp_x" "$sp_y" $((sp_x - sp_way * 200)) "$sp_y"
cstate ".focused_rect[2] < $sp_width" "column narrowed by its edge" || {
    sp_side=right
    [ "$sp_way" = 1 ] || sp_side=left
    mtp_fail "dragging the window's $sp_side edge from $sp_x,$sp_y did not narrow it from $sp_width; under the pointer there: $(sp_under "$sp_x" "$sp_y")"
}

sp_step 6 "Put two windows in one column"
sp_joined=""
for sp_id in $(sp_ids); do
    sp_focus "$sp_id" || continue
    # A neighbor with enough of it on screen once the strip closes up, near
    # its bottom edge: "other x y".
    sp_to="$(jq -er --argjson id "$sp_id" --argjson w "$WIDTH" "$SP_ROW"' as $row
        | ($row | map(.id) | index($id)) as $i | $row[$i].rect as $a
        | [($i - 1, $i + 1) | select(. >= 0 and . < ($row | length)) | . as $j | $row[$j].rect as $b
            | ($b[0] - (if $j > $i then $a[2] + 16 else 0 end)) as $x
            | ([$x, 0] | max) as $low | ([$x + $b[2], $w] | min) as $high
            | select($high - $low >= 80)
            | "\($row[$j].id) \(($low + $high) / 2 | floor) \($b[1] + $b[3] - 10)"]
        | .[0] // empty' "$CSTATE")" || continue
    read -r sp_other sp_x sp_y <<EOF2
$sp_to
EOF2
    sp_drag "$sp_id" "$sp_x" "$sp_y" || continue
    SP_PAIR="([.windows[] | select(.id == $sp_id or .id == $sp_other) | .rect[0]])"
    if cstate "$SP_PAIR | .[0] == .[1]" "two windows in one column by drag" 3; then
        sp_joined="$sp_id"
        break
    fi
done
[ -n "$sp_joined" ] || mtp_fail "dragging a title bar to another window's bottom edge joined no column"

sp_step 7 "Take a window out of the column"
sp_focus "$sp_joined" || mtp_fail "the joined window's title bar cannot be clicked"
# The gap after the column, or else before it.
sp_to="$(jq -er --argjson id "$sp_other" --argjson w "$WIDTH" '.windows[] | select(.id == $id) | .rect
    | if .[0] + .[2] + 8 <= $w - 14 then .[0] + .[2] + 8 else ([.[0] + 20, 14] | max) end' "$CSTATE")"
sp_drag "$sp_joined" "$sp_to" $((HEIGHT / 2)) || mtp_fail "the joined window's title bar cannot be dragged"
cstate "$SP_PAIR | .[0] != .[1]" "window dragged out of the column" ||
    mtp_fail "dragging its title bar to a gap did not take the window out of the column"

sp_step 8 "Slide the view along the strip"
# A held window leaves the strip, and two half-width columns fit the screen:
# as the card says, first widen one window by its edge, so that the others
# overflow with any other held, but not so far that no other shows.
sp_wide="$(jq .focused "$CSTATE")"
# "x y to-x": the focused window's side edge, and where to drag it to leave the
# window 380px short of the screen's width. The side with the room for that.
sp_to="$(jq -er --argjson w "$WIDTH" '.focused_rect as $r | ($w - 380 - $r[2]) as $more
    | [[$r[0] + $r[2] + 3, $r[0] + $r[2] + 3 + $more], [$r[0] - 3, $r[0] - 3 - $more]]
    | map(select(all(.[]; . >= 4 and . <= $w - 4))) | .[0] // empty
    | "\(.[0]) \($r[1] + $r[3] / 2 | floor) \(.[1])"' "$CSTATE")" ||
    mtp_fail "no side edge of window $sp_wide has room to widen it: $(jq -c '{focused_rect, strip_offset}' "$CSTATE")"
read -r sp_x sp_y sp_to <<EOF2
$sp_to
EOF2
# Past the time in which the last drag's press would make this a double click.
sleep 1
drag "$sp_x" "$sp_y" "$sp_to" "$sp_y"
cstate ".focused_rect[2] >= $((WIDTH - 480)) and .focused_rect[2] <= $((WIDTH - 280))" "a column widened by its edge" ||
    mtp_fail "dragging the edge of window $sp_wide from $sp_x to $sp_to did not widen it: $(jq -c '{focused_rect, strip_offset}' "$CSTATE")"
sleep 1
# The windows as they are, for a failure to hold any.
sp_row() { jq -c "{strip_offset, windows: [${SP_ROW}[] | {id, rect}]}" "$CSTATE"; }
sp_shows=""
for sp_id in $(sp_ids); do
    [ "$sp_id" = "$sp_wide" ] || ! sp_title "$sp_id" >/dev/null || sp_shows="$sp_id"
done
[ -n "$sp_shows" ] || mtp_fail "widening window $sp_wide left no other title bar on screen: $(sp_row)"
sp_held=""
sp_tries=""
for sp_id in $(sp_ids); do
    [ "$sp_id" != "$sp_wide" ] || continue
    if ! { sp_focus "$sp_id" && sp_point="$(sp_title "$sp_id")"; }; then
        sp_tries="${sp_tries:+$sp_tries; }window $sp_id not held: no click on its title bar focused it, $(sp_row)"
        continue
    fi
    # The edge the view can still slide to.
    sp_x=$((WIDTH - 2))
    sp_before="$(jq .strip_offset "$CSTATE")"
    jq -e '.strip_offset > 0' "$CSTATE" >/dev/null && sp_x=1
    xdotool mousemove --window "$WID" "${sp_point% *}" "${sp_point#* }"
    sleep 0.3
    xdotool mousedown 1
    for sp_i in $(seq 1 20); do
        xdotool mousemove --window "$WID" $((${sp_point% *} + (sp_x - ${sp_point% *}) * sp_i / 20)) \
            $((${sp_point#* } + (HEIGHT / 2 - ${sp_point#* }) * sp_i / 20))
        sleep 0.03
    done
    # Held there until the card goes on.
    ! a11y_until "$ARTIFACTS/a11y-scroll-tour-pointer-slid.json" 'any(.[]; .showing and .name == "Step 9 of 12")' || sp_held=1
    sp_tries="${sp_tries:+$sp_tries; }window $sp_id held with the pointer at $sp_x,$((HEIGHT / 2)), strip_offset $sp_before then $(jq .strip_offset "$CSTATE")"
    xdotool mouseup 1
    sleep 1.5
    [ -z "$sp_held" ] || break
done
[ -n "$sp_held" ] || mtp_fail "holding a title bar at the screen's edge did not slide the view: $sp_tries"

sp_step 9 "Switch to another workspace"
sp_overview true
# The empty one: neither the practice workspace nor the user's.
sp_there="$(jq -er "[.thumbnails[] | .workspace | select(. != $sp_here and . != $tour_ws)] | max" "$CSTATE")" ||
    mtp_fail "the overview shows no third workspace: $(jq -c .thumbnails "$CSTATE")"
sp_point="$(sp_thumbnail "$sp_there")"
sp_click "${sp_point% *}" "${sp_point#* }"
cstate ".active_workspace == $sp_there" "workspace clicked in the overview" ||
    mtp_fail "clicking a workspace in the overview did not switch to it"

# Away from the practice windows, the card asks the user back first (#3889).
sp_step 10 "Go back to a practice window first"
sleep 1
sp_overview true
sp_point="$(sp_thumbnail "$sp_here")"
sp_click "${sp_point% *}" "${sp_point#* }"
cstate ".active_workspace == $sp_here" "back on the practice workspace" ||
    mtp_fail "clicking the practice workspace in the overview did not switch back"
sleep 1
sp_overview true
# A practice window that shows clear of the card: "id x y". The move of any
# other window does not complete the step.
sp_to="$(jq -er --argjson ids "$tour_ids" --argjson w "$WIDTH" '
    [.layers[] | select(.namespace == "tuna-layout-tour") | .rect] as $cards
    | [.previews[] | select(.id as $id | $ids | index($id) | not)
        | {id, app: (.app_id // ""), x: (.rect[0] + .rect[2] / 2 | floor), y: (.rect[1] + .rect[3] / 2 | floor)}
        | select((.app | startswith("tuna-tour-app-") | not) and .x >= 4 and .x <= $w - 4)
        | select(. as $p | all($cards[]; $p.x < .[0] or $p.x >= .[0] + .[2] or $p.y < .[1] or $p.y >= .[1] + .[3]))]
    | .[0] // empty | "\(.id) \(.x) \(.y)"' "$CSTATE")" ||
    mtp_fail "no preview to drag: $(jq -c .previews "$CSTATE")"
read -r sp_id sp_x sp_y <<EOF2
$sp_to
EOF2
sp_point="$(sp_thumbnail "$sp_there")"
drag "$sp_x" "$sp_y" "${sp_point% *}" "${sp_point#* }"
cstate "any(.windows[]; .id == $sp_id and .workspace != $sp_here)" "window dragged to another workspace" ||
    mtp_fail "dragging window $sp_id to a workspace in the overview did not move it"

sp_step 11 "Open the overview"
sp_overview false
sp_overview true

sp_step 12 "Turn Scrolling off"
scrot -o "$ARTIFACTS/24o-scroll-tour-pointer.png" >/dev/null
sp_overview false
tour_before="$(tour_state)"
mtp_layer_click tuna-panel System
mtp_menu_click "Window Layout Menu"
mtp_menu_click "Windowed"
cstate '.session_mode == "gnome" and all(.layers[]; .namespace != "tuna-layout-tour")' "pointer Scrolling tour closed" ||
    mtp_fail "the last step did not close the card and leave scroll mode $(tour_end_report "$tour_before")"
layout_key windowed || mtp_fail "the last step did not set the layout back to Windowed"
# Only the app the gate opened is left beside the user's windows.
cstate "all(.windows[]; (.id as \$id | $tour_ids | index(\$id)) or ((.app_id // \"\") | startswith(\"tuna-tour-app-\"))) and .active_workspace == $tour_ws and .focused == $tour_window" "back after the pointer Scrolling tour" ||
    mtp_fail "the last step did not close the practice windows and go back to window $tour_window"
cstate "([.windows[] | select(.id as \$id | $tour_ids | index(\$id)) | {id, workspace, rect}] | sort_by(.id)) == $tour_places" "user windows in place after the pointer Scrolling tour" ||
    mtp_fail "the whole tour moved a user window: $tour_places then $(jq -c '[.windows[] | {id, workspace, rect}]' "$CSTATE")"
mtp_apps_remove
tuna_gsettings_reset org.tuna.shell.wm last-selected-layout-mode
pass G-SCROLL-TOUR-POINTER "from the Window Layout menu, with the pointer alone, all 12 steps of the Scrolling tour go on in turn: an app clicked in the overview, a column clicked, a title bar dragged to a gap, an edge double-clicked and dragged, a window dragged into a column and out again, a window widened by its edge and another's title bar held at the screen's edge, a workspace clicked and a window dragged to one in the overview, Activities and Windowed in Quick Settings; the end closes the card and every practice window and leaves the user's windows where they were"
sleep 1

# Scroll mode's workspace name (#2006): GNOME's workspace-names, by
# position, shown after Activities for the active workspace in scroll mode
# only. The names start at the current workspace's position.
ws_name_shows() {
    a11y_until "$ARTIFACTS/a11y-scroll-ws-name-$1.json" \
        "[.[] | select(.showing and .role == \"label\" and (.name == \"Gate Mail\" or .name == \"Gate Code\")) | .name] == $2 and any(.[]; .showing and .name == \"Activities\")"
}
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-ws-name.json"
ws_name_home="$(jq .active_workspace "$ARTIFACTS/scroll-ws-name.json")"
ws_name_list="$(jq -r '. as $s | (.workspaces | index($s.active_workspace)) as $at |
    [range($at) | "\u0027\u0027"] + ["\u0027Gate Mail\u0027", "\u0027Gate Code\u0027"] | "[" + join(", ") + "]"' "$ARTIFACTS/scroll-ws-name.json")"
tuna_gsettings_set org.gnome.desktop.wm.preferences workspace-names "$ws_name_list"
ws_name_shows floating '[]' || fail G-SCROLL-WS-NAME "a workspace name shows outside scroll mode"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate '.session_mode == "scroll"' "scroll for the workspace name" ||
    fail G-SCROLL-WS-NAME "layout-mode scrolling did not enter scroll mode"
ws_name_shows first '["Gate Mail"]' || fail G-SCROLL-WS-NAME "the panel does not show the first workspace's name"
scrot "$ARTIFACTS/24o-scroll-workspace-name.png" >/dev/null
xdotool key ctrl+alt+Right
cstate ".active_workspace != $ws_name_home" "second named workspace" ||
    fail G-SCROLL-WS-NAME "Ctrl+Alt+Right did not switch workspace"
ws_name_shows second '["Gate Code"]' || fail G-SCROLL-WS-NAME "the second workspace's name did not replace the first"
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate '.session_mode == "gnome"' "floating after the workspace name" ||
    fail G-SCROLL-WS-NAME "layout-mode windowed did not leave scroll mode"
ws_name_shows off '[]' || fail G-SCROLL-WS-NAME "a workspace name still shows after scroll mode"
tuna_gsettings_reset org.gnome.desktop.wm.preferences workspace-names
xdotool key ctrl+alt+Left
cstate ".active_workspace == $ws_name_home" "workspace restored after the names" ||
    fail G-SCROLL-WS-NAME "Ctrl+Alt+Left did not return to the first workspace"
pass G-SCROLL-WS-NAME "the panel shows the active workspace's workspace-names entry in scroll mode only and follows a switch"
sleep 1

# The colour of a named workspace (#2006): workspace-colors draws a mark
# just left of the name, live, and the name goes back without it.
ws_color_label() {
    a11y_until "$ARTIFACTS/a11y-scroll-ws-color-$1.json" \
        "any(.[]; .showing and .role == \"label\" and .name == \"Gate Mail\" and .bounds[2] > 0 and ($2))" || return 1
    read -r ws_color_x ws_color_y <<EOF
$(jq -r '[.[] | select(.showing and .role == "label" and .name == "Gate Mail")][0].bounds |
    "\(.[0] | floor) \(.[1] + .[3] / 2 | floor)"' "$ARTIFACTS/a11y-scroll-ws-color-$1.json")
EOF
}
# Whether the pixel $2,$3 of the screenshot $1 is the mark's green.
ws_color_seen() {
    ws_color_px="$(px "$1" "$2" "$3")"
    read -r ws_color_r ws_color_g ws_color_b <<PIXEL
$ws_color_px
PIXEL
    [ "${ws_color_r:-255}" -le 60 ] && [ "${ws_color_g:-0}" -ge 180 ] && [ "${ws_color_b:-255}" -le 60 ]
}
tuna_gsettings_set org.gnome.desktop.wm.preferences workspace-names "$ws_name_list"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate '.session_mode == "scroll"' "scroll for the workspace colour" ||
    fail G-SCROLL-WS-COLOR "layout-mode scrolling did not enter scroll mode"
ws_color_label plain true || fail G-SCROLL-WS-COLOR "the panel does not show the workspace's name"
ws_color_plain_x="$ws_color_x"
tuna_gsettings_set org.tuna.shell.strip workspace-colors "{'Gate Mail': '#00c800'}"
ws_color_label marked ".bounds[0] >= $((ws_color_plain_x + 10))" ||
    fail G-SCROLL-WS-COLOR "workspace-colors made no room for a mark before the name"
ws_color_mark_x=$((ws_color_x - 8))
sleep 0.5
scrot -o "$ARTIFACTS/24o-scroll-workspace-color.png" >/dev/null
ws_color_seen "$ARTIFACTS/24o-scroll-workspace-color.png" "$ws_color_mark_x" "$ws_color_y" ||
    fail G-SCROLL-WS-COLOR "the workspace's colour is not drawn left of its name (pixel $ws_color_px)"
tuna_gsettings_reset org.tuna.shell.strip workspace-colors
ws_color_label reset ".bounds[0] < $((ws_color_plain_x + 1))" ||
    fail G-SCROLL-WS-COLOR "the name did not go back to its place without a colour"
sleep 0.5
scrot -o "$ARTIFACTS/24o-scroll-workspace-color-reset.png" >/dev/null
for ws_color_at in "$ws_color_mark_x" $((ws_color_x - 8)); do
    ! ws_color_seen "$ARTIFACTS/24o-scroll-workspace-color-reset.png" "$ws_color_at" "$ws_color_y" ||
        fail G-SCROLL-WS-COLOR "the workspace's colour still shows after the reset (pixel $ws_color_px)"
done
tuna_gsettings_reset org.gnome.desktop.wm.preferences workspace-names
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate ".session_mode == \"gnome\" and .active_workspace == $ws_name_home" "floating after the workspace colour" ||
    fail G-SCROLL-WS-COLOR "layout-mode windowed did not leave scroll mode on the first workspace"
pass G-SCROLL-WS-COLOR "workspace-colors draws the active workspace's colour just left of its name, live, and a reset removes it"
sleep 1

# Named workspaces without the top bar (#2006): workspaces-without-top-bar
# hides the bar on the listed workspace only, live, and Super+Ctrl+B brings
# it back there.
ws_bar_up='(.layers | any(.namespace == "tuna-panel"))'
tuna_gsettings_set org.gnome.desktop.wm.preferences workspace-names "$ws_name_list"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate ".session_mode == \"scroll\" and .active_workspace == $ws_name_home and $ws_bar_up" "scroll with the top bar up" ||
    fail G-SCROLL-WS-TOP-BAR "the top bar is not up on the first workspace in scroll mode"
tuna_gsettings_set org.tuna.shell.strip workspaces-without-top-bar "['Gate Mail']"
cstate "$ws_bar_up | not" "no top bar on the listed workspace" ||
    fail G-SCROLL-WS-TOP-BAR "workspaces-without-top-bar did not hide the top bar on its workspace"
scrot -o "$ARTIFACTS/24o-scroll-workspace-top-bar.png" >/dev/null
xdotool key ctrl+alt+Right
cstate ".active_workspace != $ws_name_home and $ws_bar_up" "top bar on the unlisted workspace" ||
    fail G-SCROLL-WS-TOP-BAR "the top bar does not show on a workspace that is not listed"
xdotool key ctrl+alt+Left
cstate ".active_workspace == $ws_name_home and ($ws_bar_up | not)" "no top bar back on the listed workspace" ||
    fail G-SCROLL-WS-TOP-BAR "the top bar did not hide again on the listed workspace"
xdotool key super+ctrl+b
cstate ".active_workspace == $ws_name_home and $ws_bar_up" "Super+Ctrl+B shows the listed workspace's top bar" ||
    fail G-SCROLL-WS-TOP-BAR "Super+Ctrl+B did not bring the top bar back on the listed workspace"
tuna_gsettings_reset org.tuna.shell.strip workspaces-without-top-bar
# Time for the reset to arrive: the bar is up before and after it.
sleep 1
cstate "$ws_bar_up" "top bar up after the reset" ||
    fail G-SCROLL-WS-TOP-BAR "the top bar is hidden after workspaces-without-top-bar was reset"
tuna_gsettings_reset org.gnome.desktop.wm.preferences workspace-names
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate ".session_mode == \"gnome\" and .active_workspace == $ws_name_home" "floating after the workspace top bar" ||
    fail G-SCROLL-WS-TOP-BAR "layout-mode windowed did not leave scroll mode on the first workspace"
pass G-SCROLL-WS-TOP-BAR "workspaces-without-top-bar hides the top bar on the listed workspace only, live, and Super+Ctrl+B brings it back there"
sleep 1

# The background of a named workspace (#2006): workspace-backgrounds puts
# its picture in the wallpaper drop file while that workspace is active in
# scroll mode, live, and GNOME's picture comes back everywhere else.
ws_background_first() {
    sed -n '1p' "$XDG_RUNTIME_DIR/tuna-wallpaper" 2>/dev/null || true
}
# Wait until line 1 of the drop file is $1.
ws_background_until() {
    ws_background_end=$(($(date +%s) + 15))
    while :; do
        ws_background_now="$(ws_background_first)"
        [ "$ws_background_now" != "$1" ] || return 0
        [ "$(date +%s)" -lt "$ws_background_end" ] || return 1
        sleep 0.3
    done
}
ws_background_before="$(ws_background_first)"
ws_background_options="$(gsettings get org.gnome.desktop.background picture-options)"
[ "$ws_background_options" != "'none'" ] ||
    fail G-SCROLL-WS-BACKGROUND "picture-options is none, which allows no workspace picture"
ws_background_picture="$ARTIFACTS/scroll-workspace-background.png"
ffmpeg -loglevel error -y -f lavfi -i color=c=0x0050ff:s=64x64 -frames:v 1 -threads 1 "$ws_background_picture"
ws_background_uri=$("$PY" -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve().as_uri())' "$ws_background_picture")
tuna_gsettings_set org.gnome.desktop.wm.preferences workspace-names "$ws_name_list"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate ".session_mode == \"scroll\" and .active_workspace == $ws_name_home" "scroll for the workspace background" ||
    fail G-SCROLL-WS-BACKGROUND "layout-mode scrolling did not enter scroll mode on the first workspace"
tuna_gsettings_set org.tuna.shell.strip workspace-backgrounds "{'Gate Mail': '$ws_background_uri'}"
ws_background_until "$ws_background_uri" ||
    fail G-SCROLL-WS-BACKGROUND "the shell did not publish the workspace's picture (got '$ws_background_now')"
ws_background_end=$(($(date +%s) + 20))
while :; do
    snapshot_state "$CSTATE" "$ARTIFACTS/scroll-ws-background.json"
    "$PY" "$ROOT/scripts/lib/tuna-set-gates.py" wallpaper-check "$ARTIFACTS/scroll-ws-background.json" \
        --uri "$ws_background_uri" --identity file --decoded \
        >"$ARTIFACTS/scroll-ws-background-check.txt" 2>&1 && break
    [ "$(date +%s)" -lt "$ws_background_end" ] ||
        fail G-SCROLL-WS-BACKGROUND "the compositor never decoded the workspace's picture: $(cat "$ARTIFACTS/scroll-ws-background-check.txt")"
    sleep 0.3
done
scrot -o "$ARTIFACTS/24o-scroll-workspace-background.png" >/dev/null
xdotool key ctrl+alt+Right
cstate ".active_workspace != $ws_name_home" "workspace without a background" ||
    fail G-SCROLL-WS-BACKGROUND "Ctrl+Alt+Right did not switch workspace"
ws_background_until "$ws_background_before" ||
    fail G-SCROLL-WS-BACKGROUND "GNOME's picture did not return on a workspace that is not listed (got '$ws_background_now')"
xdotool key ctrl+alt+Left
cstate ".active_workspace == $ws_name_home" "back on the workspace with a background" ||
    fail G-SCROLL-WS-BACKGROUND "Ctrl+Alt+Left did not return to the first workspace"
ws_background_until "$ws_background_uri" ||
    fail G-SCROLL-WS-BACKGROUND "the workspace's picture did not return with its workspace (got '$ws_background_now')"
tuna_gsettings_reset org.tuna.shell.strip workspace-backgrounds
ws_background_until "$ws_background_before" ||
    fail G-SCROLL-WS-BACKGROUND "GNOME's picture did not return after the reset (got '$ws_background_now')"
tuna_gsettings_reset org.gnome.desktop.wm.preferences workspace-names
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate ".session_mode == \"gnome\" and .active_workspace == $ws_name_home" "floating after the workspace background" ||
    fail G-SCROLL-WS-BACKGROUND "layout-mode windowed did not leave scroll mode on the first workspace"
pass G-SCROLL-WS-BACKGROUND "workspace-backgrounds publishes and decodes the active named workspace's picture, live, and GNOME's returns on another workspace and after a reset"
sleep 1

# The directory of a named workspace (#2006): in scroll mode, what the Run
# dialog starts while that workspace is active starts in its
# workspace-directories entry, live, and not on another workspace.
#
# Run the command line $2 from the Run dialog, seen open before the typing
# and closed after; $1 names the dumps.
ws_dir_run() {
    xdotool key alt+F2
    a11y_until "$ARTIFACTS/a11y-scroll-ws-dir-$1-open.json" 'any(.[]; .showing and .name == "Run a Command")' ||
        fail G-SCROLL-WS-DIRECTORY "Alt+F2 did not open the Run a Command dialog ($1)"
    # The dialog fades in; part 4 types after the same pause.
    sleep 1
    xdotool type --delay 30 "$2"
    xdotool key Return
    a11y_until "$ARTIFACTS/a11y-scroll-ws-dir-$1-closed.json" 'length > 0 and (any(.[]; .showing and .name == "Run a Command") | not)' ||
        fail G-SCROLL-WS-DIRECTORY "the Run a Command dialog did not run '$2' ($1)"
}
# Fail with $2 if a program from the Run dialog starts in the directory.
ws_dir_elsewhere() {
    rm -f "$ws_dir_cwd"
    ws_dir_run "$1" "cp -P /proc/self/cwd $ws_dir_cwd"
    ws_dir_end=$(($(date +%s) + 10))
    until [ -L "$ws_dir_cwd" ]; do
        [ "$(date +%s)" -lt "$ws_dir_end" ] ||
            fail G-SCROLL-WS-DIRECTORY "the Run dialog's command recorded no working directory ($1)"
        sleep 0.3
    done
    [ "$(readlink "$ws_dir_cwd")" != "$ws_dir" ] || fail G-SCROLL-WS-DIRECTORY "$2"
}
# As /proc/self/cwd names it.
ws_dir="$(readlink -f "$(mktemp -d /tmp/tuna-ws-dir-XXXXXX)")"
ws_dir_cwd="/tmp/tuna-ws-cwd-$$"
tuna_gsettings_set org.gnome.desktop.wm.preferences workspace-names "$ws_name_list"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate ".session_mode == \"scroll\" and .active_workspace == $ws_name_home" "scroll for the workspace directory" ||
    fail G-SCROLL-WS-DIRECTORY "layout-mode scrolling did not enter scroll mode on the first workspace"
tuna_gsettings_set org.tuna.shell.strip workspace-directories "{'Gate Mail': '$ws_dir'}"
sleep 1
ws_dir_run listed "touch ws-dir-marker"
ws_dir_end=$(($(date +%s) + 10))
until [ -e "$ws_dir/ws-dir-marker" ]; do
    [ "$(date +%s)" -lt "$ws_dir_end" ] ||
        fail G-SCROLL-WS-DIRECTORY "the Run dialog's command did not start in the workspace's directory"
    sleep 0.3
done
xdotool key ctrl+alt+Right
cstate ".active_workspace != $ws_name_home" "workspace without a directory" ||
    fail G-SCROLL-WS-DIRECTORY "Ctrl+Alt+Right did not switch workspace"
sleep 1
ws_dir_elsewhere unlisted "a program on a workspace that is not listed started in the other workspace's directory"
xdotool key ctrl+alt+Left
cstate ".active_workspace == $ws_name_home" "back on the workspace with a directory" ||
    fail G-SCROLL-WS-DIRECTORY "Ctrl+Alt+Left did not return to the first workspace"
tuna_gsettings_reset org.tuna.shell.strip workspace-directories
sleep 1
ws_dir_elsewhere reset "a program still started in the workspace's directory after the reset"
rm -rf "$ws_dir" "$ws_dir_cwd"
tuna_gsettings_reset org.gnome.desktop.wm.preferences workspace-names
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate ".session_mode == \"gnome\" and .active_workspace == $ws_name_home" "floating after the workspace directory" ||
    fail G-SCROLL-WS-DIRECTORY "layout-mode windowed did not leave scroll mode on the first workspace"
pass G-SCROLL-WS-DIRECTORY "with workspace-directories, the Run dialog's command starts in the active named workspace's directory in scroll mode, and not on another workspace or after a reset"
sleep 1

# Named workspaces that always exist (#2006): keep-named-workspaces keeps
# every position up to the last name, plus one empty workspace, in scroll
# mode. The one name goes past every workspace there is now.
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-ws-keep.json"
ws_keep_home="$(jq .active_workspace "$ARTIFACTS/scroll-ws-keep.json")"
ws_keep_before="$(jq '.workspaces | length' "$ARTIFACTS/scroll-ws-keep.json")"
ws_keep_named=$((ws_keep_before + 1))
ws_keep_after=$((ws_keep_named + 1))
ws_keep_list="$(jq -r '[.workspaces[] | "\u0027\u0027"] + ["\u0027Gate Keep\u0027"] | "[" + join(", ") + "]"' "$ARTIFACTS/scroll-ws-keep.json")"
tuna_gsettings_set org.gnome.desktop.wm.preferences workspace-names "$ws_keep_list"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate ".session_mode == \"scroll\" and (.workspaces | length) == $ws_keep_before" "scroll before keeping workspaces" ||
    fail G-SCROLL-WS-KEEP "names alone changed the $ws_keep_before workspaces in scroll mode"
tuna_gsettings_set org.tuna.shell.strip keep-named-workspaces true
cstate "(.workspaces | length) == $ws_keep_after" "named workspaces kept" ||
    fail G-SCROLL-WS-KEEP "keep-named-workspaces did not keep $ws_keep_named workspaces and an empty one"
xdotool key ctrl+alt+Right
cstate ".active_workspace != $ws_keep_home and (.workspaces | length) == $ws_keep_after" "kept after switching away" ||
    fail G-SCROLL-WS-KEEP "switching to an empty kept workspace changed the workspaces"
xdotool key ctrl+alt+Left
cstate ".active_workspace == $ws_keep_home" "back from the kept workspace" ||
    fail G-SCROLL-WS-KEEP "Ctrl+Alt+Left did not return to the first workspace"
# Past the departed workspace's grace, only the key keeps it.
sleep 2
cstate "(.workspaces | length) == $ws_keep_after" "kept after switching back" ||
    fail G-SCROLL-WS-KEEP "the empty kept workspaces went away after switching back"
tuna_gsettings_set org.tuna.shell.strip keep-named-workspaces false
cstate "(.workspaces | length) == $ws_keep_before and .active_workspace == $ws_keep_home" "named workspaces compacted" ||
    fail G-SCROLL-WS-KEEP "turning keep-named-workspaces off did not compact the workspaces"
tuna_gsettings_reset org.tuna.shell.strip keep-named-workspaces
tuna_gsettings_reset org.gnome.desktop.wm.preferences workspace-names
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate '.session_mode == "gnome"' "floating after keeping workspaces" ||
    fail G-SCROLL-WS-KEEP "layout-mode windowed did not leave scroll mode"
pass G-SCROLL-WS-KEEP "keep-named-workspaces keeps every workspace up to the last name, plus an empty one, live in scroll mode"
sleep 1

# Apps that open on a named workspace (#2006): open-on-workspace sends the
# window's app id to the kept named workspace, right of the current one,
# leaving the active workspace and its focus alone.
ws_open_app="tuna-test-gate open"
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-ws-open.json"
ws_open_home="$(jq .active_workspace "$ARTIFACTS/scroll-ws-open.json")"
ws_open_before="$(jq '.workspaces | length' "$ARTIFACTS/scroll-ws-open.json")"
ws_open_list="$(jq -r '. as $s | (.workspaces | index($s.active_workspace)) as $at |
    [range($at + 1) | "\u0027\u0027"] + ["\u0027Gate Open\u0027"] | "[" + join(", ") + "]"' "$ARTIFACTS/scroll-ws-open.json")"
tuna_gsettings_set org.gnome.desktop.wm.preferences workspace-names "$ws_open_list"
tuna_gsettings_set org.tuna.shell.strip keep-named-workspaces true
tuna_gsettings_set org.tuna.shell.strip open-on-workspace "{'$ws_open_app': 'Gate Open'}"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate ".session_mode == \"scroll\" and .active_workspace == $ws_open_home" "scroll before opening on a workspace" ||
    fail G-SCROLL-WS-OPEN "layout-mode scrolling did not enter scroll mode"
# The layout was set last, so the other keys are read too; let the kept
# workspaces settle before the window opens.
sleep 1
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-ws-open-scroll.json"
ws_open_focus="$(jq .focused "$ARTIFACTS/scroll-ws-open-scroll.json")"
WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" \
    "Gate Open" '#26a269' >"$ARTIFACTS/window-gate-open.log" 2>&1 &
ws_open_pid=$!
cstate "any(.windows[]; .app_id == \"$ws_open_app\" and .workspace != $ws_open_home)" "window on the named workspace" ||
    fail G-SCROLL-WS-OPEN "the window did not open on the named workspace"
sleep 1
cstate ".active_workspace == $ws_open_home and .focused == $ws_open_focus" "active workspace kept" ||
    fail G-SCROLL-WS-OPEN "opening on the named workspace switched workspace or moved focus"
xdotool key ctrl+alt+Right
cstate ".active_workspace != $ws_open_home and .focused_app_id == \"$ws_open_app\" and
    (. as \$s | any(.windows[]; .app_id == \"$ws_open_app\" and .workspace == \$s.active_workspace))" "window there after the switch" ||
    fail G-SCROLL-WS-OPEN "the window is not on the named workspace after switching to it"
scrot "$ARTIFACTS/24o-scroll-workspace-open.png" >/dev/null
kill "$ws_open_pid" 2>/dev/null || true
wait "$ws_open_pid" 2>/dev/null || true
cstate "any(.windows[]; .app_id == \"$ws_open_app\") | not" "window on the named workspace closed" ||
    fail G-SCROLL-WS-OPEN "the window did not close"
xdotool key ctrl+alt+Left
cstate ".active_workspace == $ws_open_home" "back from the named workspace" ||
    fail G-SCROLL-WS-OPEN "Ctrl+Alt+Left did not return to the first workspace"
tuna_gsettings_reset org.tuna.shell.strip open-on-workspace
tuna_gsettings_reset org.tuna.shell.strip keep-named-workspaces
tuna_gsettings_reset org.gnome.desktop.wm.preferences workspace-names
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate ".session_mode == \"gnome\" and (.workspaces | length) == $ws_open_before" "floating after opening on a workspace" ||
    fail G-SCROLL-WS-OPEN "leaving scroll mode did not restore the $ws_open_before workspaces"
pass G-SCROLL-WS-OPEN "open-on-workspace opens an app on its named workspace without switching to it or taking focus"
sleep 1

# Scroll mode's workspaces go up and down (#2004): GNOME's up and down
# workspace keys act there and only there, the switcher popup is a column,
# and a layout switch re-arranges an open overview.
ws_vertical_popup() {
    "$PY" "$ROOT/scripts/lib/ws-anim-proof.py" line "$LOG" "$ws_vertical_from" "ws-popup display index=$1 " >/dev/null &&
        tail -n "+$ws_vertical_from" "$LOG" | grep "ws-popup display index=$1 .* orientation=vertical\$" >/dev/null
}
# The windows with their workspaces, and the previews' windows.
ws_vertical_windows() {
    snapshot_state "$CSTATE" "$ARTIFACTS/scroll-ws-vertical.json"
    jq -c '[([.windows[] | [.id, .workspace]] | sort), ([.previews[].id] | unique)]' "$ARTIFACTS/scroll-ws-vertical.json"
}
# The cards of $ws_vertical_order, in that order down a column or along a row.
ws_vertical_cards() {
    case "$1" in
        column) ws_along=1 ws_across=0 ;;
        row) ws_along=0 ws_across=1 ;;
    esac
    cstate ".overview_open and .overview_progress == 1 and .session_mode == \"$2\" and
        ([.workspace_cards[].workspace] | sort) == $ws_vertical_order and
        (.workspace_cards | sort_by(.workspace) |
            ([.[].rect[$ws_along]] | . == (sort | unique)) and
            ([.[].rect | .[$ws_across] + .[$ws_across + 2] / 2] | max - min <= 1))" "$3"
}
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-ws-vertical.json"
ws_vertical_home="$(jq .active_workspace "$ARTIFACTS/scroll-ws-vertical.json")"
xdotool key ctrl+alt+Down
sleep 1
cstate ".session_mode == \"gnome\" and .active_workspace == $ws_vertical_home" "Ctrl+Alt+Down ignored in windowed" ||
    fail G-SCROLL-WS-VERTICAL "Ctrl+Alt+Down switched workspace outside scroll mode"
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate '.session_mode == "scroll"' "scroll for the vertical workspaces" ||
    fail G-SCROLL-WS-VERTICAL "layout-mode scrolling did not enter scroll mode"
# The shell follows the key on its own and grabs its accelerators again.
sleep 1
ws_vertical_from=$(($(wc -l <"$LOG") + 1))
xdotool key ctrl+alt+Down
cstate ".active_workspace == $ws_vertical_home + 1" "Ctrl+Alt+Down to the workspace below" ||
    fail G-SCROLL-WS-VERTICAL "Ctrl+Alt+Down did not switch to the next workspace in scroll mode"
ws_vertical_popup $((ws_vertical_home + 1)) ||
    fail G-SCROLL-WS-VERTICAL "the switcher popup is not a column after Ctrl+Alt+Down"
scrot "$ARTIFACTS/24o-scroll-workspace-popup.png" >/dev/null
xdotool key ctrl+alt+Up
cstate ".active_workspace == $ws_vertical_home" "Ctrl+Alt+Up back to the workspace above" ||
    fail G-SCROLL-WS-VERTICAL "Ctrl+Alt+Up did not switch back to the previous workspace in scroll mode"
ws_vertical_popup "$ws_vertical_home" ||
    fail G-SCROLL-WS-VERTICAL "the switcher popup is not a column after Ctrl+Alt+Up"
sleep 1
xdotool key Super_L
cstate '.overview_open and .overview_progress == 1 and (.workspace_cards | length) > 1' "overview for the layout switch" ||
    fail G-SCROLL-WS-VERTICAL "the overview did not open with at least two workspace cards"
ws_vertical_before="$(ws_vertical_windows)"
ws_vertical_order="$(jq -c '[.workspace_cards[].workspace] | sort' "$ARTIFACTS/scroll-ws-vertical.json")"
ws_vertical_cards column scroll "overview column" ||
    fail G-SCROLL-WS-VERTICAL "the open overview does not start as a column"
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
ws_vertical_cards row gnome "overview column to row" ||
    fail G-SCROLL-WS-VERTICAL "leaving scroll mode did not re-arrange the open overview into a row"
[ "$(ws_vertical_windows)" = "$ws_vertical_before" ] ||
    fail G-SCROLL-WS-VERTICAL "leaving scroll mode changed the overview's windows: $ws_vertical_before then $(ws_vertical_windows)"
scrot "$ARTIFACTS/24o-overview-row.png" >/dev/null
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
ws_vertical_cards column scroll "overview row to column" ||
    fail G-SCROLL-WS-VERTICAL "entering scroll mode did not re-arrange the open overview into a column"
[ "$(ws_vertical_windows)" = "$ws_vertical_before" ] ||
    fail G-SCROLL-WS-VERTICAL "entering scroll mode changed the overview's windows: $ws_vertical_before then $(ws_vertical_windows)"
scrot "$ARTIFACTS/24o-overview-column.png" >/dev/null
xdotool key Escape
cstate '.overview_open == false' "overview closed after the layout switch" ||
    fail G-SCROLL-WS-VERTICAL "the overview did not close"
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate ".session_mode == \"gnome\" and .active_workspace == $ws_vertical_home" "floating after the vertical workspaces" ||
    fail G-SCROLL-WS-VERTICAL "the proof did not end in the layout and workspace it started from"
pass G-SCROLL-WS-VERTICAL "Ctrl+Alt+Down and Up switch workspace in scroll mode only, the switcher popup is a column there, and a layout switch re-arranges an open overview between a column and a row"
sleep 1

# The open overview's workspaces follow a three-finger vertical swipe in
# scroll mode, 300 units each (#2004); four fingers keep GNOME's gesture,
# which closes the overview. Every release is slow, so it has no velocity.
overview_swipe_settled='(.overview_motion.scroll | . == null or ((.held | not) and .position == .to))'
overview_swipe_card() {
    jq -c --argjson ws "$ws_vertical_home" '[.workspace_cards[] | select(.workspace == $ws)][0].rect' "$ARTIFACTS/$1"
}
tuna_gsettings_set org.tuna.shell.wm layout-mode scrolling
cstate '.session_mode == "scroll" and .workspace_swipe_fingers == 3' "scroll for the overview swipe" ||
    fail G-SCROLL-OVERVIEW-SWIPE "layout-mode scrolling did not enter scroll mode with three-finger workspace swipes"
sleep 1
xdotool key Super_L
cstate ".overview_open and .overview_progress == 1 and (.overview_app_grid | not) and .active_workspace == $ws_vertical_home and
    $overview_swipe_settled and .overview_motion.morph == null and
    ([.workspace_cards[].workspace] | index($ws_vertical_home) != null and length > 1)" "overview for the swipe" ||
    fail G-SCROLL-OVERVIEW-SWIPE "the overview did not open with at least two workspace cards"
snapshot_state "$CSTATE" "$ARTIFACTS/scroll-overview-swipe-rest.json"
overview_swipe_rest="$(overview_swipe_card scroll-overview-swipe-rest.json)"
strip_swipe begin 0 0 60000
strip_swipe update 0 -150 60010
cstate ".touchpad_swipe.active and .touchpad_swipe.orientation == \"vertical\" and .overview_open and .overview_progress == 1 and
    .active_workspace == $ws_vertical_home and (.overview_motion.scroll | .held and
        ((.position - (.workspaces | index($ws_vertical_home)) - 0.5) | fabs) < 0.001) and
    ([.workspace_cards[] | select(.workspace == $ws_vertical_home)][0].rect[1] < ($overview_swipe_rest | .[1]))" "overview held half way up" ||
    fail G-SCROLL-OVERVIEW-SWIPE "150 units up did not hold the overview's cards half a workspace up: $(jq -c '{overview_open, overview_progress, active_workspace, scroll: .overview_motion.scroll, workspace_cards}' "$CSTATE")"
scrot "$ARTIFACTS/24p-overview-swipe-held.png" >/dev/null
strip_swipe update 0 -90 60020
strip_swipe end 0 0 60600
cstate "(.touchpad_swipe.active | not) and .active_workspace == $ws_vertical_home + 1 and .overview_open and .overview_progress == 1 and
    $overview_swipe_settled" "overview swiped to the workspace below" ||
    fail G-SCROLL-OVERVIEW-SWIPE "three fingers up did not go to the next workspace with the overview open"
strip_swipe begin 0 0 61000
strip_swipe update 0 240 61010
strip_swipe end 0 0 61600
cstate "(.touchpad_swipe.active | not) and .active_workspace == $ws_vertical_home and .overview_open and .overview_progress == 1 and
    $overview_swipe_settled" "overview swiped back up" ||
    fail G-SCROLL-OVERVIEW-SWIPE "three fingers down did not return to the workspace with the overview open"
strip_swipe begin 0 0 62000 4
strip_swipe update 0 400 62010
strip_swipe end 0 0 62600
cstate "(.touchpad_swipe.active | not) and (.overview_open | not) and .overview_progress == 0 and .active_workspace == $ws_vertical_home" "four fingers closed the overview" ||
    fail G-SCROLL-OVERVIEW-SWIPE "four fingers down did not close the overview"
tuna_gsettings_set org.tuna.shell.wm layout-mode windowed
cstate ".session_mode == \"gnome\" and .active_workspace == $ws_vertical_home" "floating after the overview swipe" ||
    fail G-SCROLL-OVERVIEW-SWIPE "the proof did not end in the layout and workspace it started from"
pass G-SCROLL-OVERVIEW-SWIPE "in scroll mode's open overview three fingers up hold the workspace column part way and go to the next workspace, down returns, and four fingers down close the overview"
sleep 1

# GNOME's workspace switcher popup: a dark pill above the bottom edge
# right after a workspace key.
xdotool key super+Page_Down
sleep 0.3
scrot "$ARTIFACTS/24f-workspace-popup.png" >/dev/null
# shellcheck disable=SC2046
# Sample the pill body between its page dots; sampling the left dot's
# antialiased edge made a visible pill fail the dark-surface threshold.
set -- $(px "$ARTIFACTS/24f-workspace-popup.png" $((WIDTH / 2)) $((HEIGHT - 59 - 28)))
xdotool key super+Page_Up
if [ "${1:-0}" -ge 70 ] || [ "${2:-0}" -ge 70 ] || [ "${3:-0}" -ge 75 ]; then
    fail G-WS-POPUP "no switcher pill above the bottom edge (pixel ${1:-?} ${2:-?} ${3:-?})"
fi
pass G-WS-POPUP "a workspace key shows GNOME's workspace switcher popup"
sleep 1

# The popup and the Activities dots on the frozen animation clock (#596).
# workspaceSwitcherPopup.js:10-11,93-121: only a hidden popup fades in
# (ANIMATION_TIME 100 ms ease-out-quad); a key while it shows is opaque at
# once and restarts DISPLAY_TIMEOUT (600 ms); then it fades out over 100 ms.
# panel.js:178-195: the dots' expansion follows the workspace animation's
# 250 ms ease-out-cubic. The shell traces each frame (TUNA_TRANSIENT_TRACE);
# scripts/lib/ws-anim-proof.py recomputes GNOME's values independently.
ws_here() { ws_from=$(($(wc -l <"$LOG") + 1)); }
ws_check() {
    ws_command=$1
    shift
    "$PY" "$ROOT/scripts/lib/ws-anim-proof.py" "$ws_command" "$LOG" "$ws_from" "$@"
}
# Before freezing the clock, the dots must have finished any scale-in or
# scale-out on the real clock (panel.js:101-127, 500 ms): a removal that
# is still running when time jumps to the frozen base never completes,
# and its dot stays drawn beside the live ones.
ws_settle() {
    ws_from=1
    ws_check settled || fail "$1" "the Activities dots were still scaling in or out before the clock froze"
}
# The pill body's pixel ("r g b") in a fresh capture named $1. Windows
# slide behind the pill on the same clock, so only the opaque pill is
# compared with a threshold; the other captures are evidence.
ws_pixel() {
    sleep 0.3
    scrot -o "$ARTIFACTS/$1.png" >/dev/null 2>&1 || true
    px "$ARTIFACTS/$1.png" $((WIDTH / 2)) $((HEIGHT - 59 - 28))
}
ws_home="$(jq -r '.active_workspace' "$CSTATE")"
[ "$ws_home" = 0 ] || fail G-WS-POPUP-CLOCK "expected to start on the first workspace, not $ws_home"
ws_settle G-WS-DOTS-CLOCK
anim_clock 0
cstate '.animation_clock_manual and .motion_policy == "full"' "popup clock frozen" ||
    fail G-WS-POPUP-CLOCK "the animation clock did not freeze"
ws_here
xdotool key super+Page_Down
ws_check line "ws-popup display index=1 count=2 visible=false clock=manual" ||
    fail G-WS-POPUP-CLOCK "Super+Page_Down did not display the hidden popup for workspace 2 of 2"
ws_check line "ws-popup fade to=1 from=0.0000 duration=100 clock=manual" ||
    fail G-WS-POPUP-CLOCK "the hidden popup did not start a 100 ms fade-in on the frozen clock"
ws_check popup 0 || fail G-WS-POPUP-CLOCK "the popup was not transparent 0 ms in"
ws_check line "ws-dots set count=2 active=1 from=0.0000 motion=true clock=manual" ||
    fail G-WS-DOTS-CLOCK "the dots did not start moving to workspace 2 on the frozen clock"
ws_check dots 0 || fail G-WS-DOTS-CLOCK "the dots moved while the clock was frozen"
anim_clock 50
ws_check popup 0.75 || fail G-WS-POPUP-CLOCK "the popup was not 75% opaque 50 ms in (ease-out-quad)"
ws_half="$(ws_pixel 24f2-workspace-popup-50ms)"
anim_clock 100
ws_check popup 1 || fail G-WS-POPUP-CLOCK "the popup was not opaque 100 ms in"
# shellcheck disable=SC2046
set -- $(ws_pixel 24f3-workspace-popup-100ms)
if [ "${1:-0}" -ge 70 ] || [ "${2:-0}" -ge 70 ] || [ "${3:-0}" -ge 75 ]; then
    fail G-WS-POPUP-CLOCK "no opaque switcher pill drawn 100 ms in (pixel ${1:-?} ${2:-?} ${3:-?}; 50 ms: $ws_half)"
fi
anim_clock 125
# Ease-out-cubic is 87.5% of the way at half time.
ws_check dots 0.875 || fail G-WS-DOTS-CLOCK "the dots were not 87.5% of the way to workspace 2 at 125 ms"
scrot -o "$ARTIFACTS/24f4-workspace-dots-125ms.png" >/dev/null 2>&1 || true
anim_clock 250
ws_check dots 1 || fail G-WS-DOTS-CLOCK "the dots had not settled on workspace 2 at 250 ms"
anim_clock 599
ws_check absent "ws-popup fade to=0" --timeout 1.5 ||
    fail G-WS-POPUP-CLOCK "the popup began fading out before DISPLAY_TIMEOUT (600 ms)"
anim_clock 650
ws_check line "ws-popup fade to=0 from=1.0000 duration=100 clock=manual" ||
    fail G-WS-POPUP-CLOCK "the popup did not fade out 600 ms after the key"
ws_check popup 0.25 || fail G-WS-POPUP-CLOCK "the popup was not 25% opaque 50 ms into its fade-out"
scrot -o "$ARTIFACTS/24f5-workspace-popup-650ms.png" >/dev/null 2>&1 || true
anim_clock 700
ws_check line "ws-popup hidden" || fail G-WS-POPUP-CLOCK "the popup was not hidden 100 ms into its fade-out"
# Back, then a key on the first workspace while the popup fades in: GNOME
# goes nowhere but redisplays it opaque at once and restarts the timeout.
ws_here
xdotool key super+Page_Up
ws_check line "ws-popup fade to=1 from=0.0000 duration=100 clock=manual" ||
    fail G-WS-POPUP-CLOCK "Super+Page_Up did not fade the hidden popup in"
ws_check line "ws-dots set count=2 active=0 from=1.0000 motion=true clock=manual" ||
    fail G-WS-DOTS-CLOCK "the dots did not start back to workspace 1"
anim_clock 750
ws_check popup 0.75 || fail G-WS-POPUP-CLOCK "the popup was not 75% opaque 50 ms into the second fade-in"
ws_here
xdotool key super+Page_Up
ws_check line "ws-popup display index=0 count=2 visible=true clock=manual" ||
    fail G-WS-POPUP-CLOCK "Super+Page_Up on the first workspace did not redisplay the popup"
ws_check popup 1 || fail G-WS-POPUP-CLOCK "a key while the popup faded in did not make it opaque at once"
cstate '.active_workspace == 0' "first workspace kept" ||
    fail G-WS-POPUP-CLOCK "Super+Page_Up left the first workspace"
anim_clock 825
ws_check dots 0.125 || fail G-WS-DOTS-CLOCK "the dots were not 87.5% of the way back 125 ms in"
anim_clock 950
ws_check dots 0 || fail G-WS-DOTS-CLOCK "the dots had not settled back 250 ms in"
anim_clock 1349
ws_check absent "ws-popup fade to=0" --timeout 1.5 ||
    fail G-WS-POPUP-CLOCK "the repeated key did not restart the 600 ms timeout"
anim_clock 1400
ws_check popup 0.25 || fail G-WS-POPUP-CLOCK "the popup was not 25% opaque 650 ms after the repeated key"
anim_clock 1450
ws_check line "ws-popup hidden" || fail G-WS-POPUP-CLOCK "the popup did not hide after the repeated key"
pass G-WS-POPUP-CLOCK "the switcher popup fades in over 100 ms ease-out-quad (0/0.75/1 at 0/50/100 ms, drawn pill darkening), holds 600 ms, fades out (0.25 at 650 ms, hidden at 700 ms); a key on the first workspace redisplays it opaque at once and restarts the timeout"
pass G-WS-DOTS-CLOCK "the Activities dots match panel.js 51 at 0/125/250 ms of a key switch each way (ease-out-cubic, 87.5% half way)"
# Reduced Motion keeps the popup's fade and snaps the dots; animations off
# snap both.
ws_clock=2000
for ws_policy in reduce off; do
    if [ "$ws_policy" = reduce ]; then
        tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
        cstate '.motion_policy == "fade-only"' "reduced popup" ||
            fail G-WS-POPUP-POLICY "Reduced Motion did not reach the session"
        ws_fade=100
    else
        tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
        tuna_gsettings_set org.gnome.desktop.interface enable-animations false
        cstate '.motion_policy == "off"' "popup animations off" ||
            fail G-WS-POPUP-POLICY "enable-animations false did not reach the session"
        ws_fade=0
    fi
    anim_clock "$ws_clock"
    ws_here
    xdotool key super+Page_Down
    ws_check line "ws-popup fade to=1 from=0.0000 duration=$ws_fade clock=manual" ||
        fail G-WS-POPUP-POLICY "$ws_policy: the popup's fade-in was not ${ws_fade} ms"
    ws_check line "ws-dots set count=2 active=1 from=0.0000 motion=false clock=manual" ||
        fail G-WS-DOTS-POLICY "$ws_policy: the dots did not take the switch without motion"
    ws_check dots 1 || fail G-WS-DOTS-POLICY "$ws_policy: the dots did not land on workspace 2 at once"
    if [ "$ws_policy" = reduce ]; then
        anim_clock $((ws_clock + 50))
        ws_check popup 0.75 || fail G-WS-POPUP-POLICY "Reduced Motion dropped the popup's fade"
    else
        ws_check popup 1 || fail G-WS-POPUP-POLICY "animations off did not show the popup at once"
    fi
    anim_clock $((ws_clock + 600 + ws_fade))
    ws_check line "ws-popup hidden" || fail G-WS-POPUP-POLICY "$ws_policy: the popup did not hide"
    ws_here
    xdotool key super+Page_Up
    cstate '.active_workspace == 0' "$ws_policy home" || fail G-WS-POPUP-POLICY "$ws_policy: could not return"
    ws_clock=$((ws_clock + 2000))
    anim_clock "$ws_clock"
    ws_check line "ws-popup hidden" || fail G-WS-POPUP-POLICY "$ws_policy: the second popup did not hide"
done
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.motion_policy == "full"' "popup motion restored" || fail G-WS-POPUP-POLICY "could not restore motion"
real_clock || fail G-WS-POPUP-CLOCK "removing the clock file did not resume real time"
pass G-WS-POPUP-POLICY "Reduced Motion keeps the popup's 100 ms fade, animations off show and hide it at once"
pass G-WS-DOTS-POLICY "Reduced Motion and animations off move the dots to the new workspace at once"
sleep 1

# GNOME's keyboard workspace switch (workspaceAnimation.js): both
# workspaces slide 250 ms ease-out-cubic as a render offset, a second
# press retargets from where the strip is drawn, fade-only motion
# crossfades in place and with animations off the switch is instant. The
# animation clock freezes time so each frame is sampled exactly; the
# compositor records each switch's timing.
slide_last() { jq -c '.workspace_slide.history[-1]' "$CSTATE"; }
slide_settled() {
    cstate ".active_workspace == $1 and .workspace_slide.in_flight == null and (.workspace_slide.history | length) > 0 and .workspace_slide.history[-1].to == $1" "$2"
}
# A key switches the model on input, but the slide starts at the frame
# that observes it: wait for that frame before moving the frozen clock,
# or the slide starts at the later time and never reaches its end.
slide_began() {
    cstate ".active_workspace == $1 and .workspace_slide.in_flight.record.to == $1" "$2"
}
slide_home="$(jq -r '.active_workspace' "$CSTATE")"
anim_clock 10000
cstate '.animation_clock_manual and .motion_policy == "full"' "slide clock frozen" ||
    fail G-WORKSPACE-SLIDE "the animation clock did not freeze"
xdotool key super+Page_Down
# Frozen at the start: the model switched, the old workspace still fills the screen.
cstate ".active_workspace == $slide_home + 1 and (.workspace_slide.in_flight | .position == .from_slot and .to_slot == .from_slot + 1 and .record.motion == \"slide\")" "slide started" ||
    fail G-WORKSPACE-SLIDE "Super+Page_Down did not start a slide from the current workspace"
# At each time gnome-shell 51.2 was sampled (workspace-motion.js), the strip
# is where GNOME drew it.
slide_gnome="$ROOT/tests/gnome-reference/workspace-motion-reference.json"
for slide_ms in 31 62 125 188; do
    slide_expected="$(jq -er --argjson t "$slide_ms" '.switch.samples[] | select(.t_ms == $t) | .progress' "$slide_gnome")" ||
        fail G-WORKSPACE-SLIDE-GNOME51 "the GNOME 51 capture has no sample at $slide_ms ms"
    anim_clock $((10000 + slide_ms))
    if [ "$slide_ms" = 125 ]; then
        # Ease-out-cubic is 87.5% of the way at half time.
        cstate '.workspace_slide.in_flight | ((.position - .from_slot) - 0.875 | . < 0.001 and . > -0.001)' "slide half way" ||
            fail G-WORKSPACE-SLIDE "the slide was not 87.5% across at 125 ms"
        snapshot_state "$CSTATE" "$ARTIFACTS/workspace-slide-in-flight.json"
        scrot "$ARTIFACTS/24g-workspace-slide-mid.png" >/dev/null 2>&1 || true
    fi
    cstate ".workspace_slide.in_flight | ((.position - .from_slot) - $slide_expected | . < 0.001 and . > -0.001)" "slide at GNOME's $slide_ms ms position" ||
        fail G-WORKSPACE-SLIDE-GNOME51 "the slide was not $slide_expected across at $slide_ms ms, where GNOME 51 drew it"
done
anim_clock 10250
slide_settled $((slide_home + 1)) "slide settled" || fail G-WORKSPACE-SLIDE "the slide had not settled at 250 ms"
pass G-WORKSPACE-SLIDE-GNOME51 "a key switch's slide is within 0.001 of the gnome-shell 51.2 capture at 31/62/125/188 ms and settled at 250 ms"
slide_last >"$ARTIFACTS/workspace-slide-key.json"
jq -e --argjson home "$slide_home" \
    '.motion == "slide" and (.gesture | not) and .from == $home and .to == $home + 1
     and .duration_ms == 250 and .elapsed_ms == 250 and .frames >= 2 and (.reversed | not)' \
    "$ARTIFACTS/workspace-slide-key.json" >/dev/null ||
    fail G-WORKSPACE-SLIDE "the key switch did not slide 250 ms: $(cat "$ARTIFACTS/workspace-slide-key.json")"
xdotool key super+Page_Up
slide_began "$slide_home" "sliding back" || fail G-WORKSPACE-SLIDE "Super+Page_Up did not start a slide back"
anim_clock 10600
if ! slide_settled "$slide_home" "slid back"; then
    # Same late-start hazard as the crossfades below: a loaded runner can
    # process the key after the tick above, starting the slide at 10600
    # against the frozen manual clock. Cover it with one more advance
    # (still below the next section's 11000 base) and re-check.
    anim_clock 10900
    slide_settled "$slide_home" "slid back" || fail G-WORKSPACE-SLIDE "Super+Page_Up did not slide back"
fi
# Twice in quick succession: the second press carries on from the drawn
# offset and ends two workspaces over, never moving backwards. Dynamic
# workspaces end at one empty workspace and Right there stays put (mutter
# clamps, workspace.c:1312-1321), so hold enough fixed workspaces for two
# steps over (G-WS-FIXED proves the fixed count itself).
slide_dynamic="$(gsettings get org.gnome.mutter dynamic-workspaces)"
slide_num="$(gsettings get org.gnome.desktop.wm.preferences num-workspaces)"
slide_count="$(jq '.workspaces | length' "$CSTATE")"
tuna_gsettings_set org.gnome.desktop.wm.preferences num-workspaces $((slide_home + 3))
tuna_gsettings_set org.gnome.mutter dynamic-workspaces false
cstate ".multitasking.dynamic_workspaces == false and (.workspaces | length) == $((slide_home + 3)) and .active_workspace == $slide_home" "fixed slide workspaces" ||
    fail G-WORKSPACE-SLIDE "could not hold $((slide_home + 3)) fixed workspaces for the double press"
anim_clock 11000
xdotool key super+Page_Down
slide_began $((slide_home + 1)) "first press" ||
    fail G-WORKSPACE-SLIDE "the first press did not start a slide"
anim_clock 11060
cstate '.workspace_slide.in_flight.position > .workspace_slide.in_flight.from_slot' "first press moving" ||
    fail G-WORKSPACE-SLIDE "the first slide did not move"
first_position="$(jq '.workspace_slide.in_flight.position' "$CSTATE")"
xdotool key super+Page_Down
slide_began $((slide_home + 2)) "retargeted" ||
    fail G-WORKSPACE-SLIDE "the second press did not start a slide toward the next workspace"
cstate ".active_workspace == $slide_home + 2 and (.workspace_slide.in_flight | .record.retargets == 1 and ((.position - $first_position) | . < 0.001 and . > -0.001))" "retargeted" ||
    fail G-WORKSPACE-SLIDE "the second press jumped instead of retargeting from the drawn offset"
snapshot_state "$CSTATE" "$ARTIFACTS/workspace-slide-retarget-in-flight.json"
anim_clock 11310
slide_settled $((slide_home + 2)) "double press settled" ||
    fail G-WORKSPACE-SLIDE "two rapid Super+Page_Down did not end two workspaces over"
slide_last >"$ARTIFACTS/workspace-slide-retarget.json"
jq -e --argjson home "$slide_home" \
    '.motion == "slide" and .from == $home and .to == $home + 2 and .retargets == 1
     and (.reversed | not) and .elapsed_ms == 310' "$ARTIFACTS/workspace-slide-retarget.json" >/dev/null ||
    fail G-WORKSPACE-SLIDE "the second press did not retarget forwards: $(cat "$ARTIFACTS/workspace-slide-retarget.json")"
# Page_Up steps back through the workspaces the double press passed.
slide_clock=11400
while [ "$(jq -r '.active_workspace' "$CSTATE")" != "$slide_home" ]; do
    [ "$slide_clock" -lt 13000 ] || fail G-WORKSPACE-SLIDE "could not return home"
    slide_from="$(jq -r '.active_workspace' "$CSTATE")"
    xdotool key super+Page_Up
    cstate ".active_workspace != $slide_from and .workspace_slide.in_flight.record.to == .active_workspace" "stepping home" ||
        fail G-WORKSPACE-SLIDE "Super+Page_Up did not start a slide back"
    slide_clock=$((slide_clock + 400))
    anim_clock "$slide_clock"
    cstate '.workspace_slide.in_flight == null' "stepped home" || fail G-WORKSPACE-SLIDE "the slide back did not settle"
done
tuna_gsettings_set org.gnome.mutter dynamic-workspaces "$slide_dynamic"
tuna_gsettings_set org.gnome.desktop.wm.preferences num-workspaces "$slide_num"
cstate ".multitasking.dynamic_workspaces == $slide_dynamic and (.workspaces | length) == $slide_count and .active_workspace == $slide_home" "slide workspaces restored" ||
    fail G-WORKSPACE-SLIDE "could not restore the workspaces after the double press"
# Reduced motion keeps fades: the workspaces crossfade in place.
tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
cstate '.motion_policy == "fade-only"' "fade-only slide" ||
    fail G-WORKSPACE-SLIDE "reduced motion did not reach the compositor"
anim_clock 14000
xdotool key super+Page_Down
slide_began $((slide_home + 1)) "crossfade started" || fail G-WORKSPACE-SLIDE "fade-only motion did not start a switch"
anim_clock 14125
cstate ".active_workspace == $slide_home + 1 and .workspace_slide.in_flight.record.motion == \"fade\"" "crossfading" ||
    fail G-WORKSPACE-SLIDE "fade-only motion did not crossfade"
anim_clock 14250
if ! slide_settled $((slide_home + 1)) "crossfade settled"; then
    # A loaded runner can process the keypress after the tick above, so the
    # fade starts late against the frozen manual clock and never settles.
    # Advance past any such late start and re-check before failing.
    anim_clock 14750
    slide_settled $((slide_home + 1)) "crossfade settled" || fail G-WORKSPACE-SLIDE "the crossfade did not settle in 250 ms"
fi
xdotool key super+Page_Up
slide_began "$slide_home" "crossfading back" || fail G-WORKSPACE-SLIDE "fade-only motion did not start the switch back"
anim_clock 14600
if ! slide_settled "$slide_home" "crossfade back"; then
    # Same late-start hazard as above: the fade back can start at the final
    # tick and freeze at elapsed zero. Cover it with one more advance.
    anim_clock 15100
    slide_settled "$slide_home" "crossfade back" || fail G-WORKSPACE-SLIDE "could not crossfade back"
fi
tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
cstate '(.animations_enabled | not)' "slide animations off" ||
    fail G-WORKSPACE-SLIDE "enable-animations false did not reach the compositor"
xdotool key super+Page_Down
slide_settled $((slide_home + 1)) "instant switch" || fail G-WORKSPACE-SLIDE "the switch failed with animations off"
slide_last >"$ARTIFACTS/workspace-slide-off.json"
jq -e '.motion == "off" and .frames == 0 and .elapsed_ms == 0' "$ARTIFACTS/workspace-slide-off.json" >/dev/null ||
    fail G-WORKSPACE-SLIDE "the switch animated with animations off: $(cat "$ARTIFACTS/workspace-slide-off.json")"
xdotool key super+Page_Up
slide_settled "$slide_home" "instant back" || fail G-WORKSPACE-SLIDE "could not return home with animations off"
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.animations_enabled and .motion_policy == "full"' "slide animations restored" ||
    fail G-WORKSPACE-SLIDE "could not restore animations"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '(.animation_clock_manual | not)' "slide clock resumed" || fail G-WORKSPACE-SLIDE "the animation clock did not resume"
pass G-WORKSPACE-SLIDE "Super+Page_Down slides 250 ms (87.5% at 125 ms), a second press retargets from the drawn offset, fade-only crossfades and animations off switches instantly"
sleep 1

# Scroll mode stacks workspaces vertically, as niri does (ADR 0016, #1669):
# the same switch moves the leaving window up there, and sideways in the
# floating and Mosaic layouts. A window of its own is on the starting
# workspace, so there is always one to see leave.
real_clock || fail G-SCROLL-VERTICAL-SLIDE "the animation clock was not real before the vertical slide"
vslide_layout="$(gsettings get org.tuna.shell.wm layout-mode)"
vslide_home="$(jq -r '.active_workspace' "$CSTATE")"
vslide_count="$(jq '.windows | length' "$CSTATE")"
WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Vertical Slide" '#1a5fb4' >"$ARTIFACTS/vertical-slide-probe.log" 2>&1 &
SCROLL_PROBE_PID=$!
cstate ".focused != null and (.windows | length) == $((vslide_count + 1)) and .active_workspace == $vslide_home" "vertical slide window" ||
    fail G-SCROLL-VERTICAL-SLIDE "the window for the slide did not open"
vslide_window="$(jq -r '.focused' "$CSTATE")"
# vslide_switch LAYOUT READY CLOCK DRAWN: enter LAYOUT, wait for READY,
# freeze the clock at CLOCK, press Super+Page_Down and check DRAWN half way.
vslide_switch() {
    tuna_gsettings_set org.tuna.shell.wm layout-mode "$1"
    cstate "$2 and .active_workspace == $vslide_home and .focused == $vslide_window" "$1 layout" ||
        fail G-SCROLL-VERTICAL-SLIDE "layout-mode $1 did not take effect"
    sleep 1
    anim_clock "$3"
    cstate '.animation_clock_manual and .motion_policy == "full"' "$1 slide clock frozen" ||
        fail G-SCROLL-VERTICAL-SLIDE "the animation clock did not freeze in $1"
    xdotool key super+Page_Down
    slide_began $((vslide_home + 1)) "$1 slide started" ||
        fail G-SCROLL-VERTICAL-SLIDE "Super+Page_Down did not start a slide in $1"
    anim_clock $(($3 + 125))
    cstate ".workspace_slide.in_flight | .window_dx[\"$vslide_window\"] as \$dx | .window_dy[\"$vslide_window\"] as \$dy | $4" "$1 slide half way" ||
        fail G-SCROLL-VERTICAL-SLIDE "the $1 slide ran on the wrong axis: $(jq -c '.workspace_slide.in_flight' "$CSTATE")"
    snapshot_state "$CSTATE" "$ARTIFACTS/vertical-slide-$1.json"
    scrot -o "$ARTIFACTS/24g-vertical-slide-$1.png" >/dev/null 2>&1 || true
    anim_clock $(($3 + 400))
    slide_settled $((vslide_home + 1)) "$1 slide settled" ||
        fail G-SCROLL-VERTICAL-SLIDE "the $1 slide did not settle"
    xdotool key super+Page_Up
    slide_began "$vslide_home" "$1 slide back" ||
        fail G-SCROLL-VERTICAL-SLIDE "Super+Page_Up did not start a slide back in $1"
    anim_clock $(($3 + 800))
    slide_settled "$vslide_home" "$1 slid back" ||
        fail G-SCROLL-VERTICAL-SLIDE "the $1 slide back did not settle"
    real_clock || fail G-SCROLL-VERTICAL-SLIDE "the animation clock did not resume after $1"
}
vslide_sideways='.axis == "horizontal" and .target_dx != 0 and .target_dy == 0 and $dx < 0 and $dy == 0'
vslide_switch scrolling '.session_mode == "scroll"' 16000 \
    '.axis == "vertical" and .target_dx == 0 and .target_dy != 0 and $dx == 0 and $dy < 0'
vslide_switch windowed '.session_mode == "gnome" and (.mosaic.active | not)' 17000 "$vslide_sideways"
vslide_switch mosaic '.session_mode == "gnome" and .mosaic.active' 18000 "$vslide_sideways"
tuna_gsettings_set org.tuna.shell.wm layout-mode "$vslide_layout"
kill "$SCROLL_PROBE_PID" 2>/dev/null || true
SCROLL_PROBE_PID=""
cstate ".session_mode == \"gnome\" and (.mosaic.active | not) and (.windows | length) == $vslide_count and .active_workspace == $vslide_home" "layout restored after the vertical slide" ||
    fail G-SCROLL-VERTICAL-SLIDE "could not restore the layout, windows and workspace"
pass G-SCROLL-VERTICAL-SLIDE "Super+Page_Down slides the leaving window straight up in scroll mode, and sideways in the windowed and mosaic layouts"
sleep 1

# Bump at the first workspace (#1726, gnome-shell!2537; ahead of GNOME, off
# by default): Super+Page_Up where there is nothing before moves the strip
# a short way past the edge and springs it back. The animation clock
# freezes time so the offset is sampled exactly.
edge_home="$(jq -r '.active_workspace' "$CSTATE")"
cstate '.workspace_slide.edge_feedback == false and .workspace_slide.in_flight == null' "edge feedback off by default" ||
    fail G-WS-EDGE-OFF "org.tuna.shell.workspaces edge-feedback is not off by default"
edge_before="$(jq '.workspace_slide.history | length' "$CSTATE")"
anim_clock 20000
xdotool key super+Page_Up
sleep 1
anim_clock 20150
sleep 1
cstate ".active_workspace == $edge_home and .workspace_slide.in_flight == null and (.workspace_slide.history | length) == $edge_before" "no bump with the key off" ||
    fail G-WS-EDGE-OFF "the strip moved at the first workspace with edge-feedback off: $(jq -c '.workspace_slide' "$CSTATE")"
pass G-WS-EDGE-OFF "with edge-feedback off (the default) Super+Page_Up on the first workspace moves nothing, as in GNOME 51"

tuna_gsettings_set org.tuna.shell.workspaces edge-feedback true
cstate '.workspace_slide.edge_feedback' "edge feedback on" ||
    fail G-WS-EDGE-BUMP "edge-feedback true did not reach the compositor"
edge_dir=-1
anim_clock 21000
xdotool key super+Page_Up
cstate ".active_workspace == $edge_home and .workspace_slide.in_flight.record.edge == $edge_dir and (.workspace_slide.in_flight | .position == .from_slot and .to_slot == .from_slot)" "bump started" ||
    fail G-WS-EDGE-BUMP "Super+Page_Up on the first workspace did not start a bump: $(jq -c '.workspace_slide' "$CSTATE")"
anim_clock 21150
# Half way the view is at the peak, 0.04 of a workspace before the first.
cstate '.workspace_slide.in_flight | ((.position - .from_slot) + 0.04 | . < 0.001 and . > -0.001)' "bump peak" ||
    fail G-WS-EDGE-BUMP "the bump was not 0.04 workspaces past the edge at 150 ms: $(jq -c '.workspace_slide.in_flight' "$CSTATE")"
snapshot_state "$CSTATE" "$ARTIFACTS/workspace-edge-bump-peak.json"
anim_clock 21300
cstate ".active_workspace == $edge_home and .workspace_slide.in_flight == null and .workspace_slide.history[-1].edge == $edge_dir and .workspace_slide.history[-1].to == $edge_home" "bump settled" ||
    fail G-WS-EDGE-BUMP "the bump did not spring back to the first workspace at 300 ms: $(jq -c '.workspace_slide' "$CSTATE")"
slide_last >"$ARTIFACTS/workspace-edge-bump.json"
pass G-WS-EDGE-BUMP "Super+Page_Up on the first workspace bumps the strip 0.04 workspaces past the edge and returns it exactly in 300 ms"

# Reduced Motion: nothing moves, only the switcher popup shows.
tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
cstate '.motion_policy == "fade-only"' "edge fade-only" ||
    fail G-WS-EDGE-MOTION "reduced motion did not reach the compositor"
edge_before="$(jq '.workspace_slide.history | length' "$CSTATE")"
anim_clock 22000
xdotool key super+Page_Up
sleep 1
anim_clock 22150
sleep 1
cstate ".active_workspace == $edge_home and .workspace_slide.in_flight == null and (.workspace_slide.history | length) == $edge_before" "no bump under reduced motion" ||
    fail G-WS-EDGE-MOTION "the strip moved at the first workspace under Reduced Motion: $(jq -c '.workspace_slide' "$CSTATE")"
tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
tuna_gsettings_reset org.tuna.shell.workspaces edge-feedback
cstate '.workspace_slide.edge_feedback == false and .motion_policy == "full"' "edge feedback restored" ||
    fail G-WS-EDGE-MOTION "could not restore edge-feedback and motion"
rm -f "$TUNA_ANIMATION_CLOCK"
cstate '(.animation_clock_manual | not)' "edge clock resumed" || fail G-WS-EDGE-MOTION "the animation clock did not resume"
pass G-WS-EDGE-MOTION "Reduced Motion keeps the strip still at the first workspace even with edge-feedback on"
sleep 1

# Exercise the normal three-finger handler with nested synthetic phases.
# Physical touchpad/libinput qualification remains a separate hardware gate.
swipe_sequence=100
gesture_home="$(jq -r '.active_workspace' "$CSTATE")"
# GNOME commits a slow release past half a workspace (400px of travel).
swipe_phase begin 0 0
swipe_phase update -240 0
swipe_phase end 0 0
cstate ".active_workspace == $gesture_home + 1 and (.overview_open | not)" "left swipe" ||
    fail G-SWIPE-DIRECTIONS "three-finger left did not select the next workspace"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-next-workspace.json"
swipe_phase begin 0 0
swipe_phase update 240 0
swipe_phase end 0 0
cstate ".active_workspace == $gesture_home and (.overview_open | not)" "right swipe" ||
    fail G-SWIPE-DIRECTIONS "three-finger right did not restore the previous workspace"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-previous-workspace.json"
pass G-SWIPE-DIRECTIONS "nested three-finger left/right switch and restore the exact workspace"

# The strip follows the fingers while they are down (1 workspace per
# 400px), and a slow release short of half way goes back.
slide_settled "$gesture_home" "swipe start" || fail G-SWIPE-FOLLOW "the restore swipe did not settle"
# swipe_event PHASE DX DY TIME [PAUSE]; swipe_at is the sideways one.
swipe_event() {
    swipe_sequence=$((swipe_sequence + 1))
    printf '{"phase":"%s","dx":%s,"dy":%s,"time":%s,"sequence":%s}\n' \
        "$1" "$2" "$3" "$4" "$swipe_sequence" >"$TUNA_PROOF_SWIPE_INPUT.tmp"
    mv "$TUNA_PROOF_SWIPE_INPUT.tmp" "$TUNA_PROOF_SWIPE_INPUT"
    swipe_consumed "$swipe_sequence"
    sleep "${5:-0.2}"
}
swipe_at() { swipe_event "$1" "$2" 0 "$3" "${4:-0.2}"; }
held_at() {
    cstate "(.workspace_slide.in_flight | .following and ((.position - (.strip | index($gesture_home)) - $1) | . < 0.001 and . > -0.001)) and .active_workspace == $gesture_home" "$2"
}
# Event times are explicit so the release velocity never depends on how
# quickly the runner delivers the phases.
swipe_at begin 0 30000
swipe_at update -100 30010
held_at 0.25 "a quarter over" || fail G-SWIPE-FOLLOW "100px of travel did not hold the strip a quarter over"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-follow-quarter.json"
swipe_at update -60 30020
held_at 0.4 "0.4 over" || fail G-SWIPE-FOLLOW "the strip did not keep following the fingers"
# Lifted 400 ms after the last movement: no velocity, so it snaps back.
swipe_at end 0 30420
slide_settled "$gesture_home" "cancelled swipe" || fail G-SWIPE-FOLLOW "a slow release under half way did not go back"
jq -e '.workspace_slide.history[-1] | .gesture and .motion == "slide"' "$CSTATE" >/dev/null ||
    fail G-SWIPE-FOLLOW "the cancelled swipe was not animated back"
pass G-SWIPE-FOLLOW "a held three-finger swipe drags the workspace strip and a slow short release slides back"

# At the first workspace, edge feedback stretches a held swipe past the
# strip's boundary and springs back on release. With the key off, the same
# gesture holds at the edge. The clock is frozen over the release: the
# spring-back lasts about 120 ms, shorter than cstate's 300 ms poll.
edge_swipe_home="$(jq -r '.active_workspace' "$CSTATE")"
tuna_gsettings_set org.tuna.shell.workspaces edge-feedback true
cstate '.workspace_slide.edge_feedback and .motion_policy == "full"' "swipe edge feedback on" ||
    fail G-WS-EDGE-STRETCH "edge-feedback did not enable swipe stretch"
anim_clock 0
cstate '.animation_clock_manual' "edge stretch clock frozen" ||
    fail G-WS-EDGE-STRETCH "the animation clock did not freeze"
swipe_at begin 0 90000
swipe_at update 100 90010
cstate ".active_workspace == $edge_swipe_home and (.workspace_slide.in_flight | .following and .from_slot == 0 and (.strip | index($edge_swipe_home)) == 0 and .position < .from_slot and .position > .from_slot - 0.12)" "swipe stretched past first workspace" ||
    fail G-WS-EDGE-STRETCH "the first-workspace swipe did not stretch past the edge by less than 0.12: $(jq -c '.workspace_slide.in_flight' "$CSTATE")"
snapshot_state "$CSTATE" "$ARTIFACTS/workspace-edge-stretch.json"
edge_stretch_position="$(jq -r '.workspace_slide.in_flight.position' "$CSTATE")"
edge_stretch_history="$(jq -c '.workspace_slide.history' "$CSTATE")"
swipe_at end 0 90420 0
cstate ".workspace_slide.in_flight != null and (.workspace_slide.in_flight | (.following | not) and .to_slot == 0 and .record.gesture and .record.motion == \"slide\" and .record.to == $edge_swipe_home)" "edge stretch released" ||
    fail G-WS-EDGE-STRETCH "releasing the stretched swipe did not start a fresh spring-back toward the first workspace: $(jq -c '.workspace_slide' "$CSTATE")"
edge_release_ms="$(jq '.workspace_slide.in_flight.record.duration_ms | floor' "$CSTATE")"
anim_clock $((edge_release_ms / 2))
cstate ".workspace_slide.in_flight != null and (.workspace_slide.in_flight | .position > $edge_stretch_position and .position < 0)" "edge stretch springs toward home" ||
    fail G-WS-EDGE-STRETCH "half way through its release the stretched strip was not moving back to the first workspace: $(jq -c '.workspace_slide' "$CSTATE")"
anim_clock $((edge_release_ms + 1))
slide_settled "$edge_swipe_home" "edge stretch settled" ||
    fail G-WS-EDGE-STRETCH "the edge stretch did not spring back to the first workspace"
# The settled slide must be this release's own record, not an earlier one.
cstate ".workspace_slide | .history != $edge_stretch_history and (.history[-1] | .gesture and .motion == \"slide\" and .to == $edge_swipe_home and .duration_ms > 0 and .frames > 0)" "edge stretch recorded" ||
    fail G-WS-EDGE-STRETCH "the spring-back left no new history record: $(jq -c '.workspace_slide' "$CSTATE")"
real_clock || fail G-WS-EDGE-STRETCH "the animation clock did not resume"

tuna_gsettings_reset org.tuna.shell.workspaces edge-feedback
cstate '(.workspace_slide.edge_feedback | not)' "swipe edge feedback off" ||
    fail G-WS-EDGE-STRETCH "edge-feedback did not reset to false"
swipe_at begin 0 91000
swipe_at update 100 91010
cstate ".active_workspace == $edge_swipe_home and (.workspace_slide.in_flight | .following and .from_slot == 0 and .position == .from_slot)" "swipe held at first workspace edge" ||
    fail G-WS-EDGE-STRETCH "the first-workspace swipe moved past the edge with edge-feedback off: $(jq -c '.workspace_slide.in_flight' "$CSTATE")"
swipe_at end 0 91420
slide_settled "$edge_swipe_home" "edge feedback off settled" ||
    fail G-WS-EDGE-STRETCH "the edge-feedback-off swipe did not settle at the first workspace"
pass G-WS-EDGE-STRETCH "edge-feedback stretches a held swipe by less than 0.12 past the first workspace and springs back; with the key off it holds at the edge"

# Release velocity decides the landing and the duration (swipeTracker.js):
# a fast short flick still switches, sooner than a slow drag finishes.
# Phases carry event times so the velocity is deterministic.
swipe_at begin 0 10000
swipe_at update -40 10008
swipe_at update -40 10016
swipe_at end 0 10024
slide_settled $((gesture_home + 1)) "flick" || fail G-SWIPE-VELOCITY "a fast 80px flick did not switch"
slide_last >"$ARTIFACTS/swipe-velocity-flick.json"
swipe_at begin 0 20000
swipe_at update 240 20010
swipe_at end 0 20500
slide_settled "$gesture_home" "slow drag" || fail G-SWIPE-VELOCITY "a slow drag past half way did not switch back"
slide_last >"$ARTIFACTS/swipe-velocity-drag.json"
flick_ms="$(jq '.duration_ms' "$ARTIFACTS/swipe-velocity-flick.json")"
drag_ms="$(jq '.duration_ms' "$ARTIFACTS/swipe-velocity-drag.json")"
if ! jq -e '.gesture and .velocity >= 0.6 and .duration_ms >= 100 and .duration_ms < 400' \
    "$ARTIFACTS/swipe-velocity-flick.json" >/dev/null ||
    ! jq -e '.gesture and .velocity == 0 and .duration_ms == 400' "$ARTIFACTS/swipe-velocity-drag.json" >/dev/null; then
    fail G-SWIPE-VELOCITY "release durations ignore velocity (flick ${flick_ms}ms, drag ${drag_ms}ms)"
fi
pass G-SWIPE-VELOCITY "a fast flick lands in ${flick_ms}ms, a slow drag in ${drag_ms}ms"

# The swipes GNOME 51's own trackers were handed (swipe-motion.js), event
# for event: the overview and the strip are held where GNOME drew them,
# and the release goes to the same place in the same time (P-IN-02). Each
# held point and settled state is saved as a frame beside the names GNOME's
# capture gives its own; no pixels are compared with GNOME's.
swipe_gnome="$ROOT/tests/gnome-reference/swipe-motion-reference.json"
swipe_gnome_get() {
    jq -r --arg name "$swipe_case" ".cases[] | select(.name == \$name) | $1" "$swipe_gnome"
}
# swipe_gnome_shot NAME: the state is already asserted; keep the frame once
# two captures in a row match, so the shell has drawn it.
swipe_gnome_shot() {
    swipe_shot="$ARTIFACTS/swipe-gnome51-$1.png"
    sleep 0.3
    scrot -o "$swipe_shot" >/dev/null || fail G-SWIPE-GNOME51 "could not capture $1"
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        mv "$swipe_shot" "$swipe_shot.previous"
        sleep 0.3
        scrot -o "$swipe_shot" >/dev/null || fail G-SWIPE-GNOME51 "could not capture $1"
        cmp -s "$swipe_shot" "$swipe_shot.previous" && break
    done
    rm -f "$swipe_shot.previous"
}
swipe_chrome_up='([.layers[].namespace] | contains(["tuna-shell-overview", "tuna-shell-dash"]))'
# swipe_gnome_case NAME BASE: replay the case with its times offset by BASE.
swipe_gnome_case() {
    swipe_case=$1
    swipe_axis="$(swipe_gnome_get .axis)"
    swipe_end="$(swipe_gnome_get .release.end_progress)"
    swipe_ms="$(swipe_gnome_get .release.duration_ms)"
    swipe_visible="$(swipe_gnome_get .settled.overview_visible)"
    swipe_landed=$((gesture_home + $(swipe_gnome_get .settled.active_workspace)))
    swipe_history="$(jq -c '.workspace_slide.history' "$CSTATE")"
    swipe_holds=0
    swipe_from=null
    # One word per event: phase, dx, dy, time and the progress held then.
    for swipe_word in $(swipe_gnome_get '. as $case | .events[] | . as $e |
        "\(.phase | ascii_downcase),\(.dx),\(.dy),\(.t_ms),\([$case.held[] | select(.t_ms == $e.t_ms) | .progress][0] // "-")"'); do
        IFS=, read -r swipe_kind swipe_dx swipe_dy swipe_t swipe_held <<EOF
$swipe_word
EOF
        swipe_event "$swipe_kind" "$swipe_dx" "$swipe_dy" $(($2 + swipe_t))
        [ "$swipe_held" = - ] && continue
        if [ "$swipe_axis" = vertical ]; then
            cstate "(.overview_state - $swipe_held | fabs < 0.001) and .overview_motion.drive.held and (.overview_open | not)" "$1 held at $swipe_t ms" ||
                fail G-SWIPE-GNOME51 "$1: the overview was not held at $swipe_held at $swipe_t ms, where GNOME 51 drew it"
            cstate "$swipe_chrome_up" "$1 search entry and dash at $swipe_t ms" ||
                fail G-SWIPE-GNOME51 "$1: held at $swipe_held without the search entry and dash GNOME 51 draws: $(jq -c '[.layers[].namespace]' "$CSTATE")"
        else
            held_at "$swipe_held" "$1 held at $swipe_t ms" ||
                fail G-SWIPE-GNOME51 "$1: the strip was not held $swipe_held over at $swipe_t ms, where GNOME 51 drew it"
        fi
        swipe_gnome_shot "$1-held-$swipe_holds"
        swipe_from=$swipe_held
        swipe_holds=$((swipe_holds + 1))
    done
    [ "$swipe_holds" = "$(swipe_gnome_get '.held | length')" ] ||
        fail G-SWIPE-GNOME51 "$1: compared $swipe_holds held positions, not every one captured"
    cstate ".active_workspace == $swipe_landed and .workspace_slide.in_flight == null and .overview_open == $swipe_visible and .overview_progress == (if $swipe_visible then 1 else 0 end)" "$1 settled" ||
        fail G-SWIPE-GNOME51 "$1: the swipe did not settle where GNOME 51's did"
    if [ "$swipe_axis" = vertical ]; then
        cstate ".overview_state == $swipe_end and (.overview_motion.release | .target == $swipe_end and (.duration_ms - $swipe_ms | fabs <= 1) and ($swipe_from == null or (.from - ($swipe_from // 0) | fabs < 0.001)))" "$1 release" 5 ||
            fail G-SWIPE-GNOME51 "$1: the release was not GNOME 51's ($swipe_end in $swipe_ms ms): $(jq -c '.overview_motion.release' "$CSTATE")"
    else
        cstate ".workspace_slide.history != $swipe_history and (.workspace_slide.history[-1] | .gesture and .to == $gesture_home + $swipe_end and (.duration_ms - $swipe_ms | fabs <= 1))" "$1 release" 5 ||
            fail G-SWIPE-GNOME51 "$1: the release was not GNOME 51's ($swipe_end in $swipe_ms ms): $(slide_last)"
    fi
    if [ "$swipe_axis" = vertical ] && [ "$swipe_visible" = false ]; then
        cstate "($swipe_chrome_up) | not" "$1 search entry and dash gone" 5 ||
            fail G-SWIPE-GNOME51 "$1: the search entry or dash stayed on the desktop"
    fi
    swipe_gnome_shot "$1-settled"
    snapshot_state "$CSTATE" "$ARTIFACTS/swipe-gnome51-$1.json"
}
swipe_names="$(jq -r '[.cases[].name] | join(" ")' "$swipe_gnome")"
[ "$swipe_names" = "overview-return overview-flick workspace-return workspace-flick" ] ||
    fail G-SWIPE-GNOME51 "the GNOME 51 capture does not have its four swipes: $swipe_names"
swipe_gnome_case overview-return 110000
swipe_gnome_case overview-flick 120000
xdotool key Escape
cstate '(.overview_open | not) and .overview_progress == 0' "captured flick closed" ||
    fail G-SWIPE-GNOME51 "the overview did not close after the captured flick"
swipe_gnome_case workspace-return 130000
swipe_gnome_case workspace-flick 140000
# Home again with a slow drag, which shows no switcher popup.
swipe_at begin 0 150000
swipe_at update 240 150010
swipe_at end 0 150500
slide_settled "$gesture_home" "captured swipes home" || fail G-SWIPE-GNOME51 "could not return to the first workspace"
"$PY" "$ROOT/scripts/lib/tuna-swipe-frames.py" "$swipe_gnome" "$ARTIFACTS" ||
    fail G-SWIPE-GNOME51 "Tuna's frames of the captured swipes are missing, blank or unmoved"
pass G-SWIPE-GNOME51 "GNOME 51's four captured swipes hold within 0.001 of its progress and release to its target within 1 ms of its duration, the search entry and dash mapped while held, each held and settled frame saved"

# The Activities dots follow a held three-finger swipe and settle on its
# release (#596): GNOME binds the primary monitor's swipe progress to the
# workspaces adjustment the dots read (workspaceAnimation.js:255-268,
# panel.js:144-145,178-195), so they track the fingers and then ease
# (out-cubic) over the swipe tracker's release time. The compositor sends
# each phase (WorkspaceProgress); the frozen clock samples the release.
# The held strip slides under every motion policy: GNOME's swipe paths
# never consult Reduced Motion, and animations off only zero the release
# (animationUtils.js:23-33).
slide_settled "$gesture_home" "dots swipe start" || fail G-WS-DOTS-SWIPE "the previous swipe did not settle"
[ "$gesture_home" = 0 ] || fail G-WS-DOTS-SWIPE "expected to start on the first workspace, not $gesture_home"
ws_settle G-WS-DOTS-SWIPE
ws_clock=0
anim_clock "$ws_clock"
cstate '.animation_clock_manual and .motion_policy == "full"' "swipe dots clock frozen" ||
    fail G-WS-DOTS-SWIPE "the animation clock did not freeze"
# One release: $1 the expected landing position, $2 the swipe's start time.
ws_release() {
    # shellcheck disable=SC2046
    set -- "$1" $(ws_check release)
    [ "$2" = "$1" ] || fail G-WS-DOTS-SWIPE "the release sent the dots to $2, not $1"
    ws_ms="$3"
    cstate "(.workspace_slide.in_flight.record.duration_ms - $ws_ms) | fabs <= 0.5" "strip release $ws_ms ms" 5 ||
        fail G-WS-DOTS-SWIPE "the dots' release time ${ws_ms} ms is not the strip's: $(jq -c '.workspace_slide.in_flight' "$CSTATE")"
    ws_whole=${ws_ms%.*}
    anim_clock $((ws_clock + ws_whole / 2))
    ws_check eased $((ws_whole / 2)) >/dev/null ||
        fail G-WS-DOTS-SWIPE "half way through the ${ws_ms} ms release the dots were not on GNOME's ease-out-cubic"
    scrot -o "$ARTIFACTS/24p-workspace-dots-release-$1.png" >/dev/null 2>&1 || true
    ws_clock=$((ws_clock + ws_whole + 1))
    anim_clock "$ws_clock"
    ws_check dots "$1" || fail G-WS-DOTS-SWIPE "the dots did not settle at $1 when the release ended"
}
ws_here
swipe_at begin 0 60000
swipe_at update -100 60010
held_at 0.25 "dots: a quarter over" || fail G-WS-DOTS-SWIPE "the strip was not held a quarter over"
ws_check line "ws-dots follow position=0.2500 duration=0.000 motion=true clock=manual" ||
    fail G-WS-DOTS-SWIPE "100px of travel did not tell the shell the strip is a quarter over"
ws_check dots 0.25 || fail G-WS-DOTS-SWIPE "the dots did not follow the fingers a quarter over"
scrot -o "$ARTIFACTS/24o-workspace-dots-swipe-quarter.png" >/dev/null 2>&1 || true
swipe_at update -60 60020
ws_check dots 0.4 || fail G-WS-DOTS-SWIPE "the dots did not keep following the fingers to 0.4"
# Lifted 400 ms after the last movement: no velocity, back to the start.
swipe_at end 0 60420
ws_release 0.0000
slide_settled "$gesture_home" "dots swipe back" || fail G-WS-DOTS-SWIPE "the slow release did not settle back"
# A fast short flick lands one workspace over, sooner.
ws_here
swipe_at begin 0 70000
swipe_at update -40 70008
swipe_at update -40 70016
swipe_at end 0 70024
ws_release 1.0000
ws_check absent "ws-popup display" --timeout 0 ||
    fail G-WS-DOTS-SWIPE "a swipe showed the switcher popup (GNOME's swipes never do)"
slide_settled $((gesture_home + 1)) "dots flick" || fail G-WS-DOTS-SWIPE "the flick did not switch"
xdotool key super+Page_Up
cstate ".active_workspace == $gesture_home" "dots swipe home" || fail G-WS-DOTS-SWIPE "could not return"
ws_clock=$((ws_clock + 1000))
anim_clock "$ws_clock"
pass G-WS-DOTS-SWIPE "the Activities dots follow a held swipe (0.25, 0.4 of a workspace) and settle on its release with the strip's own ease-out-cubic time, back on a slow lift and over on a flick"
for ws_policy in reduce off; do
    if [ "$ws_policy" = reduce ]; then
        tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
        cstate '.motion_policy == "fade-only"' "reduced swipe dots" ||
            fail G-WS-DOTS-SWIPE-POLICY "Reduced Motion did not reach the session"
    else
        tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
        tuna_gsettings_set org.gnome.desktop.interface enable-animations false
        cstate '.motion_policy == "off"' "swipe dots animations off" ||
            fail G-WS-DOTS-SWIPE-POLICY "enable-animations false did not reach the session"
    fi
    ws_here
    swipe_at begin 0 $((80000 + ws_clock))
    swipe_at update -100 $((80010 + ws_clock))
    held_at 0.25 "$ws_policy: held" || fail G-WS-DOTS-SWIPE-POLICY "$ws_policy: the strip did not follow the fingers"
    cstate '.workspace_slide.in_flight.record.motion == "slide"' "$ws_policy: held slide" ||
        fail G-WS-DOTS-SWIPE-POLICY "$ws_policy: the held strip did not slide with the fingers"
    ws_check dots 0.25 || fail G-WS-DOTS-SWIPE-POLICY "$ws_policy: the dots did not follow the fingers"
    swipe_at end 0 $((80500 + ws_clock))
    ws_check line "ws-dots follow position=0.0000 " || fail G-WS-DOTS-SWIPE-POLICY "$ws_policy: no release reached the dots"
    # Without motion the dots land at once, on the frozen clock.
    ws_check dots 0 || fail G-WS-DOTS-SWIPE-POLICY "$ws_policy: the dots did not snap home on release"
    if [ "$ws_policy" = off ]; then
        cstate '.workspace_slide.in_flight == null' "off: released at once" ||
            fail G-WS-DOTS-SWIPE-POLICY "animations off: the release still animated"
    fi
    ws_clock=$((ws_clock + 1000))
    anim_clock "$ws_clock"
    slide_settled "$gesture_home" "$ws_policy: settled" || fail G-WS-DOTS-SWIPE-POLICY "$ws_policy: the swipe did not settle"
done
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.motion_policy == "full"' "swipe dots motion restored" || fail G-WS-DOTS-SWIPE-POLICY "could not restore motion"
real_clock || fail G-WS-DOTS-SWIPE "removing the clock file did not resume real time"
pass G-WS-DOTS-SWIPE-POLICY "under Reduced Motion and animations off a held swipe still slides the strip and moves the dots with the fingers; the release snaps the dots (and, with animations off, the strip)"

# GNOME sets the overview's state adjustment straight from a held swipe
# (overview.js:359-380), so it follows the fingers with animations off
# too; only the release's ease drops to 0 ms (animationUtils.js:23-33).
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
cstate '(.animations_enabled | not) and .overview_progress == 0' "animations-off swipe ready" ||
    fail G-SWIPE-REDUCED-MOTION "live animations setting did not arrive"
swipe_phase begin 0 0
swipe_phase update 0 -180
cstate '.overview_progress > 0.55 and .overview_progress < 0.65 and (.overview_open | not)' "animations-off held up" ||
    fail G-SWIPE-REDUCED-MOTION "held upward swipe did not follow the fingers"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-reduced-motion-held-up.json"
swipe_phase end 0 0
cstate '.overview_open and .overview_progress == 1 and .overview_motion.release.duration_ms == 0' "animations-off up released" ||
    fail G-SWIPE-REDUCED-MOTION "upward release did not open the overview at once"
swipe_phase begin 0 0
swipe_phase update 0 180
cstate '.overview_progress > 0.35 and .overview_progress < 0.45 and .overview_open' "animations-off held down" ||
    fail G-SWIPE-REDUCED-MOTION "held downward swipe did not follow the fingers"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-reduced-motion-held-down.json"
swipe_phase end 0 0
cstate '(.overview_open | not) and .overview_progress == 0 and .overview_motion.release.duration_ms == 0' "animations-off down released" ||
    fail G-SWIPE-REDUCED-MOTION "downward release did not close the overview at once"
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.animations_enabled' "gesture animations restored" ||
    fail G-SWIPE-REDUCED-MOTION "could not restore animation setting"
pass G-SWIPE-REDUCED-MOTION "with animations off up/down gestures follow the fingers while held and land at once"

# GNOME 51 eases the overview open with EASE_OUT_SINE and closed with
# EASE_OUT_QUAD over 250 ms (#499). The compositor records the progress
# of every frame it drew; each must sit on its own direction's curve,
# with at least one sample strictly mid-transition each way. Leave a bounded
# settled idle interval before each input; elapsed time before the request
# must not be charged to the newly started transition (adaptive repaint).
sleep 1
xdotool key Super_L
cstate '.overview_open and .overview_progress == 1' "eased open" ||
    fail G-OVERVIEW-EASING "the overview did not open"
# GNOME 51 clips the picture to 30 px before scaling it into the card, so
# the drawn radius is 30 px x card width / work area width (#499).
cstate '.overview_motion | .card_width < 1280 and (.card_radius - 30 * .card_width / 1280 | fabs) < 0.05' "eased open radius" ||
    fail G-OVERVIEW-EASING "the open card's corner radius is not 30 px scaled with the card: $(jq -c '.overview_motion | {card_radius, card_width}' "$CSTATE")"
sleep 1
xdotool key Escape
cstate '(.overview_open | not) and .overview_progress == 0' "eased close" ||
    fail G-OVERVIEW-EASING "the overview did not close"
snapshot_state "$CSTATE" "$ARTIFACTS/overview-easing.json"
jq -e '
    def abs: if . < 0 then -. else . end;
    def frac: (.[0] / 250) | if . > 1 then 1 else . end;
    .overview_motion.open as $o | .overview_motion.close as $c |
    $o.curve == "ease-out-sine" and $o.duration_ms == 250 and $o.from == 0 and $o.to == 1 and
    $o.samples[0] == [0, 0] and $c.samples[0] == [0, 1] and
    $c.curve == "ease-out-quad" and $c.duration_ms == 250 and $c.from == 1 and $c.to == 0 and
    ([$o.samples[] | select(.[0] > 0 and .[0] < 250 and .[1] > 0 and .[1] < 1)] | length) > 0 and
    ([$c.samples[] | select(.[0] > 0 and .[0] < 250 and .[1] > 0 and .[1] < 1)] | length) > 0 and
    all($o.samples[]; (.[1] - (frac * 1.5707963267948966 | sin)) | abs < 0.001) and
    all($c.samples[]; (.[1] - (1 - (1 - (1 - frac) * (1 - frac)))) | abs < 0.001) and
    all($c.samples[] | select(.[0] > 0 and .[0] < 250); .[1] < 1 - .[0] / 250)
' "$CSTATE" >/dev/null ||
    fail G-OVERVIEW-EASING "drawn progress did not follow out-sine opening and out-quad closing"
# A held swipe holds the overview part way: the radius is 30 x progress,
# scaled with the card.
swipe_phase begin 0 0
swipe_phase update 0 -180
cstate '.overview_progress > 0.55 and .overview_progress < 0.65 and (.overview_motion.card_radius - 30 * .overview_progress * .overview_motion.card_width / 1280 | fabs) < 0.05' "held radius" ||
    fail G-OVERVIEW-EASING "the card radius did not follow 30 x progress x card scale: $(jq -c '{overview_progress, radius: .overview_motion.card_radius, width: .overview_motion.card_width}' "$CSTATE")"
swipe_phase update 0 180
swipe_phase end 0 0
cstate '(.overview_open | not) and .overview_progress == 0 and .overview_motion.card_radius == null' "radius swipe closed" ||
    fail G-OVERVIEW-EASING "the swipe back did not close the overview"
pass G-OVERVIEW-EASING "opening follows EASE_OUT_SINE and closing EASE_OUT_QUAD over 250 ms, sampled mid-transition, and the card clip radius is 30 x progress, scaled with the card"

# GNOME 51's top panel fades between #000000 and transparent over 250 ms
# ease-in-out-quad as the overview opens and closes (_panel.scss:11-18).
# The fade runs on the frozen proof clock (TUNA_ANIMATION_CLOCK); Reduced
# Motion keeps it and animations off lands it at once (#499).
motion_policy Full
anim_clock 0
cstate '.animation_clock_manual' "frozen panel clock" ||
    fail G-PANEL-TRANSITION "the clock file did not freeze animation time"
panel_clock=0
panel_after() {
    panel_clock=$((panel_clock + $1))
    anim_clock "$panel_clock"
}
scrot "$ARTIFACTS/panel-trans-0ms.png" >/dev/null
panel_0ms="$(px "$ARTIFACTS/panel-trans-0ms.png" 300 5)"
[ "$panel_0ms" = "0 0 0" ] ||
    fail G-PANEL-TRANSITION "panel did not start black ($panel_0ms)"
panel_mark="$(log_mark)"
xdotool key Super_L
log_wait "$panel_mark" "panel-fade fade to-overview start from=1.0000 to=0.0000 ms=250 motion=full clock=manual" ||
    { real_clock; fail G-PANEL-TRANSITION "opening the overview did not start the panel's 250 ms fade"; }
# A quarter of the way tells ease-in-out from linear, which agree halfway.
panel_after 62
log_wait "$panel_mark" "panel-fade fade frame alpha=0.8770" ||
    { real_clock; fail G-PANEL-TRANSITION "62 ms into opening, panel alpha was not ease-in-out-quad 0.8770"; }
panel_after 63
log_wait "$panel_mark" "panel-fade fade frame alpha=0.5000" ||
    { real_clock; fail G-PANEL-TRANSITION "125 ms into opening, panel alpha was not ease-in-out-quad 0.5000"; }
sleep 0.3
scrot "$ARTIFACTS/panel-trans-open-125ms.png" >/dev/null
panel_open_mid="$(px "$ARTIFACTS/panel-trans-open-125ms.png" 300 5)"
panel_after 125
log_wait "$panel_mark" "panel-fade fade settle alpha=0.0000" ||
    { real_clock; fail G-PANEL-TRANSITION "250 ms into opening, the panel did not settle transparent"; }
sleep 0.3
scrot "$ARTIFACTS/panel-trans-open-250ms.png" >/dev/null
panel_open_end="$(px "$ARTIFACTS/panel-trans-open-250ms.png" 300 5)"
# Compositor overview backdrop is rgb(34, 34, 38): 125 ms ease-in-out-quad
# puts black panel alpha at 0.5, so rgb is ~50% of the settled pixel.
"$PY" -c '
import sys
mid = [int(x) for x in sys.argv[1].split()]
end = [int(x) for x in sys.argv[2].split()]
assert sum(end) > 60, f"settled overview panel not transparent over backdrop: {end}"
for m, e in zip(mid, end):
    want = e * 0.5
    assert 0 < m < e and abs(m - want) <= 4, f"mid {mid} not 50% of {end}"
' "$panel_open_mid" "$panel_open_end" ||
    { real_clock; fail G-PANEL-TRANSITION "open pixels did not follow in-out-quad fade (mid='$panel_open_mid' end='$panel_open_end')"; }

# Closing fades back to #000000 over 250 ms ease-in-out-quad.
panel_mark="$(log_mark)"
xdotool key Escape
log_wait "$panel_mark" "panel-fade fade to-desktop start from=0.0000 to=1.0000 ms=250 motion=full clock=manual" ||
    { real_clock; fail G-PANEL-TRANSITION "closing the overview did not start the panel's 250 ms fade back"; }
panel_after 125
log_wait "$panel_mark" "panel-fade fade frame alpha=0.5000" ||
    { real_clock; fail G-PANEL-TRANSITION "125 ms into closing, panel alpha was not ease-in-out-quad 0.5000"; }
sleep 0.3
scrot "$ARTIFACTS/panel-trans-close-125ms.png" >/dev/null
panel_close_mid="$(px "$ARTIFACTS/panel-trans-close-125ms.png" 300 5)"
panel_after 125
log_wait "$panel_mark" "panel-fade fade settle alpha=1.0000" ||
    { real_clock; fail G-PANEL-TRANSITION "250 ms into closing, the panel did not settle black"; }
sleep 0.3
scrot "$ARTIFACTS/panel-trans-close-250ms.png" >/dev/null
panel_close_end="$(px "$ARTIFACTS/panel-trans-close-250ms.png" 300 5)"
[ "$panel_close_end" = "0 0 0" ] ||
    { real_clock; fail G-PANEL-TRANSITION "closed panel did not return to black ($panel_close_end)"; }
"$PY" -c '
import sys
mid = [int(x) for x in sys.argv[1].split()]
end = [int(x) for x in sys.argv[2].split()]
for m, e in zip(mid, end):
    want = e * 0.5
    assert 0 < m < e and abs(m - want) <= 4, f"close mid {mid} not 50% of {end}"
' "$panel_close_mid" "$panel_open_end" ||
    { real_clock; fail G-PANEL-TRANSITION "close pixels did not follow in-out-quad fade (mid='$panel_close_mid' end='$panel_open_end')"; }

# Reversal mid-fade starts from the currently drawn alpha without jumping.
panel_mark="$(log_mark)"
xdotool key Super_L
log_wait "$panel_mark" "panel-fade fade to-overview start from=1.0000 to=0.0000 ms=250 motion=full clock=manual" ||
    { real_clock; fail G-PANEL-TRANSITION "second open did not start"; }
panel_after 125
log_wait "$panel_mark" "panel-fade fade frame alpha=0.5000" ||
    { real_clock; fail G-PANEL-TRANSITION "second open did not reach 0.5000"; }
panel_mark="$(log_mark)"
xdotool key Escape
log_wait "$panel_mark" "panel-fade fade to-desktop start from=0.5000 to=1.0000 ms=250 motion=full clock=manual" ||
    { real_clock; fail G-PANEL-TRANSITION "closing mid-open did not reverse from alpha=0.5000"; }
panel_after 250
log_wait "$panel_mark" "panel-fade fade settle alpha=1.0000" ||
    { real_clock; fail G-PANEL-TRANSITION "reversed close did not settle black"; }

# Reduced Motion keeps the panel's 250 ms fade; animations off is instant.
motion_policy FadesOnly
panel_mark="$(log_mark)"
xdotool key Super_L
log_wait "$panel_mark" "panel-fade fade to-overview start from=1.0000 to=0.0000 ms=250 motion=fade-only clock=manual" ||
    { real_clock; fail G-PANEL-TRANSITION "Reduced Motion dropped the panel's 250 ms fade"; }
panel_after 125
log_wait "$panel_mark" "panel-fade fade frame alpha=0.5000" ||
    { real_clock; fail G-PANEL-TRANSITION "125 ms in under Reduced Motion, panel alpha was not 0.5000"; }
panel_after 125
log_wait "$panel_mark" "panel-fade fade settle alpha=0.0000" ||
    { real_clock; fail G-PANEL-TRANSITION "under Reduced Motion the panel did not settle transparent"; }
panel_mark="$(log_mark)"
xdotool key Escape
log_wait "$panel_mark" "panel-fade fade to-desktop start from=0.0000 to=1.0000 ms=250 motion=fade-only clock=manual" ||
    { real_clock; fail G-PANEL-TRANSITION "under Reduced Motion closing did not fade"; }
panel_after 250
log_wait "$panel_mark" "panel-fade fade settle alpha=1.0000" ||
    { real_clock; fail G-PANEL-TRANSITION "under Reduced Motion closing did not settle black"; }

motion_policy Off
panel_mark="$(log_mark)"
xdotool key Super_L
log_wait "$panel_mark" "panel-fade fade to-overview instant to=0.0000 motion=off" ||
    { real_clock; fail G-PANEL-TRANSITION "with animations off opening did not switch at once"; }
panel_mark="$(log_mark)"
xdotool key Escape
log_wait "$panel_mark" "panel-fade fade to-desktop instant to=1.0000 motion=off" ||
    { real_clock; fail G-PANEL-TRANSITION "with animations off closing did not switch at once"; }

motion_policy Full
real_clock || fail G-PANEL-TRANSITION "removing the clock file did not resume real time"
cstate '(.overview_open | not) and .overview_progress == 0' "panel transition finished closed" ||
    fail G-PANEL-TRANSITION "the overview stayed open after panel transition checks"
pass G-PANEL-TRANSITION "panel fades between #000000 ($panel_0ms) and transparent ($panel_open_end) over 250 ms ease-in-out-quad (mid open=$panel_open_mid, close=$panel_close_mid), reverses smoothly, keeps fade under Reduced Motion, and is instant with animations off"

# A quick upward flick opens the overview from a quarter of the way,
# as GNOME's swipe tracker projects it, and the fingers' 3.75 px/ms (75
# px over the 20 ms after the still sample the tracker starts with,
# swipeTracker.js:509-513) set an out-cubic finish of 180 ms rather than
# a fixed rate. The first update crosses the 16 px drag threshold.
swipe_timed() {
    swipe_sequence=$((swipe_sequence + 1))
    printf '{"phase":"%s","dy":%s,"time":%s,"sequence":%s}\n' \
        "$1" "$2" "$3" "$swipe_sequence" >"$TUNA_PROOF_SWIPE_INPUT.tmp"
    mv "$TUNA_PROOF_SWIPE_INPUT.tmp" "$TUNA_PROOF_SWIPE_INPUT"
    swipe_consumed "$swipe_sequence"
    sleep 0.2
}
swipe_timed begin 0 5000
swipe_timed update -30 5010
swipe_timed update -30 5020
swipe_timed update -15 5030
swipe_timed end 0 5040
cstate '.overview_open and .overview_motion.release.target == 1 and .overview_motion.release.from == 0.25 and .overview_motion.release.curve == "ease-out-cubic" and (.overview_motion.release.duration_ms - 180 | if . < 0 then -. else . end) < 0.01' "flick release" ||
    fail G-SWIPE-MOMENTUM "a quarter-way flick did not carry its velocity into the finish"
cstate '.overview_progress == 1' "flick settled" ||
    fail G-SWIPE-MOMENTUM "the flick did not settle open"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-momentum.json"
xdotool key Escape
cstate '(.overview_open | not) and .overview_progress == 0' "flick closed" ||
    fail G-SWIPE-MOMENTUM "the overview did not close after the flick"
pass G-SWIPE-MOMENTUM "a released swipe keeps its momentum: projected target and velocity-derived out-cubic duration"

# GNOME 51's overview swipe spans the desktop, the window picker and the
# app grid (ControlsState 0-2, overviewControls.js:757-797). From the
# window picker fingers held up draw the app grid part way (the shell's
# grid surface maps and follows, `_updateAppDisplayVisibility`), and the
# release lands on the app grid with Show Apps checked (`gestureEnd`),
# the grid easing over the swipe's own settle time; down comes back to
# the window picker. A swipe from the desktop stops at the window picker
# (swipeTracker.js:547-565: the overview tracker has no long swipes).
swipe_timed begin 0 39000
swipe_timed update -300 39010
swipe_timed update -300 39020
swipe_timed end 0 39400
cstate '.overview_open and .overview_state == 1 and (.overview_app_grid | not) and .overview_motion.release.from == 1 and .overview_motion.release.target == 1' "desktop swipe stops at the picker" ||
    fail G-SWIPE-APPGRID "a long swipe from the desktop did not stop at the window picker"
grid_swipe_mark="$(log_mark)"
swipe_timed begin 0 40000
swipe_timed update -90 40010
cstate '.touchpad_swipe.active and .overview_open and .overview_progress == 1 and .overview_state > 1.299 and .overview_state < 1.301 and (.layers | any(.namespace == "tuna-shell-appgrid"))' "app grid held part way" ||
    fail G-SWIPE-APPGRID "a held swipe up from the window picker did not draw the app grid part way"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-appgrid-held.json"
# The shell's grid slides up with the fingers at full opacity (GNOME 51.2's
# app display rises from below the monitor at opacity 255 in
# app-grid-swipe-return, overviewControls.js:113-134): held 0.3 of the way
# it is fully opaque and partly shifted down.
log_wait "$grid_swipe_mark" "grid-anim grid-swipe-held opacity=" ||
    fail G-SWIPE-APPGRID "the shell's grid was not drawn part way while the swipe held it"
grid_swipe_held="$(tail -c +"$((grid_swipe_mark + 1))" "$LOG" | grep "grid-anim grid-swipe-held " | tail -1)"
[ -n "$grid_swipe_held" ] ||
    fail G-SWIPE-APPGRID "the shell's grid was not drawn part way while the swipe held it"
echo "$grid_swipe_held" | awk '{ for (i = 1; i <= NF; i++) { split($i, kv, "="); v[kv[1]] = kv[2] } exit !(v["opacity"] >= 0.99 && v["dy"] > 0 && v["dy"] < v["height"]) }' ||
    fail G-SWIPE-APPGRID "a held swipe did not draw the grid part way up from below the monitor"
swipe_timed update -60 40020
cstate '.touchpad_swipe.active and .overview_state > 1.499 and .overview_state < 1.501' "app grid follows" ||
    fail G-SWIPE-APPGRID "the app grid stopped following the fingers"
scrot "$ARTIFACTS/24-appgrid-swipe-held.png" >/dev/null
swipe_timed end 0 40030
cstate '.overview_motion.release.from > 1.499 and .overview_motion.release.from < 1.501 and .overview_motion.release.target == 2 and .overview_motion.release.duration_ms > 0' "app grid release" ||
    fail G-SWIPE-APPGRID "the release did not project onto the app grid"
cstate '.overview_open and .overview_state == 2 and .overview_app_grid and (.layers | any(.namespace == "tuna-shell-appgrid"))' "app grid settled" ||
    fail G-SWIPE-APPGRID "the swipe did not settle on the app grid"
log_wait "$grid_swipe_mark" "grid-anim grid-swipe-in settle" ||
    fail G-SWIPE-APPGRID "the shell's grid did not ease in on the swipe's release"
log_wait "$grid_swipe_mark" "grid-anim grid-swipe-rest shown=true opacity=1.000 dy=0.0" ||
    fail G-SWIPE-APPGRID "the settled grid was not fully opaque and in place"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-appgrid-settled.json"
grid_swipe_mark="$(log_mark)"
swipe_timed begin 0 41000
swipe_timed update 90 41010
cstate '.touchpad_swipe.active and .overview_state > 1.699 and .overview_state < 1.701' "app grid held down" ||
    fail G-SWIPE-APPGRID "a held swipe down from the app grid did not follow"
swipe_timed update 600 41020
cstate '.touchpad_swipe.active and .overview_state == 1 and .overview_open' "app grid bound" ||
    fail G-SWIPE-APPGRID "a swipe down from the app grid went past the window picker"
# Bring the fingers back up part way and let go with no velocity left (the
# history keeps only the last 150 ms, so one sample leaves none): the grid is
# held 0.4 of the way in, and 1.4 is nearer the picker than the app grid.
swipe_timed update -120 41400
cstate '.touchpad_swipe.active and .overview_state > 1.399 and .overview_state < 1.401 and (.layers | any(.namespace == "tuna-shell-appgrid"))' "app grid held part way back" ||
    fail G-SWIPE-APPGRID "the swipe did not hold the app grid part way after coming back up"
swipe_timed end 0 41410
cstate '.overview_open and .overview_state == 1 and (.overview_app_grid | not)' "back to the picker" ||
    fail G-SWIPE-APPGRID "the swipe down did not come back to the window picker"
log_wait "$grid_swipe_mark" "grid-anim grid-swipe-out" ||
    fail G-SWIPE-APPGRID "the shell's grid did not leave on the swipe's release"
# The release slides the grid back below the monitor at full opacity (GNOME
# 51.2's app display stays at 255 in app-grid-swipe-return): it leaves from
# where the fingers held it, opaque and part way down (0.6 of the grid's
# height at state 1.4), and ends a grid's height down, still opaque.
grid_swipe_release="$(tail -c +"$((grid_swipe_mark + 1))" "$LOG" | grep "grid-anim grid-swipe-release shown=false " | tail -1)"
[ -n "$grid_swipe_release" ] ||
    fail G-SWIPE-APPGRID "the shell's grid did not trace the swipe's release back to the window picker"
echo "$grid_swipe_release" | awk '{ for (i = 1; i <= NF; i++) { split($i, kv, "="); v[kv[1]] = kv[2] } exit !(v["height"] > 0 && v["from_opacity"] >= 0.99 && v["to_opacity"] >= 0.99 && v["from_dy"] > 0 && v["from_dy"] < v["height"] && v["to_dy"] == v["height"]) }' ||
    fail G-SWIPE-APPGRID "the release did not slide the grid back down from where it was held at full opacity"
log_wait "$grid_swipe_mark" "grid-anim grid-swipe-rest shown=false" ||
    fail G-SWIPE-APPGRID "the grid did not settle hidden after the swipe down"
cstate '(.layers | any(.namespace == "tuna-shell-appgrid")) | not' "grid hidden" ||
    fail G-SWIPE-APPGRID "the app grid surface stayed mapped on the window picker"
xdotool key Escape
cstate '(.overview_open | not) and .overview_progress == 0' "appgrid swipe closed" ||
    fail G-SWIPE-APPGRID "the overview did not close after the app grid swipes"
pass G-SWIPE-APPGRID "the overview swipe stops at the picker from the desktop, follows into the app grid from it and lands there, and comes back"

# GNOME's workspace thumbnails: a window moved one workspace right makes
# three (the trailing empty one included), so the overview shows the
# strip; a thumbnail click switches there with the overview still open.
# Swipes restore the previous focus, which can legitimately be XEyes.
# Select the owned native header fixture before the single menu attempt.
pick_alpha || fail G-WS-THUMBS "could not focus the original native Alpha fixture"
snapshot_state "$CSTATE" "$ARTIFACTS/ws-thumbs-native-before.json"
menu_target="$("$PY" "$ROOT/scripts/lib/tuna_window_menu_fixture.py" target "$ARTIFACTS/ws-thumbs-native-before.json" "$ARTIFACTS/alpha-window-owner.json")" ||
    fail G-WS-THUMBS "original native Alpha identity/focus/geometry is not ready"
read -r moved home_ws menu_x menu_y <<EOF
$menu_target
EOF
xdotool mousemove --window "$WID" "$menu_x" "$menu_y" click 3
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ws-right.json" 20 \
    --press "Move to Workspace Right" || fail G-WS-THUMBS "the window menu has no Move to Workspace Right"
cstate ".active_workspace == $home_ws and any(.windows[]; .id == $moved and .workspace == $home_ws + 1)" \
    "moved" || fail G-WS-THUMBS "the original native Alpha did not move one workspace right"
snapshot_state "$CSTATE" "$ARTIFACTS/ws-thumbs-native-after.json"
sleep 1
# Hold a synthetic three-finger swipe at half progress. The event enters the
# compositor's normal gesture handler; the held frame lets CI sample it.
printf '{"phase":"begin","sequence":1}\n' >"$TUNA_PROOF_SWIPE_INPUT.tmp"
mv "$TUNA_PROOF_SWIPE_INPUT.tmp" "$TUNA_PROOF_SWIPE_INPUT"
swipe_consumed 1
sleep 0.2
printf '{"phase":"update","dy":-150,"sequence":2}\n' >"$TUNA_PROOF_SWIPE_INPUT.tmp"
mv "$TUNA_PROOF_SWIPE_INPUT.tmp" "$TUNA_PROOF_SWIPE_INPUT"
swipe_consumed 2
# GNOME 51 keeps a neighbour card opaque at 0.94 of the active one and
# shrinks both from the whole work area; half way, the picker's 40 px of
# padding is half in on top of the 24 px between workspaces (#499).
cstate '.overview_progress == 0.5 and (.thumbnails | length) == 3 and all(.thumbnails[]; .alpha == 0.5) and
    (([.workspace_cards[] | select(.active)][0].rect) as $a |
    [.workspace_cards[] | select(.active | not)] | length > 0 and
    all(.[]; .alpha == 1 and (.rect[2] - 0.94 * $a[2] | fabs) <= 2 and (.rect[3] - 0.94 * $a[3] | fabs) <= 2 and
        (((.rect[0] + .rect[2] / 2) - ($a[0] + $a[2] / 2) | fabs) - ($a[2] + 44) | fabs) <= 3))' "half swipe" ||
    fail G-SWIPE-PROGRESS "neighbour cards or thumbnails are missing or misplaced mid-gesture"
sleep 0.2
scrot "$ARTIFACTS/24f-mid-swipe-workspaces.png" >/dev/null
snapshot_state "$CSTATE" "$ARTIFACTS/mid-swipe-state.json"
pass G-SWIPE-PROGRESS "neighbour workspaces shrink opaque beside the active one as GNOME 51 draws them, and thumbnails slide and fade, during a held three-finger swipe"
printf '{"phase":"end","sequence":3}\n' >"$TUNA_PROOF_SWIPE_INPUT.tmp"
mv "$TUNA_PROOF_SWIPE_INPUT.tmp" "$TUNA_PROOF_SWIPE_INPUT"
swipe_consumed 3
cstate '.overview_open and (.thumbnails | length) == 3' "strip" ||
    fail G-WS-THUMBS "the overview shows no three-thumbnail strip"
sleep 1.5
scrot "$ARTIFACTS/24g-workspace-thumbnails.png" >/dev/null
ring="$(jq -r '.thumbnails[] | select(.active) | .rect | "\(.[0] - 2) \(.[1] + .[3] / 2)"' "$CSTATE")"
# shellcheck disable=SC2046,SC2086
set -- $(px "$ARTIFACTS/24g-workspace-thumbnails.png" $ring)
# The ring follows the session accent (blue on dev hosts, orange under
# Ubuntu's default): assert a vivid indicator rather than one hue.
ring_vivid="$(awk -v r="$1" -v g="$2" -v b="$3" 'BEGIN {
    mx = (r>g ? (r>b ? r : b) : (g>b ? g : b))
    mn = (r<g ? (r<b ? r : b) : (g<b ? g : b))
    print ((mx-mn)>100 && mx>150) ? "yes" : "no" }')"
if [ "$ring_vivid" != yes ]; then
    fail G-WS-THUMBS "no accent indicator around the active thumbnail (pixel ${1:-?} ${2:-?} ${3:-?})"
fi
# GNOME's overview workspaces follow a sideways swipe (WorkspacesView's
# scroll adjustment, workspacesView.js:960-1002): held, the strip sits
# between workspaces and the active one stays; the overview tracker allows
# long swipes (workspacesView.js:876), so one release can settle two
# workspaces on, easing out-cubic over the projected duration.
ov_scrolled() { echo "(.overview_motion.scroll | .position - (.workspaces | index($home_ws)))"; }
swipe_at begin 0 50000
swipe_at update -200 50010
cstate ".overview_open and .overview_motion.scroll.held and ($(ov_scrolled) | . > 0.499 and . < 0.501) and .active_workspace == $home_ws" "overview strip held" ||
    fail G-SWIPE-OVERVIEW-SCROLL "a held sideways swipe did not hold the overview's workspaces half way"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-overview-scroll-held.json"
swipe_at update -500 50020
cstate ".overview_motion.scroll.held and ($(ov_scrolled) | . > 1.749 and . < 1.751) and .active_workspace == $home_ws" "overview strip follows" ||
    fail G-SWIPE-OVERVIEW-SCROLL "the overview's workspaces stopped following past the next one"
scrot "$ARTIFACTS/24g-overview-scroll-held.png" >/dev/null
swipe_at end 0 50030
cstate '.overview_motion.scroll_release | .target - .from > 0 and .curve == "ease-out-cubic" and .duration_ms > 0' "overview strip release" ||
    fail G-SWIPE-OVERVIEW-SCROLL "the release did not ease on toward the last workspace"
cstate ".overview_open and .active_workspace == $home_ws + 2 and .overview_motion.scroll == null" "two workspaces on" ||
    fail G-SWIPE-OVERVIEW-SCROLL "the release did not settle two workspaces on"
snapshot_state "$CSTATE" "$ARTIFACTS/swipe-overview-scroll-settled.json"
swipe_at begin 0 51000
swipe_at update 500 51010
swipe_at update 300 51020
swipe_at end 0 51030
cstate ".overview_open and .active_workspace == $home_ws and .overview_motion.scroll == null" "overview strip home" ||
    fail G-SWIPE-OVERVIEW-SCROLL "a long swipe back did not return two workspaces"
pass G-SWIPE-OVERVIEW-SCROLL "the overview's workspaces follow a held sideways swipe across workspaces and a release settles two on and back"
target="$(jq -r ".thumbnails[] | select(.workspace == $home_ws + 1) | .rect | \"\(.[0] + .[2] / 2) \(.[1] + .[3] / 2)\"" "$CSTATE")"
# shellcheck disable=SC2086
xdotool mousemove --window "$WID" $target click 1
cstate ".overview_open and .active_workspace == $home_ws + 1" "switched" ||
    fail G-WS-THUMBS "a thumbnail click did not switch workspace"
xdotool key Escape
cstate "(.overview_open | not) and .focused == $moved" "closed" ||
    fail G-WS-THUMBS "closing the overview did not focus the moved window"
pass G-WS-THUMBS "three workspaces show GNOME's thumbnails strip and a thumbnail click switches"
# Put the window back where the journey expects it.
sleep 1
window_menu
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-ws-left.json" 20 \
    --press "Move to Workspace Left" || fail G-WS-THUMBS "the window menu has no Move to Workspace Left"
xdotool key super+Page_Up
cstate ".active_workspace == $home_ws and .focused == $moved" "home" ||
    fail G-WS-THUMBS "could not return the window home"
sleep 1

# GNOME's window drag in the overview: a preview dropped on the right
# neighbor's card moves that window one workspace right.
xdotool key Super_L
cstate ".overview_open and any(.previews[]; .id == $moved)" "overview" ||
    fail G-OV-DND "the overview shows no preview of the window"
sleep 1
read -r px0 py0 <<EOF2
$(jq -r ".previews[] | select(.id == $moved) | .rect | \"\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)\"" "$CSTATE")
EOF2
xdotool mousemove --window "$WID" "$px0" "$py0"
xdotool mousedown 1
for step in $(seq 1 12); do
    xdotool mousemove --window "$WID" $((px0 + (WIDTH - 50 - px0) * step / 12)) $((py0 + (HEIGHT / 2 - py0) * step / 12))
    sleep 0.05
done
sleep 0.5
scrot "$ARTIFACTS/24h-overview-drag.png" >/dev/null
xdotool mouseup 1
cstate ".overview_open and any(.windows[]; .id == $moved and .workspace == $home_ws + 1)" "dropped" ||
    fail G-OV-DND "dropping the preview on the next card did not move the window there"
pass G-OV-DND "dragging a preview onto the next workspace's card moves the window there"
xdotool key Escape
sleep 1
xdotool key super+Page_Down
cstate ".focused == $moved" "on the next workspace" || fail G-OV-DND "could not reach the moved window"
window_menu
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-dnd-left.json" 20 \
    --press "Move to Workspace Left" || fail G-OV-DND "the window menu has no Move to Workspace Left"
xdotool key super+Page_Up
cstate ".active_workspace == $home_ws and .focused == $moved" "home" ||
    fail G-OV-DND "could not return the window home"
sleep 1

# GNOME's XDND handling of the overview (#1189): real GTK drags open it from
# the hot corner and the Activities button, activate a window preview after
# 750 ms, and return to the starting workspace on cancel and drop.
dnd_overview_proof
sleep 1

# GNOME keeps a copy after its app quits (#1207): real GTK apps copy text
# and an image, quit, and a second app pastes both.
clipboard_proof
sleep 1

# Direct callers may not bypass capture consent by calling Shell interfaces.
reply="$(gdbus call --session --dest org.gnome.Shell.Screenshot \
    --object-path /org/gnome/Shell/Screenshot \
    --method org.gnome.Shell.Screenshot.Screenshot false false "$ARTIFACTS/untrusted.png" 2>&1)" &&
    fail G-SCREENSHOT-DENY "untrusted Screenshot accepted: $reply"
case "$reply" in *AccessDenied*) ;; *) fail G-SCREENSHOT-DENY "unexpected denial: $reply" ;; esac
[ ! -f "$ARTIFACTS/untrusted.png" ] || fail G-SCREENSHOT-DENY "denied capture wrote a file"
# ScreenshotWindows (ADR 0011 L8) stands in for GNOME Shell's in-process
# window selector: the shell alone may call it, even for the one private
# directory it writes to.
windows_dir="$XDG_RUNTIME_DIR/tuna-screenshot-windows"
windows_before="$(find "$windows_dir" -type f 2>/dev/null | wc -l)"
reply="$(gdbus call --session --dest org.gnome.Shell.Screenshot \
    --object-path /org/gnome/Shell/Screenshot \
    --method org.tuna.Screenshot.ScreenshotWindows "$windows_dir" 2>&1)" &&
    fail G-SCREENSHOT-DENY "untrusted ScreenshotWindows accepted: $reply"
case "$reply" in *AccessDenied*) ;; *) fail G-SCREENSHOT-DENY "unexpected ScreenshotWindows denial: $reply" ;; esac
pass G-SCREENSHOT-DENY "direct Screenshot and ScreenshotWindows require trusted desktop identity"

# G-SCREENSHOT-WINDOWS-DENY (ADR 0011 L8, #1169): the installed portal
# backend, a trusted capture identity, may not take window screenshots
# either. Code inside the genuine xdg-desktop-portal-gnome executable owning
# the portal's bus name (ADR 0010 F1) is what the compositor authenticates
# as the portal: the control shows that identity passes Screenshot, so the
# refusal is ScreenshotWindows's own.
identity_probe_build
portal_probe control org.gnome.Shell.Screenshot.Screenshot "(false, false, '$ARTIFACTS/portal-probe-control.png')"
if ! { grep -q '^accepted (true, ' "$ARTIFACTS/portal-probe-control.txt" && [ -s "$ARTIFACTS/portal-probe-control.png" ]; }; then
    fail G-SCREENSHOT-WINDOWS-DENY "the portal identity was not admitted to Screenshot: $(cat "$ARTIFACTS/portal-probe-control.txt")"
fi
portal_probe windows org.tuna.Screenshot.ScreenshotWindows "('$windows_dir',)"
grep -q '^error org.freedesktop.DBus.Error.AccessDenied ' "$ARTIFACTS/portal-probe-windows.txt" ||
    fail G-SCREENSHOT-WINDOWS-DENY "the portal identity took window screenshots: $(cat "$ARTIFACTS/portal-probe-windows.txt")"
[ "$(find "$windows_dir" -type f 2>/dev/null | wc -l)" = "$windows_before" ] ||
    fail G-SCREENSHOT-WINDOWS-DENY "a refused ScreenshotWindows wrote window pictures"
pass G-SCREENSHOT-WINDOWS-DENY "the installed portal's identity takes a Screenshot but is refused ScreenshotWindows ($(cut -d' ' -f3- "$ARTIFACTS/portal-probe-windows.txt"))"

# G-SCREENSHOT-INTERACTIVE-OFF (#590): with org.tuna.shell.screenshot
# interactive-portal off, the portal's InteractiveScreenshot is answered
# (false, '') at once; a UI waiting for the user would outlast the probe's
# ten seconds. The control, the key back on, shows the UI to the same
# caller and answers when Escape closes it.
tuna_gsettings_set org.tuna.shell.screenshot interactive-portal false
portal_probe interactive-off org.gnome.Shell.Screenshot.InteractiveScreenshot "()"
grep -qF "accepted (false, '')" "$ARTIFACTS/portal-probe-interactive-off.txt" ||
    fail G-SCREENSHOT-INTERACTIVE-OFF "switched off, the request was not refused at once: $(cat "$ARTIFACTS/portal-probe-interactive-off.txt")"
jq -e 'all(.layers[]; .namespace != "tuna-screenshot-ui")' "$CSTATE" >/dev/null ||
    fail G-SCREENSHOT-INTERACTIVE-OFF "switched off, the request opened the screenshot UI"
tuna_gsettings_set org.tuna.shell.screenshot interactive-portal true
rm -f "$ARTIFACTS/interactive-on-shown"
(
    cstate 'any(.layers[]; .namespace == "tuna-screenshot-ui")' "the screenshot UI for the portal" 8 || exit 0
    : >"$ARTIFACTS/interactive-on-shown"
    sleep 0.5
    xdotool key Escape
) &
interactive_escape=$!
portal_probe interactive-on org.gnome.Shell.Screenshot.InteractiveScreenshot "()"
wait "$interactive_escape" || true
[ -f "$ARTIFACTS/interactive-on-shown" ] ||
    fail G-SCREENSHOT-INTERACTIVE-OFF "switched on, the same request showed no screenshot UI: $(cat "$ARTIFACTS/portal-probe-interactive-on.txt")"
grep -qF "accepted (false, '')" "$ARTIFACTS/portal-probe-interactive-on.txt" ||
    fail G-SCREENSHOT-INTERACTIVE-OFF "Escape did not answer the request: $(cat "$ARTIFACTS/portal-probe-interactive-on.txt")"
cstate 'all(.layers[]; .namespace != "tuna-screenshot-ui")' "the screenshot UI closed" 5 ||
    fail G-SCREENSHOT-INTERACTIVE-OFF "Escape left the screenshot UI open"
pass G-SCREENSHOT-INTERACTIVE-OFF "interactive-portal off refuses the portal's interactive screenshot without showing the UI; back on, the same request shows it and Escape answers without a picture"

# The notification is transient, as GNOME's is: it shows as a banner and does
# not stay in the list.
shot_banners="$(gsettings get org.gnome.desktop.notifications show-banners)"
tuna_gsettings_set org.gnome.desktop.notifications show-banners true
open_qs
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot.json" 20 \
    --press "Take Screenshot" || fail G-SCREENSHOT-BUTTON "could not press Take Screenshot"
end=$(($(date +%s) + 15))
until [ -n "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null)" ] ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
[ -n "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null)" ] ||
    fail G-SCREENSHOT-BUTTON "no Pictures/Screenshots/Screenshot From *.png"
a11y_until "$ARTIFACTS/a11y-shot-banner.json" 'any(.[]; .showing and .name == "Screenshot captured")' ||
    fail G-SCREENSHOT-BUTTON "no 'Screenshot captured' banner"
# It waits for an away user, and goes 2 s after their input.
xdotool mousemove --window "$WID" $((WIDTH / 4)) $((HEIGHT - 60))
a11y_until "$ARTIFACTS/a11y-shot-banner-gone.json" 'all(.[]; (.showing and .name == "Screenshot captured") | not)' 20 ||
    fail G-SCREENSHOT-BUTTON "the 'Screenshot captured' banner did not go"
tuna_gsettings_set org.gnome.desktop.notifications show-banners "$shot_banners"
xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1
sleep 2
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-list.json" 20 ||
    fail G-SCREENSHOT-BUTTON "accessibility dump failed"
showing "$ARTIFACTS/a11y-shot-list.json" "Previous month" ||
    fail G-SCREENSHOT-BUTTON "the date menu did not open"
! showing "$ARTIFACTS/a11y-shot-list.json" "Screenshot captured" ||
    fail G-SCREENSHOT-BUTTON "the 'Screenshot captured' notification stayed in the list"
xdotool key Escape
sleep 1
pass G-SCREENSHOT-BUTTON "the button saves to Pictures/Screenshots and says so in a banner, which does not stay in the list"

# GNOME's screenshot UI on Print: Screen, then Capture saves the whole
# screen where GNOME does.
before="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null | wc -l)"
xdotool key Print
end=$(($(date +%s) + 20))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-ui.json" 5 >/dev/null 2>&1 &&
    showing "$ARTIFACTS/a11y-shot-ui.json" "Capture" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.5; done
showing "$ARTIFACTS/a11y-shot-ui.json" "Capture" || fail G-SCREENSHOT-UI "Print did not open the screenshot UI"
scrot "$ARTIFACTS/24e-screenshot-ui.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-ui-screen.json" 20 \
    --press "Screen" || fail G-SCREENSHOT-UI "could not choose Screen"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-ui-capture.json" 20 \
    --press "Capture" || fail G-SCREENSHOT-UI "could not press Capture"
end=$(($(date +%s) + 15))
until [ "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' 2>/dev/null | wc -l)" -gt "$before" ] ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
newest="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' -newer "$ARTIFACTS/24e-screenshot-ui.png" 2>/dev/null | head -1)"
[ -n "$newest" ] || fail G-SCREENSHOT-UI "Capture saved nothing"
dims="$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$newest")"
[ "$dims" = "$WIDTH,$HEIGHT" ] || fail G-SCREENSHOT-UI "the Screen capture is $dims, not $WIDTH,$HEIGHT"
pass G-SCREENSHOT-UI "Print opens GNOME's screenshot UI; Screen and Capture save the whole screen"

xdotool key Super_L
cstate '.overview_open' "overview for the system actions search" ||
    fail G-SYSTEM-ACTIONS-SEARCH "the overview did not open"
# A query nothing answers, app, action or provider, says so; clearing it
# takes the message away.
xdotool type --delay 40 "zzzz"
a11y_until "$ARTIFACTS/a11y-no-results.json" 'any(.[]; .showing and .name == "No results.")' ||
    fail G-SEARCH-NO-RESULTS "a query that finds nothing did not say No results."
scrot -o "$ARTIFACTS/24p-search-no-results.png" >/dev/null
xdotool key ctrl+a BackSpace
a11y_until "$ARTIFACTS/a11y-no-results-cleared.json" 'all(.[]; (.showing and .name == "No results.") | not)' ||
    fail G-SEARCH-NO-RESULTS "clearing the query left No results. on screen"
xdotool type --delay 40 "screenshot"
a11y_until "$ARTIFACTS/a11y-system-actions.json" 'any(.[]; .showing and .name == "Take a Screenshot")' ||
    fail G-SYSTEM-ACTIONS-SEARCH "typing screenshot in the overview did not list Take a Screenshot"
scrot -o "$ARTIFACTS/24p-system-actions-search.png" >/dev/null
showing "$ARTIFACTS/a11y-system-actions.json" "No results." &&
    fail G-SEARCH-NO-RESULTS "No results. shows beside a result"
pass G-SEARCH-NO-RESULTS "a query that finds nothing says No results.; a result or a cleared query takes it away"
xdotool key Return
cstate 'any(.layers[]; .namespace == "tuna-screenshot-ui") and (.overview_open | not)' "the screenshot UI from the search" 15 ||
    fail G-SYSTEM-ACTIONS-SEARCH "Return on Take a Screenshot did not close the overview and open the screenshot UI"
xdotool key Escape
cstate 'all(.layers[]; .namespace != "tuna-screenshot-ui")' "the screenshot UI closed after the search" 5 ||
    fail G-SYSTEM-ACTIONS-SEARCH "Escape did not close the screenshot UI"
pass G-SYSTEM-ACTIONS-SEARCH "typing screenshot in the overview lists Take a Screenshot, and Return on it closes the overview and opens the screenshot UI"

screenshot_keys_proof
keyboard_screenshot_proof

# GNOME's window selector: Window lays the windows out as previews with
# the focused one chosen; choosing another test window and Capture saves
# that window alone, at its own size.
focused_app="$(jq -r '.focused_app_id' "$CSTATE")"
target=""
for t in Alpha Beta Gamma; do
    [ "tuna-test-$(echo "$t" | tr '[:upper:]' '[:lower:]')" = "$focused_app" ] && continue
    target="$t"
    break
done
want="$(jq -r ".windows[] | select(.app_id == \"tuna-test-$(echo "$target" | tr '[:upper:]' '[:lower:]')\") | .rect | \"\(.[2]),\(.[3])\"" "$CSTATE" | head -1)"
[ -n "$want" ] || fail G-SCREENSHOT-UI-WINDOW "no $target window to choose"
sleep 1
xdotool key Print
end=$(($(date +%s) + 20))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-win-open.json" 5 >/dev/null 2>&1 &&
    showing "$ARTIFACTS/a11y-shot-win-open.json" "Capture" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.5; done
showing "$ARTIFACTS/a11y-shot-win-open.json" "Capture" ||
    fail G-SCREENSHOT-UI-WINDOW "Print did not open the screenshot UI"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-ui-window.json" 20 \
    --press "Window" || fail G-SCREENSHOT-UI-WINDOW "could not choose Window"
for t in Alpha Beta Gamma; do
    showing "$ARTIFACTS/a11y-shot-ui-window.json" "$t" ||
        fail G-SCREENSHOT-UI-WINDOW "the window selector shows no $t window"
done
focused_title="$(jq -rn --arg a "$focused_app" '$a | sub("^tuna-test-"; "") | (.[0:1] | ascii_upcase) + .[1:]')"
jq -e --arg n "$focused_title" 'any(.[]; .name == $n and .showing and .checked)' \
    "$ARTIFACTS/a11y-shot-ui-window.json" >/dev/null ||
    fail G-SCREENSHOT-UI-WINDOW "the focused window ($focused_title) is not the one chosen"
scrot "$ARTIFACTS/24e-screenshot-window-selector.png" >/dev/null
# The selector covers the screen in GNOME's dark system background
# (#222226).
# shellcheck disable=SC2046
set -- $(px "$ARTIFACTS/24e-screenshot-window-selector.png" 20 $((HEIGHT / 2)))
if [ "${1:-0}" -lt 30 ] || [ "${1:-0}" -gt 38 ] || [ "${3:-0}" -lt 34 ] || [ "${3:-0}" -gt 42 ]; then
    fail G-SCREENSHOT-UI-WINDOW "no window selector background (pixel ${1:-?} ${2:-?} ${3:-?})"
fi
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-ui-window-pick.json" 20 \
    --press "$target" || fail G-SCREENSHOT-UI-WINDOW "could not choose the $target window"
jq -e --arg n "$target" 'any(.[]; .name == $n and .showing and .checked)' \
    "$ARTIFACTS/a11y-shot-ui-window-pick.json" >/dev/null ||
    fail G-SCREENSHOT-UI-WINDOW "choosing $target did not select it"
scrot "$ARTIFACTS/24e-screenshot-window-chosen.png" >/dev/null
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-ui-window-capture.json" 20 \
    --press "Capture" || fail G-SCREENSHOT-UI-WINDOW "could not press Capture"
end=$(($(date +%s) + 15))
until [ -n "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' -newer "$ARTIFACTS/24e-screenshot-window-chosen.png" 2>/dev/null)" ] ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
newest="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' -newer "$ARTIFACTS/24e-screenshot-window-chosen.png" 2>/dev/null | head -1)"
[ -n "$newest" ] || fail G-SCREENSHOT-UI-WINDOW "Capture saved nothing"
cp "$newest" "$ARTIFACTS/screenshot-ui-window.png"
dims="$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$newest")"
[ "$dims" = "$want" ] ||
    fail G-SCREENSHOT-UI-WINDOW "the Window capture is $dims, the $target window is $want"
sleep 1
# With no window in the selector focused, none is chosen, as in GNOME. The
# focused window hidden from screen sharing keeps focus and leaves the
# selector, so what is listed is all unfocused.
tuna_gsettings_set org.tuna.shell.privacy capture-exclusion true
cstate '.multitasking.capture_exclusion' "capture exclusion on" ||
    fail G-SCREENSHOT-UI-WINDOW "capture-exclusion never reached the compositor"
hidden_id="$(jq -r '.focused' "$CSTATE")"
xdotool key alt+space
sleep 1.5
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shot-win-hide.json" 20 \
    --press "Hide from Screen Sharing" ||
    fail G-SCREENSHOT-UI-WINDOW "the window menu has no Hide from Screen Sharing"
cstate ".capture_excluded == [$hidden_id] and .focused == $hidden_id" "the focused window hidden" ||
    fail G-SCREENSHOT-UI-WINDOW "the focused window was not hidden from screen sharing"
sleep 1
# none_checked TREE: the selector lists windows and none is checked.
none_checked() {
    jq -e '[.[] | select(.showing and (.name | IN("Alpha", "Beta", "Gamma")))]
        | length > 0 and all(.[]; .checked | not)' "$1" >/dev/null
}
shots_before="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' | wc -l)"
# The UI reopens in Window mode, where it was left.
xdotool key Print
a11y_until "$ARTIFACTS/a11y-shot-win-none.json" 'any(.[]; .name == "Capture" and .showing)' 20 ||
    fail G-SCREENSHOT-UI-WINDOW "Print did not reopen the screenshot UI"
none_checked "$ARTIFACTS/a11y-shot-win-none.json" ||
    fail G-SCREENSHOT-UI-WINDOW "with no window focused, a window starts chosen"
xdotool key Return
cstate 'all(.layers[]; .namespace != "tuna-screenshot-ui")' "Capture with no window chosen closed the UI" 5 ||
    fail G-SCREENSHOT-UI-WINDOW "Capture with no window chosen left the screenshot UI open"
sleep 2
[ "$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' | wc -l)" -eq "$shots_before" ] ||
    fail G-SCREENSHOT-UI-WINDOW "Capture with no window chosen saved a picture"
xdotool key Print
a11y_until "$ARTIFACTS/a11y-shot-win-arrow-open.json" 'any(.[]; .name == "Capture" and .showing)' 20 ||
    fail G-SCREENSHOT-UI-WINDOW "Print did not reopen the screenshot UI for the arrow"
none_checked "$ARTIFACTS/a11y-shot-win-arrow-open.json" ||
    fail G-SCREENSHOT-UI-WINDOW "with no window focused, a window starts chosen on reopening"
xdotool key Right
a11y_until "$ARTIFACTS/a11y-shot-win-arrow.json" \
    '[.[] | select(.showing and .checked and (.name | IN("Alpha", "Beta", "Gamma")))] | length == 1' ||
    fail G-SCREENSHOT-UI-WINDOW "an arrow chose no window"
xdotool key Escape
cstate 'all(.layers[]; .namespace != "tuna-screenshot-ui")' "the screenshot UI closed after the arrow" 5 ||
    fail G-SCREENSHOT-UI-WINDOW "Escape did not close the screenshot UI"
# Turning the key off clears the mark.
tuna_gsettings_reset org.tuna.shell.privacy capture-exclusion
cstate '.capture_excluded == [] and (.multitasking.capture_exclusion | not)' "capture exclusion off" ||
    fail G-SCREENSHOT-UI-WINDOW "the window stayed hidden from screen sharing"
pass G-SCREENSHOT-UI-WINDOW "Window shows GNOME's window selector ($focused_title chosen); choosing $target and Capture saves it alone ($dims); with none focused none is chosen, Capture saves nothing and an arrow chooses one"
sleep 1

# cast_differing A B: how many of two raw gray pictures' pixels differ by more
# than VP8's loss, or "unreadable" unless both have the same, non-zero size.
cast_differing() {
    { od -An -v -tu1 -w1 "$1"; echo next; od -An -v -tu1 -w1 "$2"; } | awk '
        $1 == "next" { second = 1; next }
        !second { a[n++] = $1; next }
        { d = $1 - a[m++]; if (d > 40 || d < -40) differ++ }
        END { if (!n || n != m) print "unreadable"; else print differ + 0 }'
}
# cast_differing_area A B WIDTH X0: the box those pixels are in, in the
# picture; A and B are WIDTH wide and start at its column X0.
cast_differing_area() {
    { od -An -v -tu1 -w1 "$1"; echo next; od -An -v -tu1 -w1 "$2"; } | awk -v w="$3" -v x0="$4" '
        $1 == "next" { second = 1; next }
        !second { a[n++] = $1; next }
        { i = m++; d = $1 - a[i]; if (d <= 40 && d >= -40) next
          x = x0 + i % w; y = int(i / w)
          if (!found++) { left = right = x; top = y }
          if (x < left) left = x
          if (x > right) right = x
          bottom = y }
        END { if (found) printf "x %d..%d, y %d..%d\n", left, right, top, bottom }'
}
# cast_region PICTURE W H X Y OUT: that part of a video's last frame, or of a
# still picture, raw gray.
cast_region() {
    # Every frame to a file, then the last from it: uutils tail (Ubuntu
    # 26.04) can give more than asked from a pipe. A failed decode leaves a
    # short crop, which pointer_compare names.
    : >"$6.all"
    ffmpeg -nostdin -loglevel error -i "$1" -vf "crop=$2:$3:$4:$5,format=gray" -f rawvideo -y "$6.all" || true
    tail -c $(($2 * $3)) "$6.all" >"$6"
    rm -f "$6.all"
}
# pointer_toggle GATE on|off TREE: turn Show Pointer so in the open screenshot
# UI, whose accessible tree TREE holds.
pointer_toggle() {
    [ "$2" = on ] && cast_checked=true || cast_checked=false
    cast_toggle="any(.[]; .name == \"Show Pointer\" and .showing and .checked == $cast_checked)"
    if ! jq -e "$cast_toggle" "$3" >/dev/null; then
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$3" 20 \
            --press "Show Pointer" || fail "$1" "could not press Show Pointer ($2)"
        jq -e "$cast_toggle" "$3" >/dev/null ||
            fail "$1" "Show Pointer did not turn $2"
    fi
}
# pointer_window_open GATE: a still window of one color over the centred
# quarter ($cast_x,$cast_y, $cast_w x $cast_h), and $cast_px,$cast_py in it.
pointer_window_open() {
    cast_focus="$(jq -r .focused "$CSTATE")"
    cast_home_x="$(jq -r '.pointer_position[0] | floor' "$CSTATE")"
    cast_home_y="$(jq -r '.pointer_position[1] | floor' "$CSTATE")"
    TUNA_TEST_SOLID_BACKGROUND=1 WAYLAND_DISPLAY="$SOCKET_NAME" "$PY" "$ROOT/scripts/lib/tuna-test-window.py" Pointer "#2a9d3a" \
        >"$ARTIFACTS/window-Pointer.log" 2>&1 &
    COVER_PID=$!
    cstate '.focused_app_id == "tuna-test-pointer"' "the still window focused" ||
        fail "$1" "the still window never took focus"
    # The unmaximized window already covers the area below: wait for the
    # transition itself, or the screen can be frozen mid-animation. That was
    # #3339 (run 51898602068): the first screenshot had the label about a pixel
    # off, over a faint enlarged copy from the old frame, and 52 pixels of the
    # label differed from the second.
    size_change super+Up pointer-window ||
        fail "$1" "the still window did not finish maximizing"
    cast_x=$((WIDTH * 3 / 8))
    cast_y=$((HEIGHT * 3 / 8))
    cast_w=$((WIDTH / 4))
    cast_h=$((HEIGHT / 4))
    # Its header bar (under 60px) stays above the captured area.
    cstate "any(.windows[]; .app_id == \"tuna-test-pointer\" and (.rect | .[0] <= $cast_x and .[1] + 60 <= $cast_y
        and .[0] + .[2] >= $((cast_x + cast_w)) and .[1] + .[3] >= $((cast_y + cast_h))))" "the still window over the area" ||
        fail "$1" "the still window does not cover the captured area"
    # Up and left of the window's centred label.
    cast_px=$((cast_x + 60))
    cast_py=$((cast_y + 50))
}
# pointer_place GATE STATE: a real motion ending at $cast_px,$cast_py.
pointer_place() {
    xdotool mousemove --window "$WID" $((cast_px + 3)) "$cast_py"
    sleep 0.2
    xdotool mousemove --window "$WID" "$cast_px" "$cast_py"
    cstate ".pointer_position == [$cast_px, $cast_py]" "the pointer inside the captured area" 5 ||
        fail "$1" "the pointer is not inside the captured area ($2)"
}
# pointer_window_close GATE: the window gone, focus and pointer put back.
pointer_window_close() {
    kill "$COVER_PID" 2>/dev/null || true
    wait "$COVER_PID" 2>/dev/null || true
    COVER_PID=""
    cstate ".focused == $cast_focus" "the focus back where it was" ||
        fail "$1" "closing the still window did not give the focus back"
    xdotool mousemove --window "$WID" "$cast_home_x" "$cast_home_y"
}
# pointer_compare GATE PICTURES EXTENSION: the size and the pointer's pixels of
# PICTURES-on.EXTENSION and PICTURES-off.EXTENSION. Sets $cast_on_off,
# $cast_off_plain and $cast_away: the pixels that differ at the pointer, off
# the plain color there with the toggle off, and in the right half; and
# $cast_away_area, where in the picture the last of these are.
pointer_compare() {
    for cast_state in on off; do
        cast_raw="$2-$cast_state"
        cast_dims="$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height -of csv=p=0 "$cast_raw.$3")"
        [ "$cast_dims" = "$cast_w,$cast_h" ] ||
            fail "$1" "the picture with Show Pointer $cast_state is $cast_dims, not $cast_w,$cast_h"
        # 48x48 around the pointer; the plain color beside it; and the
        # right half, with half of the label in it.
        cast_region "$cast_raw.$3" 48 48 48 38 "$cast_raw-at.gray"
        cast_region "$cast_raw.$3" 48 48 48 140 "$cast_raw-plain.gray"
        cast_region "$cast_raw.$3" $((cast_w / 2)) "$cast_h" $((cast_w / 2)) 0 "$cast_raw-away.gray"
        # A short crop is no picture, not one that looks like the other.
        for cast_crop in at:2304 plain:2304 away:$((cast_h * (cast_w / 2))); do
            cast_file="$cast_raw-${cast_crop%:*}.gray"
            cast_bytes=$(($(wc -c <"$cast_file")))
            [ "$cast_bytes" -eq "${cast_crop#*:}" ] ||
                fail "$1" "no picture to compare: $cast_file holds $cast_bytes of ${cast_crop#*:} bytes ($cast_raw.$3 has $(ffprobe -v error -count_frames -select_streams v:0 -show_entries stream=nb_read_frames -of csv=p=0 "$cast_raw.$3") decoded frames)"
        done
    done
    cast_on_off="$(cast_differing "$2-on-at.gray" "$2-off-at.gray")"
    cast_off_plain="$(cast_differing "$2-off-at.gray" "$2-off-plain.gray")"
    cast_away="$(cast_differing "$2-on-away.gray" "$2-off-away.gray")"
    cast_away_area="$(cast_differing_area "$2-on-away.gray" "$2-off-away.gray" $((cast_w / 2)) $((cast_w / 2)))"
    [ "$cast_on_off" -ge 40 ] 2>/dev/null ||
        fail "$1" "Show Pointer on and off look the same at the pointer ($cast_on_off pixels differ)"
    [ "$cast_off_plain" -le 4 ] 2>/dev/null ||
        fail "$1" "with Show Pointer off something is drawn at the pointer ($cast_off_plain pixels off the plain color)"
}
# pointer_shot on|off: a Selection screenshot with Show Pointer so set, into
# $ARTIFACTS/screenshot-pointer-$1.png. The UI shows the screen as it was when
# it opened, so the pointer is put at $cast_px,$cast_py before that.
pointer_shot() {
    shot_tree="$ARTIFACTS/a11y-shot-pointer-$1"
    shot_area="any(.[]; .showing and .name == \"Selected area at x $cast_x, y $cast_y, width $cast_w, height $cast_h\")"
    pointer_place G-SCREENSHOT-POINTER "$1"
    xdotool key Print
    a11y_until "$shot_tree-open.json" 'any(.[]; .name == "Capture" and .showing)' 20 ||
        fail G-SCREENSHOT-POINTER "Print did not open the screenshot UI ($1)"
    # Selection, and its first area whatever an earlier gate left.
    xdotool key --clearmodifiers s r
    a11y_until "$shot_tree-toggle.json" "$shot_area" 20 ||
        fail G-SCREENSHOT-POINTER "the selection is not the centred quarter ($1)"
    pointer_toggle G-SCREENSHOT-POINTER "$1" "$shot_tree-toggle.json"
    scrot "$ARTIFACTS/screenshot-pointer-$1-ui.png" >/dev/null
    sleep 1.1 # GNOME filenames have one-second resolution.
    : >"$ARTIFACTS/screenshot-pointer-$1.started"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$shot_tree-capture.json" 20 \
        --press "Capture" || fail G-SCREENSHOT-POINTER "could not press Capture ($1)"
    cstate 'all(.layers[]; .namespace != "tuna-screenshot-ui")' "the screenshot UI closed" ||
        fail G-SCREENSHOT-POINTER "Capture left the screenshot UI open ($1)"
    shot_file=""
    end=$(($(date +%s) + 15))
    until [ -n "$shot_file" ] || [ "$(date +%s)" -gt "$end" ]; do
        sleep 0.3
        shot_file="$(find "$XDG_PICTURES_DIR/Screenshots" -name 'Screenshot From *.png' \
            -newer "$ARTIFACTS/screenshot-pointer-$1.started" 2>/dev/null | head -1)"
    done
    [ -n "$shot_file" ] || fail G-SCREENSHOT-POINTER "Capture saved nothing ($1)"
    sleep 0.3 # The file may have been found while it was being written.
    cp "$shot_file" "$ARTIFACTS/screenshot-pointer-$1.png"
}
# G-SCREENSHOT-POINTER (#590): Show Pointer decides whether a still screenshot
# has the pointer that was there when the UI opened. The toggle is left off,
# as the UI starts.
screenshot_pointer_gate() {
    pointer_window_open G-SCREENSHOT-POINTER
    pointer_shot on
    pointer_shot off
    pointer_compare G-SCREENSHOT-POINTER "$ARTIFACTS/screenshot-pointer" png
    [ "$cast_away" -le 4 ] 2>/dev/null ||
        fail G-SCREENSHOT-POINTER "the two screenshots differ away from the pointer ($cast_away pixels, at $cast_away_area)"
    pointer_window_close G-SCREENSHOT-POINTER
    pass G-SCREENSHOT-POINTER "a Selection screenshot has the pointer with Show Pointer on ($cast_on_off pixels at it) and not with it off ($cast_off_plain); the rest of the picture is the same ($cast_away)"
}
# pointer_cast on|off: record the selection with Show Pointer so set and the
# pointer at $cast_px,$cast_py, into $ARTIFACTS/screencast-pointer-$1.webm.
pointer_cast() {
    cast_tree="$ARTIFACTS/a11y-cast-pointer-$1"
    xdotool key Print
    a11y_until "$cast_tree-open.json" 'any(.[]; .name == "Capture" and .showing)' 20 ||
        fail G-SCREENCAST-POINTER "Print did not open the screenshot UI ($1)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$cast_tree-switch.json" 20 \
        --press "Record Screen" || fail G-SCREENCAST-POINTER "could not switch to screencast ($1)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$cast_tree-toggle.json" 20 \
        --press "Selection" || fail G-SCREENCAST-POINTER "could not choose Selection ($1)"
    pointer_toggle G-SCREENCAST-POINTER "$1" "$cast_tree-toggle.json"
    : >"$ARTIFACTS/screencast-pointer-$1.started"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$cast_tree-capture.json" 20 \
        --press "Capture" || fail G-SCREENCAST-POINTER "could not press Capture ($1)"
    cast_video=""
    end=$(($(date +%s) + 20))
    until [ -n "$cast_video" ] || [ "$(date +%s)" -gt "$end" ]; do
        sleep 0.3
        cast_video="$(find "$XDG_VIDEOS_DIR/Screencasts" -name 'Screencast From *.webm' \
            -newer "$ARTIFACTS/screencast-pointer-$1.started" 2>/dev/null | head -1)"
    done
    [ -n "$cast_video" ] || fail G-SCREENCAST-POINTER "no recording started ($1)"
    # The UI is gone: the pointer ends at the same place both times.
    pointer_place G-SCREENCAST-POINTER "$1"
    sleep 3
    a11y_until "$cast_tree-recording.json" 'any(.[]; .name == "Stop Screencast" and .showing)' 20 ||
        fail G-SCREENCAST-POINTER "no recording indicator in the panel ($1)"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$cast_tree-stop.json" 20 \
        --press "Stop Screencast" || fail G-SCREENCAST-POINTER "could not press Stop Screencast ($1)"
    # The indicator goes once the file is finished.
    a11y_until "$cast_tree-stopped.json" 'all(.[]; (.name == "Stop Screencast" and .showing) | not)' 20 ||
        fail G-SCREENCAST-POINTER "the indicator stayed after Stop ($1)"
    mv "$cast_video" "$ARTIFACTS/screencast-pointer-$1.webm"
}
# G-SCREENCAST-POINTER (#590): GNOME's draw-cursor. The same selection (the
# centred quarter), over a still window of one color, recorded with Show
# Pointer on and then off, which is how the UI starts and is left.
screencast_pointer_gate() {
    pointer_window_open G-SCREENCAST-POINTER
    pointer_cast on
    pointer_cast off
    pointer_compare G-SCREENCAST-POINTER "$ARTIFACTS/screencast-pointer" webm
    [ "$cast_away" -le $((cast_w * cast_h / 200)) ] 2>/dev/null ||
        fail G-SCREENCAST-POINTER "the two recordings differ away from the pointer ($cast_away pixels, at $cast_away_area)"
    pointer_window_close G-SCREENCAST-POINTER
    pass G-SCREENCAST-POINTER "Show Pointer on records the pointer ($cast_on_off pixels at it) and off leaves it out ($cast_off_plain); the rest of the picture is the same ($cast_away)"
}

# Still screenshots need no PipeWire.
screenshot_pointer_gate

# Screen sharing (#61): the portal's calls, a frame over PipeWire.
if [ -n "$PW_PIDS" ] && command -v gst-launch-1.0 >/dev/null 2>&1; then
    "$PY" "$ROOT/scripts/lib/tuna-capture-security-client.py" >"$ARTIFACTS/capture-denial.log" 2>&1 ||
        fail G-CAPTURE-DENY "capture admission failed: $(tail -3 "$ARTIFACTS/capture-denial.log")"
    pass G-CAPTURE-DENY "untrusted callers and forged portal name denied screenshots, screencasts and shell recorder"

    portal_start
    for decision in cancel grant; do
        "$PY" "$ROOT/scripts/lib/tuna-portal-capture-client.py" "$ARTIFACTS/portal-$decision.png" "$decision" >"$ARTIFACTS/portal-$decision.log" 2>&1 &
        PORTAL_CLIENT=$!
        "$PY" "$ROOT/scripts/lib/tuna-portal-consent.py" "$ARTIFACTS/a11y-portal-$decision.json" "$decision" ||
            fail G-PORTAL-CONSENT "actual picker could not $decision"
        wait "$PORTAL_CLIENT" || fail G-PORTAL-CONSENT "frontend $decision failed: $(tail -3 "$ARTIFACTS/portal-$decision.log")"
    done
    [ -s "$ARTIFACTS/portal-grant.png" ] || fail G-PORTAL-CONSENT "granted frontend returned no consumed frame"
    [ ! -f "$ARTIFACTS/portal-cancel.png" ] || fail G-PORTAL-CONSENT "cancel produced frame"
    pass G-PORTAL-CONSENT "actual GNOME picker Cancel denies; Share grants and streams; owner Close removes node"
    remote_access_indicator_gate

    # GNOME's screen recorder: the screenshot UI's video switch records
    # the selection (GNOME's first one, a centred quarter) as VP8 WebM in
    # Videos/Screencasts; the panel's red indicator stops it.
    sleep 1
    xdotool key Print
    end=$(($(date +%s) + 20))
    until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cast-open.json" 5 >/dev/null 2>&1 &&
        showing "$ARTIFACTS/a11y-cast-open.json" "Capture" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.5; done
    showing "$ARTIFACTS/a11y-cast-open.json" "Capture" || fail G-SCREENCAST-UI "Print did not open the screenshot UI"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cast-switch.json" 20 \
        --press "Record Screen" || fail G-SCREENCAST-UI "could not switch to screencast"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cast-selection.json" 20 \
        --press "Selection" || fail G-SCREENCAST-UI "could not choose Selection"
    scrot "$ARTIFACTS/24i-screencast-ui.png" >/dev/null
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cast-capture.json" 20 \
        --press "Capture" || fail G-SCREENCAST-UI "could not press Capture"
    end=$(($(date +%s) + 20))
    until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cast-recording.json" 5 >/dev/null 2>&1 &&
        showing "$ARTIFACTS/a11y-cast-recording.json" "Stop Screencast" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.5; done
    showing "$ARTIFACTS/a11y-cast-recording.json" "Stop Screencast" ||
        fail G-SCREENCAST-UI "no recording indicator in the panel"
    pw-dump >"$ARTIFACTS/pipewire-granted.json"
    jq -e 'any(.[]; .type == "PipeWire:Interface:Node" and ((.info.props["node.name"] // "" | contains("tuna-screen-cast")) or (.info.props["media.name"] // "" | contains("tuna-screen-cast"))))' "$ARTIFACTS/pipewire-granted.json" >/dev/null ||
        fail G-CAPTURE-GRANT "consented UI recording has no PipeWire capture node"
    sleep 3
    scrot "$ARTIFACTS/24j-recording-indicator.png" >/dev/null
    # The indicator is GNOME's red ($red_4) panel button.
    ffmpeg -loglevel error -i "$ARTIFACTS/24j-recording-indicator.png" -vf "crop=$WIDTH:1:0:16" \
        -f rawvideo -pix_fmt rgb24 - | od -An -tu1 -v | tr -s ' ' '\n' | awk 'NF' | paste - - - |
        awk '$1 > 150 && $2 < 70 && $3 < 80 { found = 1 } END { exit !found }' ||
        fail G-SCREENCAST-UI "no red recording indicator in the panel"
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cast-stop.json" 20 \
        --press "Stop Screencast" || fail G-SCREENCAST-UI "could not press Stop Screencast"
    end=$(($(date +%s) + 20))
    until [ -n "$(find "$XDG_VIDEOS_DIR/Screencasts" -name 'Screencast From *.webm' 2>/dev/null)" ] &&
        "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-cast-stopped.json" 5 >/dev/null 2>&1 &&
        ! showing "$ARTIFACTS/a11y-cast-stopped.json" "Stop Screencast" || [ "$(date +%s)" -gt "$end" ]; do sleep 0.5; done
    if showing "$ARTIFACTS/a11y-cast-stopped.json" "Stop Screencast"; then
        fail G-SCREENCAST-UI "the indicator stayed after Stop"
    fi
    pw-dump >"$ARTIFACTS/pipewire-revoked.json"
    jq -e 'all(.[]; .type != "PipeWire:Interface:Node" or ((.info.props["node.name"] // "" | contains("tuna-screen-cast") | not) and (.info.props["media.name"] // "" | contains("tuna-screen-cast") | not)))' "$ARTIFACTS/pipewire-revoked.json" >/dev/null ||
        fail G-CAPTURE-REVOKE "Stop Screencast left a PipeWire capture node"
    pass G-CAPTURE-REVOKE "UI grant creates PipeWire node; explicit Stop removes it"
    video="$(find "$XDG_VIDEOS_DIR/Screencasts" -name 'Screencast From *.webm' 2>/dev/null | head -1)"
    [ -n "$video" ] || fail G-SCREENCAST-UI "no Videos/Screencasts/Screencast From *.webm"
    cp "$video" "$ARTIFACTS/screencast-ui.webm"
    info="$(ffprobe -v error -count_frames -select_streams v:0 \
        -show_entries stream=codec_name,width,height,nb_read_frames -of csv=p=0 "$video")"
    want_w=$((WIDTH / 4))
    want_h=$((HEIGHT / 4))
    case "$info" in
        "vp8,$want_w,$want_h,"*) ;;
        *) fail G-SCREENCAST-UI "the recording is '$info', not a ${want_w}x${want_h} VP8 video" ;;
    esac
    frames="${info##*,}"
    [ "${frames:-0}" -ge 2 ] 2>/dev/null || fail G-SCREENCAST-UI "the recording has ${frames:-no} frames"
    pass G-SCREENCAST-UI "the video switch records the selection ($info) to $(basename "$video") with GNOME's indicator"
    screencast_pointer_gate

    # External D-Bus callers cannot borrow the shell's capture identity.
    reply="$(gdbus call --session --dest org.gnome.Shell.Screencast \
        --object-path /org/gnome/Shell/Screencast \
        --method org.gnome.Shell.Screencast.Screencast "Screencasts/D-Bus %d %t" "@a{sv} {}" 2>&1)" &&
        fail G-SCREENCAST-DBUS "untrusted recording unexpectedly accepted: $reply"
    case "$reply" in *AccessDenied*) ;; *) fail G-SCREENCAST-DBUS "unexpected denial: $reply" ;; esac
    pass G-SCREENCAST-DBUS "external D-Bus recorder cannot bypass screenshot UI consent"

else
    echo "tuna-gtk-shell-proof: G-SCREENCAST skipped (no pipewire, wireplumber or gstreamer)"
fi

# Display settings (#59, #340): what GNOME Settings' Displays panel
# sends, against Mutter 51's DisplayConfig semantics.
DISPLAY_LOG="$ARTIFACTS/display-settings.log"
display_state() {
    gdbus call --session --dest org.gnome.Mutter.DisplayConfig \
        --object-path /org/gnome/Mutter/DisplayConfig \
        --method org.gnome.Mutter.DisplayConfig.GetCurrentState
}
display_serial() {
    display_state | sed -n 's/^(uint32 \([0-9]*\),.*/\1/p'
}
# apply_display METHOD SCALE [MODE] [SERIAL]: the configuration serial
# comes from GetCurrentState, as GNOME Settings reads it.
apply_display() {
    serial="${4:-$(display_serial)}"
    [ -n "$serial" ] || return 1
    gdbus call --session --dest org.gnome.Mutter.DisplayConfig \
        --object-path /org/gnome/Mutter/DisplayConfig \
        --method org.gnome.Mutter.DisplayConfig.ApplyMonitorsConfig \
        "$serial" "$1" "[(0, 0, $2, uint32 0, true, [('tuna-0', '${3:-${WIDTH}x${HEIGHT}@60.000}', {'color-mode': <uint32 0>, 'underscanning': <false>})])]" \
        "@a{sv} {}" >>"$DISPLAY_LOG" 2>&1
}
# GNOME Shell's "Keep these display settings?" dialog: wait until it
# shows its countdown, then press NAME as a screen-reader user would.
display_dialog_press() {
    end=$(($(date +%s) + 10))
    until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-display-change-$2.json" 5 >/dev/null 2>&1 &&
        showing "$ARTIFACTS/a11y-display-change-$2.json" "$1"; do
        [ "$(date +%s)" -le "$end" ] || return 1
        sleep 0.3
    done
    jq -e 'any(.[]; .showing and (.name | test("^Settings changes will revert in [0-9]+ seconds?$")))' \
        "$ARTIFACTS/a11y-display-change-$2.json" >/dev/null || return 1
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-display-change-$2-pressed.json" 5 \
        --press "$1" >/dev/null 2>&1
}
# GetCurrentState lists the nested monitor's mode with Mutter's flags
# and the scales Mutter 51 computes for 1280x800.
display_state >"$ARTIFACTS/display-state.txt" 2>&1 ||
    fail G-DISPLAY-SETTINGS "GetCurrentState failed: $(tail -2 "$ARTIFACTS/display-state.txt")"
if ! { grep -qF "('${WIDTH}x${HEIGHT}@60.000', ${WIDTH}, ${HEIGHT}, 60.0, 1.0, [1.0, 1.25, 1.3333333730697632, 1.6666666269302368]" "$ARTIFACTS/display-state.txt" &&
    grep -qF "'is-current': <true>" "$ARTIFACTS/display-state.txt" &&
    grep -qF "'is-preferred': <true>" "$ARTIFACTS/display-state.txt" &&
    grep -qF "{'layout-mode': <uint32 1>}" "$ARTIFACTS/display-state.txt"; }; then
    fail G-DISPLAY-SETTINGS "GetCurrentState is not Mutter's: $(cat "$ARTIFACTS/display-state.txt")"
fi
serial=$(display_serial)
[ -n "$serial" ] || fail G-DISPLAY-SETTINGS "no configuration serial"
# Verify (method 0) checks without changing anything; Mutter's errors.
apply_display 0 1 "640x480@60.000" &&
    fail G-DISPLAY-SETTINGS "an unknown mode verified"
tail -2 "$DISPLAY_LOG" | grep -q "InvalidArgs.*Invalid mode '640x480@60.000' specified" ||
    fail G-DISPLAY-SETTINGS "an unknown mode was not refused as Mutter does: $(tail -2 "$DISPLAY_LOG")"
apply_display 0 1.5 &&
    fail G-DISPLAY-SETTINGS "an unsupported scale verified"
tail -2 "$DISPLAY_LOG" | grep -q "Scale 1.5 not valid for resolution ${WIDTH}x${HEIGHT}" ||
    fail G-DISPLAY-SETTINGS "scale 1.5 was not refused as Mutter does: $(tail -2 "$DISPLAY_LOG")"
apply_display 1 1 "" "$((serial + 1))" &&
    fail G-DISPLAY-SETTINGS "a stale serial was accepted"
tail -2 "$DISPLAY_LOG" | grep -q "AccessDenied.*stale information" ||
    fail G-DISPLAY-SETTINGS "a stale serial was not AccessDenied: $(tail -2 "$DISPLAY_LOG")"
apply_display 0 1.25 || fail G-DISPLAY-SETTINGS "a valid configuration did not verify: $(tail -2 "$DISPLAY_LOG")"
if ! { [ "$(display_serial)" = "$serial" ] && [ ! -e "$XDG_CONFIG_HOME/tuna/monitors.xml" ] &&
    cstate ".layers | any(.namespace == \"tuna-panel\" and .rect[2] == $WIDTH)" "verify changes nothing" 5; }; then
    fail G-DISPLAY-SETTINGS "verifying changed the configuration"
fi
# The observer must subscribe before the actual display configuration changes.
python3 "$ROOT/scripts/lib/tuna-introspect-size-client.py" \
    "$ARTIFACTS/introspect-size.json" "$WIDTH" "$HEIGHT" \
    >"$ARTIFACTS/introspect-size.log" 2>&1 &
SIZE_CLIENT=$!
wait_size_marker() {
    for _ in $(seq 1 100); do
        [ ! -f "$ARTIFACTS/introspect-size.json.$1" ] || return 0
        kill -0 "$SIZE_CLIENT" 2>/dev/null || return 1
        sleep 0.1
    done
    return 1
}
wait_size_marker ready || fail G-INTROSPECT-SIZE "D-Bus desktop-size observer did not subscribe"
screen_started=$(tval monitor_change started)
screen_frames=$(tval monitor_change animated_frames)
anim_clock 0
cstate '.animation_clock_manual' "frozen monitor clock" ||
    fail G-MONITOR-TRANSITION "the clock file did not freeze animation time"
# Persistent (method 2), as GNOME Settings' Apply sends it: applied at
# once, saved only once GNOME Shell's dialog keeps it.
apply_display 2 1.25 || fail G-DISPLAY-SETTINGS "ApplyMonitorsConfig failed: $(tail -2 "$DISPLAY_LOG")"
cstate '.layers | any(.namespace == "tuna-panel" and .rect[2] == 1024)' "125 percent" ||
    fail G-DISPLAY-SETTINGS "the layout did not follow scale 1.25"
cstate '.display_config.awaiting_confirmation' "awaiting confirmation" 5 ||
    fail G-DISPLAY-SETTINGS "a persistent change did not await confirmation"
[ ! -e "$XDG_CONFIG_HOME/tuna/monitors.xml" ] ||
    fail G-DISPLAY-SETTINGS "a persistent change was saved before GNOME Shell's dialog kept it"
display_dialog_press "Keep Changes" keep ||
    fail G-DISPLAY-SETTINGS "GNOME Shell's Keep these display settings? dialog did not offer Keep Changes"
cstate '(.display_config.awaiting_confirmation | not)' "kept" 5 ||
    fail G-DISPLAY-SETTINGS "Keep Changes did not confirm the change"
# GNOME's ScreenTransition: the old screen holds 250 ms, then fades out
# over the new one for 500 ms.
cstate ".transitions.monitor_change.started > $screen_started" "monitor transition began" ||
    fail G-MONITOR-TRANSITION "the monitor change did not picture the old screen"
tvalue monitor_change 1 || fail G-MONITOR-TRANSITION "the old screen was not held at first"
anim_clock 500
tvalue monitor_change 0.25 || fail G-MONITOR-TRANSITION "the old screen was not at ease-out-quad 25% 250 ms into its fade"
scrot "$ARTIFACTS/24a-monitor-transition-500ms.png" >/dev/null
anim_clock 750
tsettled monitor_change "$screen_started" "$screen_frames" ||
    fail G-MONITOR-TRANSITION "the monitor change did not fade the old screen out and settle"
real_clock || fail G-MONITOR-TRANSITION "removing the clock file did not resume real time"
grep -q '<scale>1.25</scale>' "$XDG_CONFIG_HOME/tuna/monitors.xml" 2>/dev/null ||
    fail G-DISPLAY-SETTINGS "the arrangement was not saved to tuna/monitors.xml"
# Mutter's monitors.xml: layout mode, full monitor spec, the mode.
for element in '<layoutmode>logical</layoutmode>' '<connector>tuna-0</connector>' \
    '<vendor>Tuna Desktop</vendor>' "<width>${WIDTH}</width>" "<height>${HEIGHT}</height>" \
    '<rate>60.000</rate>' '<primary>yes</primary>'; do
    grep -qF "$element" "$XDG_CONFIG_HOME/tuna/monitors.xml" ||
        fail G-DISPLAY-SETTINGS "tuna/monitors.xml lacks Mutter's $element"
done
cp "$XDG_CONFIG_HOME/tuna/monitors.xml" "$ARTIFACTS/monitors-kept.xml"
scrot "$ARTIFACTS/24-scale-125.png" >/dev/null
wait_size_marker scaled || fail G-INTROSPECT-SIZE "scaled property and notification did not reach the real client"
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
cstate '(.animations_enabled | not)' "still monitors" ||
    fail G-MONITOR-TRANSITION "enable-animations false did not reach the compositor"
screen_started=$(tval monitor_change started)
# Temporary (method 1): applied, never confirmed nor saved.
apply_display 1 1 || fail G-DISPLAY-SETTINGS "restoring scale 1 failed"
cstate ".layers | any(.namespace == \"tuna-panel\" and .rect[2] == $WIDTH)" "100 percent" ||
    fail G-DISPLAY-SETTINGS "the layout did not return to scale 1"
cstate ".transitions.monitor_change.started == $screen_started and (.transitions.monitor_change.active | not)" "instant monitor change" 5 ||
    fail G-MONITOR-TRANSITION "the monitor change faded with animations off"
if ! { cstate '(.display_config.awaiting_confirmation | not)' "temporary" 5 &&
    cmp -s "$XDG_CONFIG_HOME/tuna/monitors.xml" "$ARTIFACTS/monitors-kept.xml"; }; then
    fail G-DISPLAY-SETTINGS "a temporary change asked for confirmation or was saved"
fi
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
cstate '.animations_enabled' "monitor motion restored" ||
    fail G-MONITOR-TRANSITION "enable-animations true did not reach the compositor"
pass G-MONITOR-TRANSITION "a monitor change fades the old screen out over 750 ms, then nothing animates; none with animations off"
wait "$SIZE_CLIENT" || fail G-INTROSPECT-SIZE "restored desktop size did not reach the D-Bus client"
pass G-INTROSPECT-SIZE "initial desktop size and two actual scale-change notifications agree"
# Revert Settings returns the configuration before the change at once.
apply_display 2 1.25 || fail G-DISPLAY-SETTINGS "the second persistent change failed: $(tail -2 "$DISPLAY_LOG")"
cstate '.layers | any(.namespace == "tuna-panel" and .rect[2] == 1024)' "125 percent again" ||
    fail G-DISPLAY-SETTINGS "the layout did not follow scale 1.25 again"
display_dialog_press "Revert Settings" revert ||
    fail G-DISPLAY-SETTINGS "GNOME Shell's dialog did not offer Revert Settings"
cstate "(.layers | any(.namespace == \"tuna-panel\" and .rect[2] == $WIDTH)) and (.display_config.awaiting_confirmation | not)" "reverted" 5 ||
    fail G-DISPLAY-SETTINGS "Revert Settings did not restore scale 1"
cmp -s "$XDG_CONFIG_HOME/tuna/monitors.xml" "$ARTIFACTS/monitors-kept.xml" ||
    fail G-DISPLAY-SETTINGS "a reverted change was saved"
# Unanswered, Mutter reverts after its 20 second timeout and the
# dialog's countdown closes it.
apply_display 2 1.25 || fail G-DISPLAY-SETTINGS "the third persistent change failed: $(tail -2 "$DISPLAY_LOG")"
cstate '(.layers | any(.namespace == "tuna-panel" and .rect[2] == 1024)) and .display_config.awaiting_confirmation' "awaiting the timeout" ||
    fail G-DISPLAY-SETTINGS "the third persistent change did not apply"
changed_at=$(date +%s)
cstate "(.layers | any(.namespace == \"tuna-panel\" and .rect[2] == $WIDTH)) and (.display_config.awaiting_confirmation | not)" "timed out" 30 ||
    fail G-DISPLAY-SETTINGS "an unanswered change did not revert"
elapsed=$(($(date +%s) - changed_at))
[ "$elapsed" -ge 18 ] || fail G-DISPLAY-SETTINGS "the change reverted after ${elapsed}s, before Mutter's 20 second timeout"
# The dialog's own one-second countdown started just after the change.
end=$(($(date +%s) + 5))
until "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-display-change-expired.json" 5 >/dev/null 2>&1 &&
    hidden "$ARTIFACTS/a11y-display-change-expired.json" "Keep Changes"; do
    [ "$(date +%s)" -le "$end" ] || fail G-DISPLAY-SETTINGS "the confirmation dialog outlived its countdown"
    sleep 0.5
done
cmp -s "$XDG_CONFIG_HOME/tuna/monitors.xml" "$ARTIFACTS/monitors-kept.xml" ||
    fail G-DISPLAY-SETTINGS "a timed-out change was saved"
pass G-DISPLAY-SETTINGS "GetCurrentState lists Mutter's modes and scales; verify, stale serials and bad modes answer like Mutter; temporary applies unsaved; persistent applies, awaits GNOME Shell's dialog, saves Mutter's monitors.xml on Keep Changes and reverts on Revert Settings or after 20 s"

# The 125% cursor and ripple gates run here, after every gate that reads
# the shell's GDK monitor. GTK before 4.20 keeps the ceiled factor of a
# fractional scale (2 for 1.25) once the output returns to 1, and halves
# the monitor to 640x400: G-IME-CANDIDATES' popup then flips above the
# cursor (run 43561022552). G-DISPLAY-SETTINGS above leaves scale 1.
cursor_windows="$(jq '.windows | length' "$CSTATE")"
tuna_gsettings_set org.gnome.desktop.interface locate-pointer true
cstate '.cursor.locate_pointer.enabled' "locate-pointer on at 125%" ||
    fail G-LOCATE-RIPPLE-PIXELS "locate-pointer true did not reach the compositor"
# Mutter 51's legacy cursor renderer at 125%: the sprite loads at the
# ceiled output scale (48px for size 24) and draws 24 logical = 30 physical
# px. SVG instead rasterizes at ceil(24 * 1.25) = 30px, with a scaled hotspot.
tuna_gsettings_set org.gnome.desktop.interface cursor-theme 'TunaProof'
tuna_gsettings_set org.gnome.desktop.interface cursor-size 24
cursor_probe shape default G-CURSOR-SCALE
cursor_scale 1.25 1024

probe_center="$(jq -r '.windows[] | select(.app_id == "tuna-cursor-probe") | .rect | "\(((.[0] + .[2] / 2) * 5 / 4) | floor) \(((.[1] + .[3] / 2) * 5 / 4) | floor)"' "$CSTATE")"
# shellcheck disable=SC2086 # two physical coordinates
xdotool mousemove --window "$WID" $probe_center
cstate '.cursor.name == "default" and .cursor.source == "client" and .cursor.scale == 1.25 and .cursor.image_theme == "TunaProofBase" and .cursor.image == [48, 48] and .cursor.logical == [24, 24]' "48px image at 125%" ||
    fail G-CURSOR-SCALE "at 125% size 24 did not load the theme's 48px image drawn at 24 logical px: $(jq -c .cursor "$CSTATE")"
cp "$CSTATE" "$ARTIFACTS/cursor-scale-125.json"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-scale-125.png" 30 0.625 0.625 25,173,125 --tolerance 1 ||
    fail G-CURSOR-SCALE "the 48px legacy image is not drawn as 30 physical px at its scaled hotspot"
tuna_gsettings_set org.gnome.desktop.interface cursor-theme TunaProofSvg
cstate '.cursor.image_theme == "TunaProofSvg" and .cursor.image == [30, 30] and .cursor.logical == [24, 24]' "scalable cursor at 125%" ||
    fail G-CURSOR-SCALE "at 125% the scalable theme did not rasterize directly at 30 physical px: $(jq -c .cursor "$CSTATE")"
"$PY" "$ROOT/scripts/lib/cursor-pixels.py" "$ARTIFACTS/cursor-scale-125-svg.png" 30 5 7.5 49,95,199 --tolerance 1 ||
    fail G-CURSOR-SCALE "the SVG cursor is not drawn as 30 physical px at its scaled hotspot"
ripple_scale_probe_id="$(jq '.windows[] | select(.app_id == "tuna-cursor-probe") | .id' "$CSTATE")"
kill "$CURSOR_PID" 2>/dev/null || true
wait "$CURSOR_PID" 2>/dev/null || true
CURSOR_PID=""
cstate ".windows | length == $cursor_windows" "scale cursor probe closed" ||
    fail G-CURSOR-SCALE "the cursor probe did not close"
# Unmapping removes the live window before its 150 ms destroy snapshot
# disappears. Let that exact effect complete on the real clock before
# ripple_pixels freezes time; otherwise the magenta ghost contaminates
# BEFORE and vanishes when the ripple clock advances to 415 ms.
cstate "(.animation_clock_manual | not) and (.window_lifecycle.history | any(.window == $ripple_scale_probe_id and .effect == \"destroy\" and .outcome == \"completed\"))" "scale cursor destroy completed" 5 ||
    fail G-LOCATE-RIPPLE-PIXELS "the scale cursor's destroy effect did not finish before freezing the ripple baseline"
tuna_gsettings_set org.gnome.desktop.interface cursor-theme "$cursor_theme_before"
tuna_gsettings_set org.gnome.desktop.interface cursor-size "$cursor_size_before"
pass G-CURSOR-SCALE "at 125% a size-24 cursor uses a 48px legacy image or a 30px SVG raster; both draw 30 physical px at the scaled hotspot"
ripple_pixels 1.25
cursor_scale 1 "$WIDTH"
pass G-LOCATE-RIPPLE-PIXELS "locate-pointer ripples draw GNOME's 1.1875x first ring at 415 ms (32 px at 100%, 40 px at 125%) towards the lightened accent and leave no residue"
tuna_gsettings_set org.gnome.desktop.interface locate-pointer false
cstate '.cursor.locate_pointer.enabled | not' "locate-pointer off after 125%" ||
    fail G-LOCATE-RIPPLE-PIXELS "locate-pointer false did not reach the compositor"

power_stubs_start

# GNOME Shell's brightness keys step the backlight through logind (back
# on the bus now) and show the brightness OSD.
sleep 2
before="$(cat "$BACKLIGHT/brightness")"
xdotool key XF86MonBrightnessUp
end=$(($(date +%s) + 5))
until [ "$(cat "$BACKLIGHT/brightness")" != "$before" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.3; done
after="$(cat "$BACKLIGHT/brightness")"
[ "$after" -gt "$before" ] ||
    fail G-KEY-BRIGHTNESS "the brightness key left the backlight at $after (was $before)"
# Let the OSD's 100 ms fade-in settle before the frame.
sleep 0.3
scrot "$ARTIFACTS/24c-brightness-osd.png" >/dev/null
pass G-KEY-BRIGHTNESS "the brightness key steps the backlight by a twentieth through logind"
# Per-monitor keys must identify the pointer's connector, even with a
# different backlight sorting first. The fake device mirrors sysfs.
mkdir -p "$ARTIFACTS/devices/card0-tuna-0" "$ARTIFACTS/devices/card0-other" "$ARTIFACTS/backlight/aaa-other"
ln -s "$ARTIFACTS/devices/card0-tuna-0" "$BACKLIGHT/device"
ln -s "$ARTIFACTS/devices/card0-other" "$ARTIFACTS/backlight/aaa-other/device"
echo 1000 >"$ARTIFACTS/backlight/aaa-other/max_brightness"
echo 700 >"$ARTIFACTS/backlight/aaa-other/brightness"
echo 1010 >"$BACKLIGHT/max_brightness"
echo raw >"$BACKLIGHT/type"
echo raw >"$ARTIFACTS/backlight/aaa-other/type"
"$PY" - "$ARTIFACTS/devices/card0-tuna-0" "$ARTIFACTS/devices/card0-other" "$TUNA_BACKLIGHT_TEST_CONNECTORS" <<'PYFIXTURE'
import json,os,pathlib,sys
path0=pathlib.Path(sys.argv[1]).resolve()
path1=pathlib.Path(sys.argv[2]).resolve()
for path,cid in [(path0,'1'),(path1,'2')]:
    for name,value in [('connector_id',cid),('status','connected'),('enabled','enabled')]:
        (path/name).write_text(value+'\n')
m0=path0.stat()
m1=path1.stat()
pathlib.Path(sys.argv[3]).write_text(json.dumps([
    dict(name='tuna-0',drm_device=0,connector_id=1,connector_sysfs=str(path0),connector_device=m0.st_dev,connector_inode=m0.st_ino),
    dict(name='other-0',drm_device=0,connector_id=2,connector_sysfs=str(path1),connector_device=m1.st_dev,connector_inode=m1.st_ino),
]))
PYFIXTURE
echo 510 >"$BACKLIGHT/brightness"
# The per-monitor actions stay on their GNOME defaults
# (Shift+XF86MonBrightness*): custom chords are covered by
# SWITCHER-REBIND, and startup grabs avoid mid-run re-grab races.
sleep 1.5
xdotool mousemove --window "$WID" 600 450
# Real GNOME floor..max normalization: 10..1010 gives twenty exact 50-unit steps.
for spec in 'XF86MonBrightnessUp:560' 'XF86MonBrightnessDown:510' 'XF86MonBrightnessCycle:560'; do
    # One press can land before a grab reaches the compositor; press
    # until the file moves, at most one step per press.
    end=$(($(date +%s) + 15))
    until [ "$(cat "$BACKLIGHT/brightness")" = "${spec#*:}" ] || [ "$(date +%s)" -gt "$end" ]; do
        xdotool key "shift+${spec%%:*}"
        sleep 1
    done
    [ "$(cat "$BACKLIGHT/brightness")" = "${spec#*:}" ] || fail G-MONITOR-BRIGHTNESS-KEYS "${spec%%:*} did not set ${spec#*:} on the pointer's monitor"
    [ "$(cat "$ARTIFACTS/backlight/aaa-other/brightness")" = 700 ] || fail G-MONITOR-BRIGHTNESS-KEYS "a different monitor's backlight changed"
done
echo 1010 >"$BACKLIGHT/brightness"
# Cycle through the default chord like up/down above: the custom Super+F3
# this step used to tap is no longer bound (see the loop comment).
end=$(($(date +%s) + 15))
until [ "$(cat "$BACKLIGHT/brightness")" = 10 ] || [ "$(date +%s)" -gt "$end" ]; do
    xdotool key "shift+XF86MonBrightnessCycle"
    sleep 1
done
# GNOME normalized zero maps to the hardware minimum, not a powered-off
# panel: Mutter's sysfs floor is max(1, max_brightness / 100).
[ "$(cat "$BACKLIGHT/brightness")" = 10 ] || fail G-MONITOR-BRIGHTNESS-KEYS "cycle did not wrap to the GNOME hardware minimum"
# Tuna's opt-in lower floor (org.tuna.shell.brightness floor, #1650):
# "minimum" reaches raw 1 and "off" raw 0 through the same keys; the first
# step up lights the panel again; idle dimming never goes below "minimum";
# turning the key back to "gnome" lifts a black panel to GNOME's floor at
# once. Synthetic raw 0..1010 fixture through the logind stub.
floor_press() { # KEY EXPECTED-TEST
    end=$(($(date +%s) + 15))
    until eval "$2" || [ "$(date +%s)" -gt "$end" ]; do
        xdotool key "shift+$1"
        sleep 1
    done
    eval "$2"
}
floor_wait() { # PRIMARY OTHER
    end=$(($(date +%s) + 10))
    until [ "$(cat "$BACKLIGHT/brightness")" = "$1" ] &&
        [ "$(cat "$ARTIFACTS/backlight/aaa-other/brightness")" = "$2" ] ||
        [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
    [ "$(cat "$BACKLIGHT/brightness")" = "$1" ] &&
        [ "$(cat "$ARTIFACTS/backlight/aaa-other/brightness")" = "$2" ]
}
floor_dimming() {
    end=$(($(date +%s) + 10))
    until gdbus call --session --dest org.gnome.Shell.Brightness \
        --object-path /org/gnome/Shell/Brightness \
        --method org.gnome.Shell.Brightness.SetDimming "$1" >/dev/null 2>&1; do
        [ "$(date +%s)" -gt "$end" ] && return 1
        sleep 0.1
    done
}
tuna_gsettings_set org.tuna.shell.brightness floor minimum ||
    fail G-BRIGHTNESS-FLOOR "org.tuna.shell.brightness floor is not installed"
echo 1010 >"$BACKLIGHT/brightness"
floor_press XF86MonBrightnessCycle '[ "$(cat "$BACKLIGHT/brightness")" = 1 ]' ||
    fail G-BRIGHTNESS-FLOOR "floor=minimum: cycle wrapped to $(cat "$BACKLIGHT/brightness"), not raw 1"
tuna_gsettings_set org.tuna.shell.brightness floor off
floor_press XF86MonBrightnessDown '[ "$(cat "$BACKLIGHT/brightness")" = 0 ]' ||
    fail G-BRIGHTNESS-FLOOR "floor=off: brightness-down left $(cat "$BACKLIGHT/brightness"), not 0"
[ "$(cat "$ARTIFACTS/backlight/aaa-other/brightness")" = 700 ] ||
    fail G-BRIGHTNESS-FLOOR "a different monitor's backlight changed"
floor_press XF86MonBrightnessUp '[ "$(cat "$BACKLIGHT/brightness")" != 0 ]' ||
    fail G-BRIGHTNESS-FLOOR "floor=off: brightness-up did not bring the backlight back from 0"
floor_lit="$(cat "$BACKLIGHT/brightness")"
[ "$floor_lit" = 51 ] || fail G-BRIGHTNESS-FLOOR "floor=off: one step up from 0 is $floor_lit, not 51 (a twentieth of 0..1010)"
floor_idle="$(gsettings get org.gnome.settings-daemon.plugins.power idle-brightness)"
tuna_gsettings_set org.gnome.settings-daemon.plugins.power idle-brightness 0
floor_dimming true || fail G-BRIGHTNESS-FLOOR "SetDimming(true) refused"
floor_wait 1 1 ||
    fail G-BRIGHTNESS-FLOOR "floor=off, idle-brightness 0: dimming reached $(cat "$BACKLIGHT/brightness")/$(cat "$ARTIFACTS/backlight/aaa-other/brightness"), not the minimum 1/1"
floor_dimming false || fail G-BRIGHTNESS-FLOOR "SetDimming(false) refused"
floor_wait "$floor_lit" 700 ||
    fail G-BRIGHTNESS-FLOOR "undimming did not restore $floor_lit/700"
tuna_gsettings_set org.gnome.settings-daemon.plugins.power idle-brightness "$floor_idle"
floor_wait "$floor_lit" 700 || fail G-BRIGHTNESS-FLOOR "restoring idle-brightness moved the backlight"
floor_press XF86MonBrightnessDown '[ "$(cat "$BACKLIGHT/brightness")" = 0 ]' ||
    fail G-BRIGHTNESS-FLOOR "floor=off: brightness-down did not return to 0"
tuna_gsettings_set org.tuna.shell.brightness floor gnome
floor_wait 10 700 ||
    fail G-BRIGHTNESS-FLOOR "floor=gnome did not lift a black panel to GNOME's floor 10 at once (left $(cat "$BACKLIGHT/brightness"))"
tuna_gsettings_reset org.tuna.shell.brightness floor
pass G-BRIGHTNESS-FLOOR "opt-in floor: minimum cycles to raw 1, off steps to 0 and back up, dimming stops at 1, gnome lifts 0 to GNOME's floor live; synthetic sysfs/logind only"
for key in screen-brightness-up-monitor screen-brightness-down-monitor screen-brightness-cycle-monitor; do
    tuna_gsettings_reset org.gnome.shell.keybindings "$key"
done
# Controlled backlight/logind policy test; no physical brightness claim.
# Global brightness is the maximum user level across outputs. The controller
# preserves each output's ratio, so with the second fixture at 700/1000 the
# primary's 50% slider request is intentionally below 50% of its range.
# Wait for both readbacks: the primary can already equal its floor while the other output is still applying.
expected_levels="$("$PY" - "$BACKLIGHT" "$ARTIFACTS/backlight/aaa-other" <<'PY_EXPECTED'
import pathlib
import sys

def scalar(path):
    return int(path.read_text().strip())

def reading(path):
    maximum = scalar(path / "max_brightness")
    minimum = max(1, maximum // 100)
    relative = (scalar(path / "brightness") - minimum) / (maximum - minimum)
    return maximum, minimum, relative

primary_max, primary_min, primary_relative = reading(pathlib.Path(sys.argv[1]))
other_max, other_min, other_relative = reading(pathlib.Path(sys.argv[2]))
global_relative = max(primary_relative, other_relative)
scale = 0.5 / global_relative if global_relative > 0 else 0
primary_target = primary_min + int((primary_max - primary_min) * primary_relative * scale + 0.5)
other_target = other_min + int((other_max - other_min) * other_relative * scale + 0.5)
print(primary_target, other_target)
PY_EXPECTED
)"
expected_primary="$(printf '%s\n' "$expected_levels" | cut -d ' ' -f1)"
expected_other="$(printf '%s\n' "$expected_levels" | cut -d ' ' -f2)"
# Close whatever the monitor-key sequence left open (the corner click
# toggles), then open quick settings so the Brightness slider is showing.
xdotool key Escape
sleep 1
open_qs
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-brightness-policy.json" 20 \
    --set Brightness 50 || fail G-BRIGHTNESS-CONTRACT "could not set associated user brightness"
end=$(($(date +%s) + 10))
until [ "$(cat "$BACKLIGHT/brightness")" = "$expected_primary" ] &&
    [ "$(cat "$ARTIFACTS/backlight/aaa-other/brightness")" = "$expected_other" ] ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
if [ "$(cat "$BACKLIGHT/brightness")" != "$expected_primary" ] ||
    [ "$(cat "$ARTIFACTS/backlight/aaa-other/brightness")" != "$expected_other" ]; then
    fail G-BRIGHTNESS-CONTRACT "actual associated user baseline missing (expected $expected_primary/$expected_other)"
fi
"$PY" "$ROOT/scripts/lib/gnome-brightness-proof.py" --out "$ARTIFACTS/brightness-controlled.json" \
    --controlled-root "$ARTIFACTS/backlight" --device tuna-bl --other-device aaa-other \
    --shell-executable "$privacy_expected_shell" >"$ARTIFACTS/brightness-controlled.log" 2>&1 ||
    fail G-BRIGHTNESS-CONTRACT "controlled policy/readback contract rejected; see retained JSON/log"
pass G-BRIGHTNESS-CONTRACT "actual original shell wire schema and controlled associated dim/restore/auto/reset readbacks; synthetic sysfs/logind only"
# GNOME Settings Daemon 51's idle transitions (gsd-power-manager.c
# idle_set_mode): DIM calls org.gnome.Shell.Brightness SetDimming(true),
# BLANK writes Mutter DisplayConfig PowerSaveMode 3 (disable_monitors) and
# NORMAL writes 0 (enable_monitors) then SetDimming(false). Blanking stops
# scanout even while the pointer moves; unblanking repaints, and undimming
# restores the exact user baseline. Nested: no CRTC is switched off here.
power_save_get() {
    gdbus call --session --dest org.gnome.Mutter.DisplayConfig \
        --object-path /org/gnome/Mutter/DisplayConfig \
        --method org.freedesktop.DBus.Properties.Get \
        org.gnome.Mutter.DisplayConfig PowerSaveMode
}
shell_dimming() {
    # A live idle-brightness change owns an asynchronous write/readback.
    # Like the undim boundary, admit this request only after that owner
    # completes; every error other than its explicit busy reply is fatal.
    dim_deadline=$(($(date +%s) + 10))
    until dim_error="$(gdbus call --session --dest org.gnome.Shell.Brightness \
        --object-path /org/gnome/Shell/Brightness \
        --method org.gnome.Shell.Brightness.SetDimming "$1" 2>&1 >/dev/null)"; do
        case "$dim_error" in
            *"brightness update already pending"*) ;;
            *) fail G-POWER-SAVE-MODE "SetDimming($1) refused: $dim_error" ;;
        esac
        [ "$(date +%s)" -le "$dim_deadline" ] ||
            fail G-POWER-SAVE-MODE "SetDimming($1) stayed pending"
        sleep 0.2
    done
}
# The monitor-key cycle above wrapped the primary to its hardware floor and
# the slider kept its zero ratio (CI 40815468357: tuna-bl 10/1010), so only
# the second output (aaa-other, ratio-scaled above its floor) can show a
# dim. GNOME 51 clips each output to min(idle, level); expect exact values.
power_baseline="$(cat "$BACKLIGHT/brightness")"
power_other="$ARTIFACTS/backlight/aaa-other"
power_other_baseline="$(cat "$power_other/brightness")"
power_idle="$(gsettings get org.gnome.settings-daemon.plugins.power idle-brightness)"
power_idle="${power_idle##* }"
power_dimmed="$("$PY" - "$power_idle" "$BACKLIGHT" "$power_other" <<'PY_DIMMED'
import pathlib
import sys

def dimmed(path, idle):
    maximum = int((path / "max_brightness").read_text().strip())
    minimum = max(1, maximum // 100)
    level = (int((path / "brightness").read_text().strip()) - minimum) / (maximum - minimum)
    return minimum + int((maximum - minimum) * min(idle, level) + 0.5)

paths = [pathlib.Path(arg) for arg in sys.argv[2:]]
print(*(dimmed(path, idle) for idle in (0.01, int(sys.argv[1]) / 100) for path in paths))
PY_DIMMED
)"
read -r power_dimmed_primary power_dimmed_other power_restored_primary power_restored_other <<EOF
$power_dimmed
EOF
[ "$power_dimmed_other" -lt "$power_other_baseline" ] ||
    fail G-POWER-SAVE-MODE "no output above the 1% idle level to dim ($power_other_baseline)"
# Restoring idle-brightness while dimmed must visibly move the dim level, so
# the shell's live idle transaction is observed to land before teardown.
[ "$power_restored_other" != "$power_dimmed_other" ] ||
    fail G-POWER-SAVE-MODE "idle-brightness $power_idle and 1 dim aaa-other alike ($power_dimmed_other)"
tuna_gsettings_set org.gnome.settings-daemon.plugins.power idle-brightness 1
[ "$(power_save_get)" = "(<0>,)" ] || fail G-POWER-SAVE-MODE "PowerSaveMode did not start on"
end=$(($(date +%s) + 10))
until power_dim_error="$(gdbus call --session --dest org.gnome.Shell.Brightness \
    --object-path /org/gnome/Shell/Brightness \
    --method org.gnome.Shell.Brightness.SetDimming true 2>&1 >/dev/null)"; do
    case "$power_dim_error" in
        *"brightness update already pending"*) ;;
        *) fail G-POWER-SAVE-MODE "SetDimming(true) refused: $power_dim_error" ;;
    esac
    [ "$(date +%s)" -le "$end" ] || fail G-POWER-SAVE-MODE "SetDimming(true) stayed pending"
    sleep 0.2
done
end=$(($(date +%s) + 10))
until [ "$(cat "$power_other/brightness")" = "$power_dimmed_other" ] || [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
if ! { [ "$(cat "$power_other/brightness")" = "$power_dimmed_other" ] &&
    [ "$(cat "$BACKLIGHT/brightness")" = "$power_dimmed_primary" ]; }; then
    fail G-POWER-SAVE-MODE "idle dim did not clip to $power_dimmed_primary/$power_dimmed_other (from $power_baseline/$power_other_baseline)"
fi
power_save_set 3 || fail G-POWER-SAVE-MODE "PowerSaveMode 3 refused"
[ "$(power_save_get)" = "(<3>,)" ] || fail G-POWER-SAVE-MODE "PowerSaveMode did not read back 3"
cstate '.power_save_mode == 3' "power save off" 5 || fail G-POWER-SAVE-MODE "compositor did not apply PowerSaveMode 3"
sleep 1
power_frames="$(jq .rendered_frames "$CSTATE")"
for _ in 1 2 3 4 5; do
    xdotool mousemove_relative -- 7 5
    sleep 0.3
done
sleep 1
[ "$(jq .rendered_frames "$CSTATE")" = "$power_frames" ] ||
    fail G-POWER-SAVE-MODE "frames were scanned out while PowerSaveMode was 3"
# Mutter ignores the unknown mode; the blank stays.
power_save_set -1 || fail G-POWER-SAVE-MODE "PowerSaveMode -1 refused"
[ "$(power_save_get)" = "(<3>,)" ] || fail G-POWER-SAVE-MODE "PowerSaveMode -1 was not ignored"
power_save_set 0 || fail G-POWER-SAVE-MODE "PowerSaveMode 0 refused"
[ "$(power_save_get)" = "(<0>,)" ] || fail G-POWER-SAVE-MODE "PowerSaveMode did not read back 0"
cstate ".power_save_mode == 0 and .rendered_frames > $power_frames" "unblanked repaint" 5 ||
    fail G-POWER-SAVE-MODE "unblanking did not repaint"
# Restore idle-brightness while still dimmed: the shell follows the key live
# and rewrites every backlight. Waiting for the restored dim level means that
# write landed before the fixture is removed below (CI 40822050751 removed
# aaa-other while that write's brightness.tmp was being created).
tuna_gsettings_set org.gnome.settings-daemon.plugins.power idle-brightness "$power_idle"
end=$(($(date +%s) + 10))
until [ "$(cat "$power_other/brightness")" = "$power_restored_other" ] &&
    [ "$(cat "$BACKLIGHT/brightness")" = "$power_restored_primary" ] ||
    [ "$(date +%s)" -gt "$end" ]; do sleep 0.2; done
if ! { [ "$(cat "$power_other/brightness")" = "$power_restored_other" ] &&
    [ "$(cat "$BACKLIGHT/brightness")" = "$power_restored_primary" ]; }; then
    fail G-POWER-SAVE-MODE "restoring idle-brightness $power_idle did not clip to $power_restored_primary/$power_restored_other"
fi
# The reply completes its own write/readback, so no write remains in
# flight when the controlled second output is removed below.
shell_dimming false || fail G-POWER-SAVE-MODE "SetDimming(false) refused"
if ! { [ "$(cat "$BACKLIGHT/brightness")" = "$power_baseline" ] &&
    [ "$(cat "$power_other/brightness")" = "$power_other_baseline" ]; }; then
    fail G-POWER-SAVE-MODE "undimming did not restore the user baseline $power_baseline/$power_other_baseline"
fi
pass G-POWER-SAVE-MODE "gsd idle sequence: Shell.Brightness dim, DisplayConfig PowerSaveMode 3 stops scanout (-1 ignored), 0 repaints, live idle restore and undim restore baseline; nested, no CRTC off"
rm -rf "$ARTIFACTS/backlight/aaa-other"
pass G-MONITOR-BRIGHTNESS-KEYS "bound monitor up/down/cycle change only the connector under the pointer; cycle wraps"
# The power-off-monitors key (#2031, niri's action, unbound by default)
# blanks through the same mode. gsd relights only what it blanked, so the
# next input ends this blank; letting go of the shortcut does not. Quick
# settings, left open above, pauses the desktop's chords: close it first.
xdotool key Escape
sleep 1
tuna_gsettings_set org.tuna.shell.keybindings power-off-monitors "['<Shift><Super>p']"
sleep 1.5
# Hold the modifiers until the displays are off, so their releases are what
# the blank has to outlast ("p" is keysym 70, tapped by keycode).
xdo_mods keydown "Super_L Shift_L"
sleep 0.3
"$PY" "$ROOT/scripts/lib/xkeycode-tap.py" "$DISPLAY" 70 >&2 ||
    { xdo_mods keyup "Shift_L Super_L"; fail G-POWER-OFF-KEY "could not press Super+Shift+P"; }
cstate '.power_save_mode == 3' "power off key" 5 ||
    { xdo_mods keyup "Shift_L Super_L"; fail G-POWER-OFF-KEY "Super+Shift+P did not turn the displays off"; }
xdo_mods keyup "Shift_L Super_L"
sleep 1
jq -e '.power_save_mode == 3' "$CSTATE" >/dev/null ||
    fail G-POWER-OFF-KEY "releasing the shortcut turned the displays back on"
power_frames="$(jq .rendered_frames "$CSTATE")"
xdotool mousemove_relative -- 7 5
cstate ".power_save_mode == 0 and .rendered_frames > $power_frames" "wake after the power off key" 5 ||
    fail G-POWER-OFF-KEY "moving the pointer did not turn the displays back on"
tuna_gsettings_reset org.tuna.shell.keybindings power-off-monitors
pass G-POWER-OFF-KEY "bound live, the key turns the displays off, they stay off when it is released and pointer motion repaints them; nested, no CRTC off"
# A rebound notification key focuses the active banner itself, as GNOME's
# FocusGrabber navigates into the focusable message before its buttons.
# The earlier DND proof intentionally leaves banners disabled. Restore
# them through the actual quick-settings control before testing focus.
if [ "$(gsettings get org.gnome.desktop.notifications show-banners)" = false ]; then
    # The brightness sequence leaves quick settings open, and the corner
    # click toggles: close anything first so open_qs genuinely reopens.
    xdotool key Escape
    sleep 1
    open_qs
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notification-enable.json" 20 --press "Do Not Disturb" || fail G-NOTIFICATION-FOCUS-KEY "could not turn off Do Not Disturb"
    xdotool key Escape
    sleep 0.5
fi
[ "$(gsettings get org.gnome.desktop.notifications show-banners)" = true ] || fail G-NOTIFICATION-FOCUS-KEY "banners remain disabled"
tuna_gsettings_set org.gnome.shell.keybindings focus-active-notification "['<Super>F6']"
sleep 1.5
notify "Focus Proof Banner" "Keyboard focus" || fail G-NOTIFICATION-FOCUS-KEY "Notify failed"
for _attempt in 1 2 3 4 5 6 7 8 9 10; do
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-notification-focus-before.json" 20 || fail G-NOTIFICATION-FOCUS-KEY "banner baseline dump failed"
    if showing "$ARTIFACTS/a11y-notification-focus-before.json" "Focus Proof Banner"; then break; fi
    sleep 0.1
done
showing "$ARTIFACTS/a11y-notification-focus-before.json" "Focus Proof Banner" || fail G-NOTIFICATION-FOCUS-KEY "no active banner to focus"
fkey_tap Super_L ffc3 || fail G-NOTIFICATION-FOCUS-KEY "Super+F6 tap failed"
# The layer keyboard-enter and AT-SPI focus events can trail presentation
# under load. Observe the exact card rather than assuming a fixed delay.
kr_until 'any(.[]; .showing and .focused and .name == "Focus Proof Banner")' 5 \
    "$ARTIFACTS/a11y-notification-focus.json" ||
    fail G-NOTIFICATION-FOCUS-KEY "the banner did not get keyboard focus"
xdotool key Escape
tuna_gsettings_reset org.gnome.shell.keybindings focus-active-notification
pass G-NOTIFICATION-FOCUS-KEY "the rebound key focuses the active banner; Escape restores client input"
keyboard_notification_proof

# With animations off the transient surfaces (#501) appear and go at
# once: the OSD, a banner and a panel menu each log "instant".
transient_off_start=$(($(wc -l < "$LOG") + 1))
menu_close_before="$(jq -c '.menu_close.history[-1]' "$CSTATE")"
tuna_gsettings_set org.gnome.desktop.interface enable-animations false
sleep 1
xdotool key XF86MonBrightnessUp
notify "Instant Banner" "Animations off" || fail G-TRANSIENT-OFF "Notify failed"
open_calendar
xdotool key Escape
sleep 0.5
sed -n "${transient_off_start},\$p" "$LOG" > "$ARTIFACTS/transient-off.log"
for name in osd banner menu; do
    grep -q "tuna-shell-gtk: transient $name instant" "$ARTIFACTS/transient-off.log" ||
        fail G-TRANSIENT-OFF "the $name animation still ran with animations off"
    if grep -q "tuna-shell-gtk: transient $name settled" "$ARTIFACTS/transient-off.log"; then
        fail G-TRANSIENT-OFF "the $name animation played with animations off"
    fi
done
# The compositor draws no menu close either.
[ "$(jq -c '.menu_close.history[-1]' "$CSTATE")" = "$menu_close_before" ] ||
    fail G-TRANSIENT-OFF "a panel menu close was drawn with animations off"
tuna_gsettings_set org.gnome.desktop.interface enable-animations true
sleep 1
# Reduced Motion keeps the fades (GNOME 51): the OSD still fades in,
# and a panel menu fades in without BoxPointer's rise and growth.
transient_reduced_start=$(($(wc -l < "$LOG") + 1))
tuna_gsettings_set org.gnome.desktop.a11y.interface reduced-motion 'reduce'
sleep 1
xdotool key XF86MonBrightnessUp
open_calendar
xdotool key Escape
sleep 0.5
sed -n "${transient_reduced_start},\$p" "$LOG" > "$ARTIFACTS/transient-reduced.log"
grep -q "tuna-shell-gtk: transient osd settled after [0-9]* ms of 100 ms" "$ARTIFACTS/transient-reduced.log" ||
    fail G-TRANSIENT-OFF "Reduced Motion dropped the OSD's fade"
grep -q "tuna-shell-gtk: transient menu open motion=false" "$ARTIFACTS/transient-reduced.log" ||
    fail G-TRANSIENT-OFF "Reduced Motion did not open the panel menu fade-only"
if grep -q "tuna-shell-gtk: transient menu open motion=true" "$ARTIFACTS/transient-reduced.log"; then
    fail G-TRANSIENT-OFF "the panel menu still rose under Reduced Motion"
fi
grep -q "tuna-shell-gtk: transient menu settled after [0-9]* ms of 150 ms" "$ARTIFACTS/transient-reduced.log" ||
    fail G-TRANSIENT-OFF "Reduced Motion dropped the panel menu's fade"
cstate '.menu_close.history[-1] | .outcome == "started" and (.motion | not) and (.fade_only | not) and .duration_ms == 150' "reduced menu close" 5 ||
    fail G-TRANSIENT-OFF "Reduced Motion did not close the panel menu with BoxPointer's fade alone"
tuna_gsettings_reset org.gnome.desktop.a11y.interface reduced-motion
sleep 1
pass G-TRANSIENT-OFF "with animations off the OSD, banners and panel menus show and close at once; Reduced Motion keeps the OSD and panel-menu open/close fades and drops the menu's rise"
